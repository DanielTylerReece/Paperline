// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unpair, and the deletion of an account's data it can ask for (durable, retried, finished by a later start).

use std::path::Path;

use super::*;

/// Deletes an account's catalogue, blobs and thumbnails if nothing else holds its catalogue, then removes its wipe
/// marker. The catalogue is claimed as `StoreHandle::open` claims it (refused while any handle exists) but never
/// opened, so a catalogue `open` refuses (a newer Paperline's, ACC-09) is deleted too: the user asked (ACC-05; B6
/// fix round 2). With `checked`, only while the marker is still there, checked while the claim is held: an account
/// that was opened again meanwhile removed it first, so a late attempt never deletes a library in use.
/// `Ok(false)`: still open elsewhere.
async fn try_wipe(paths: AccountPaths, marker: PathBuf, checked: bool) -> Result<bool, SyncError> {
    blocking(move || wipe_claimed(&paths, &marker, checked, || {})).await
}

/// The blocking part of [`try_wipe`]. `before_claim` runs between the first marker check and the claim (a no-op; the
/// tests remove the marker there, as an account opened again meanwhile does).
fn wipe_claimed(
    paths: &AccountPaths,
    marker: &Path,
    checked: bool,
    before_claim: impl FnOnce(),
) -> Result<bool, SyncError> {
    if checked && !marker.exists() {
        return Ok(true);
    }
    before_claim();
    match CatalogueClaim::take(paths) {
        // Checked again while the claim is held: nothing can open the account between this and the deletion.
        Ok(claim) if checked && !marker.exists() => {
            drop(claim);
            Ok(true)
        }
        Ok(claim) => {
            claim.wipe(paths)?;
            account::remove(marker)?;
            Ok(true)
        }
        Err(error) if busy(&error) => Ok(false),
        Err(error) => Err(SyncError::from(error)),
    }
}

/// [`try_wipe`] until it completes, waiting up to [`OPEN_WAIT`] for the catalogue's other holders to let go.
pub(super) async fn wipe_waiting(paths: AccountPaths, marker: PathBuf) -> Result<(), SyncError> {
    let deadline = Instant::now() + OPEN_WAIT;
    loop {
        if try_wipe(paths.clone(), marker.clone(), false).await? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(SyncError::Store(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                "the catalogue is still open elsewhere",
            ))));
        }
        tokio::time::sleep(BUSY_RECHECK).await;
    }
}

impl Engine {
    /// Unpair. The request is durable from the start (B6 re-review R4-I1): it is recorded on disk (with the data's
    /// deletion when asked) before anything else, so a shutdown or a crash before the keyring answers leaves it for
    /// the next start to finish. The keyring delete runs as a job ([`Job::Unpair`]), since a locked item's unlock
    /// prompt can hold it for minutes; the loop serves every command meanwhile, Shutdown included. Until it answers,
    /// nothing changes: polls, adoption and a new pairing wait for it, and the rest of the unpair runs in
    /// [`Engine::finish_unpair`]. A second unpair while one is pending joins it (deleting if either asked). An unpair
    /// that comes while a pairing runs waits for that pairing to finish and report its outcome (B6 re-review R3-I1):
    /// `Auth::pair` is not cancel safe once `device/new` has answered, and its new device token would otherwise be
    /// written to the keyring after the delete.
    pub(super) async fn unpair(&mut self, delete_cache: bool) {
        let delete = match &mut self.unpairing {
            Some(delete) => {
                *delete |= delete_cache;
                *delete
            }
            None => {
                self.unpairing = Some(delete_cache);
                delete_cache
            }
        };
        self.record_unpair(delete).await;
        // `unpair_pending` from here until the keyring answers.
        self.publish();
        self.start_unpair_job();
    }

    /// `<data>/servers/<scope>.unpair`: this server's recorded unpair.
    fn unpair_marker(&self) -> PathBuf {
        account::unpair_marker(&self.paths, &self.token_key.scope)
    }

    /// Records the pending unpair (fsync'd), and with `delete` the deletion of the account it names: the open one,
    /// else the one being opened, else the account file's.
    async fn record_unpair(&mut self, delete: bool) {
        let marker = self.unpair_marker();
        if let Err(error) = blocking(move || account::write_unpair_marker(&marker, delete)).await {
            tracing::error!(%error, "unpair: the request could not be recorded; only this run finishes it");
        }
        if !delete || self.unpair_wipe.is_some() {
            return;
        }
        let mut key = self
            .account
            .as_ref()
            .map(|account| account.key.clone())
            .or_else(|| self.opening.clone());
        if key.is_none() {
            let file = self.account_file.clone();
            key = blocking(move || account::read(&file)).await.ok().flatten();
        }
        let Some(key) = key else {
            return;
        };
        let wipe = account::wipe_marker(&self.paths, &key);
        // A marker an earlier request left stays that request's: a refusal of this one does not remove it.
        let written = blocking(move || {
            if wipe.exists() {
                Ok(false)
            } else {
                account::write_marker(&wipe).map(|()| true)
            }
        })
        .await;
        let wrote = written.unwrap_or_else(|error| {
            tracing::error!(%error, "unpair: the deletion could not be recorded; only this run finishes it");
            false
        });
        self.unpair_wipe = Some((key, wrote));
    }

    /// A refused unpair is cancelled with the markers its request wrote (B6 re-review R4-I1, M6).
    async fn forget_unpair_request(&mut self) {
        let marker = self.unpair_marker();
        let wipe = match self.unpair_wipe.take() {
            Some((key, true)) => Some(account::wipe_marker(&self.paths, &key)),
            _ => None,
        };
        if let Some(wipe) = wipe
            && let Err(error) = blocking(move || account::remove(&wipe)).await
        {
            tracing::error!(%error, "unpair: the refused request's deletion record was not removed");
        }
        if let Err(error) = blocking(move || account::cancel_unpair_marker(&marker)).await {
            tracing::error!(%error, "unpair: the refused request's record could not be cleared");
            self.raise(SyncNotice::UnpairRecordStuck);
        }
    }

    /// Clears a record no pending unpair owns (one that could not be cleared when its unpair answered). `false` when it
    /// is still there: shown as `UnpairRecordStuck` (B6 re-review R5-m1).
    pub(super) async fn clear_unpair_record(&mut self) -> bool {
        let marker = self.unpair_marker();
        let cleared = blocking(move || match account::read_unpair_marker(&marker)? {
            Some(_) => account::cancel_unpair_marker(&marker),
            None => Ok(()),
        })
        .await;
        match cleared {
            Ok(()) => {
                self.lower(|n| *n == SyncNotice::UnpairRecordStuck);
                true
            }
            Err(error) => {
                tracing::error!(%error, "an unpair's record could not be cleared; pairing is refused until it can be");
                self.raise(SyncNotice::UnpairRecordStuck);
                false
            }
        }
    }

    /// Starts the keyring delete of a pending unpair, unless it runs already or a pairing has not finished: its job
    /// runs, or its account is still opening and its outcome not reported (`resume` tries again when that ends).
    pub(super) fn start_unpair_job(&mut self) {
        if self.unpairing.is_none()
            || self.is_running(|job| matches!(job, Job::Unpair | Job::Pair))
            || matches!(self.after_open, Some(AfterOpen::Paired(_)))
        {
            return;
        }
        let (auth, secrets, key) = (
            self.auth.clone(),
            self.secrets.clone(),
            self.token_key.clone(),
        );
        let generation = auth.as_ref().map(|auth| auth.device_generation());
        self.spawn(Job::Unpair, async move {
            // Through `Auth` (which forgets the tokens too), or directly without one (an unusable CA file).
            let deleted = match auth {
                Some(auth) => auth.unpair().await,
                None => secrets.delete(&key).await.map_err(SyncError::from),
            };
            Done::Unpair {
                deleted,
                generation,
            }
        });
    }

    /// The keyring delete ended: the unpair completes, or (refused, an answer) it is cancelled with its record:
    /// nothing changes and the user is told (B6 review M6). If a device token was installed since the delete started,
    /// it deletes again first, so `Unpaired` means the keyring holds no device token (the backstop of B6 re-review
    /// R3-I1; the queueing above keeps it from happening). A pairing that waited for the unpair starts afterwards.
    pub(super) async fn unpair_answered(
        &mut self,
        deleted: Result<(), SyncError>,
        generation: Option<u64>,
    ) {
        if deleted.is_ok() && self.auth.as_ref().map(|auth| auth.device_generation()) != generation
        {
            tracing::warn!(
                "unpair: a device token was installed while it was deleted; deleting again"
            );
            self.start_unpair_job();
            return;
        }
        let delete_cache = self.unpairing.take().unwrap_or(false);
        let at_start = std::mem::take(&mut self.unpair_at_start);
        match deleted {
            Ok(()) => self.finish_unpair(delete_cache, at_start).await,
            Err(error) => {
                tracing::error!(%error, "unpair: the keyring did not delete the device token; still paired");
                self.forget_unpair_request().await;
                self.raise(SyncNotice::UnpairFailed);
                self.publish();
                self.emit(SyncEvent::UnpairFailed);
                if at_start {
                    // The recorded unpair stood in for the startup keyring read: read it now, and let the startup go
                    // on from its answer.
                    self.starting = true;
                    self.start_keyring();
                } else if !self.starting
                    && self.status.paired
                    && self.account.is_some()
                    && !self.halted
                {
                    // Nothing was stopped; only what waited for the answer goes on (`resume` starts a deferred poll).
                    self.start_notifications();
                }
            }
        }
        if let Some(code) = self.pair_waiting.take() {
            self.pair(code).await;
        }
    }

    /// The keyring delete ended without an answer (its job was lost, a bug): not a refusal, so the request stays
    /// recorded and the next start finishes it; this run reports that the unpair did not happen.
    pub(super) fn unpair_lost(&mut self) {
        tracing::error!(
            "unpair: the keyring delete ended without an answer; the next start finishes the recorded unpair"
        );
        self.unpairing = None;
        self.unpair_wipe = None;
        if std::mem::take(&mut self.unpair_at_start) {
            self.starting = true;
            self.start_keyring();
        }
        self.raise(SyncNotice::UnpairFailed);
        self.publish();
        self.emit(SyncEvent::UnpairFailed);
    }

    /// The device token is gone: nothing of the account runs on, its data is deleted if asked, the request's record
    /// goes, and `Unpaired` is reported. No pairing runs here (an unpair waits for one, and one asked for meanwhile
    /// waits for the unpair); one that somehow still did would be cancelled and reported failed.
    async fn finish_unpair(&mut self, delete_cache: bool, at_start: bool) {
        self.stop_notifications();
        let opening = self.opening.take();
        self.drop_held_downloads();
        // Everything but the LAN check and the deletions.
        self.cancel_jobs(|job| !matches!(job, Job::Lan | Job::Wipe))
            .await;
        self.starting = false;
        self.after_open = None;
        self.poll_again = None;
        self.clear_background();
        self.requested.clear();
        // The accounts to delete: the one the request named, and the one now open, else being opened, else the
        // account file's (they differ only if a pairing the unpair waited for switched accounts).
        let requested = self.unpair_wipe.take().map(|(key, _)| key);
        let mut wipe: Vec<AccountKey> = Vec::new();
        if delete_cache {
            let mut current = self
                .account
                .as_ref()
                .map(|account| account.key.clone())
                .or(opening);
            if current.is_none() {
                let file = self.account_file.clone();
                current = blocking(move || account::read(&file)).await.ok().flatten();
            }
            for key in requested.into_iter().chain(current) {
                if !wipe.contains(&key) {
                    wipe.push(key);
                }
            }
        }
        // The deletion is on disk before anything is reported, so a restart finishes it.
        for key in &wipe {
            let marker = account::wipe_marker(&self.paths, key);
            let marked = match blocking(move || account::write_marker(&marker)).await {
                Ok(()) => true,
                Err(error) => {
                    tracing::error!(%error, "unpair: the deletion could not be recorded; only this run finishes it");
                    false
                }
            };
            self.wipes.insert(
                key.clone(),
                Wiping {
                    since: Instant::now(),
                    marked,
                    failed: false,
                },
            );
        }
        let file = self.account_file.clone();
        if let Err(error) = blocking(move || account::remove(&file)).await {
            tracing::warn!(%error, "unpair: the account file was not removed");
        }
        // The token is confirmed gone and the deletions are recorded: the unpair's own record goes last.
        let marker = self.unpair_marker();
        let record_stuck = match blocking(move || account::cancel_unpair_marker(&marker)).await {
            Ok(()) => false,
            Err(error) => {
                // Shown, and a pairing refuses to start while it stays (R5-m1).
                tracing::error!(%error, "unpair: its record could not be cleared");
                true
            }
        };
        self.release_account().await;
        // A recorded unpair finished again at start whose account no longer has an account file: the deletion was
        // recorded by the run that got that far (R5-m2).
        self.unnamed_wipe =
            delete_cache && wipe.is_empty() && !(at_start && self.wipes_found_at_start);
        if self.unnamed_wipe {
            // No account open or opening and no account file: there is no key to delete by (B6 re-review m4).
            tracing::error!(
                "unpair: no account names the data to delete (none open or opening, no account file); nothing was deleted"
            );
        }
        self.status = SyncStatusSnapshot {
            server_label: self.status.server_label.clone(),
            ..SyncStatusSnapshot::default()
        };
        self.notices.clear();
        self.update_wipe_notice();
        if record_stuck {
            self.raise(SyncNotice::UnpairRecordStuck);
        }
        self.announced = None;
        self.switched = false;
        self.halted = false;
        self.offline_announced = false;
        self.reset_retry();
        self.next_progress = None;
        self.publish();
        self.emit(SyncEvent::Unpaired);
        // The deletion runs as a job (B6 re-review m5): at once when nothing else holds the catalogue, otherwise once
        // the GUI has dropped its handles, which it does on `Unpaired`.
        if !wipe.is_empty() {
            self.wipe_delay = WIPE_RETRY_FIRST;
            self.start_wipes();
            self.schedule_wipes();
        }
    }

    /// One attempt at every requested deletion of an account that is neither open nor opening (an account being
    /// opened is deleted by its open first).
    pub(super) fn start_wipes(&mut self) {
        if self.is_running(|job| job == Job::Wipe) {
            return;
        }
        let open = self.account.as_ref().map(|account| &account.key);
        let attempts: Vec<(AccountKey, AccountPaths, PathBuf, bool)> = self
            .wipes
            .iter()
            .filter(|(key, _)| Some(*key) != open && Some(*key) != self.opening.as_ref())
            .map(|(key, wiping)| {
                (
                    key.clone(),
                    self.paths.account_dir(key),
                    account::wipe_marker(&self.paths, key),
                    wiping.marked,
                )
            })
            .collect();
        if attempts.is_empty() {
            return;
        }
        self.spawn(Job::Wipe, async move {
            let mut results = Vec::with_capacity(attempts.len());
            for (key, paths, marker, marked) in attempts {
                let result = try_wipe(paths, marker, marked).await;
                results.push((key, result));
            }
            Done::Wipe(results)
        });
    }

    /// Records what deletion attempts did, updates the notice, and schedules the next attempt while any is left.
    pub(super) fn wiped(&mut self, results: Vec<(AccountKey, Result<bool, SyncError>)>) {
        for (key, result) in results {
            match result {
                Ok(true) => {
                    self.wipes.remove(&key);
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%error, "a requested deletion of an account's data failed; it is tried again");
                    if let Some(wiping) = self.wipes.get_mut(&key) {
                        wiping.failed = true;
                    }
                }
            }
        }
        let before = self.status.notice.clone();
        self.update_wipe_notice();
        if self.status.notice != before {
            self.publish();
        }
        self.schedule_wipes();
    }

    /// `CacheNotDeleted` applies while a requested deletion has failed or has waited longer than [`OPEN_WAIT`], or
    /// when the last unpair could not name the account to delete. Publishing is the caller's.
    pub(super) fn update_wipe_notice(&mut self) {
        let stuck = self.unnamed_wipe
            || self
                .wipes
                .values()
                .any(|wiping| wiping.failed || wiping.since.elapsed() >= OPEN_WAIT);
        if stuck {
            if !self.has_notice(|n| *n == SyncNotice::CacheNotDeleted) {
                self.raise(SyncNotice::CacheNotDeleted);
            }
        } else {
            self.lower(|n| *n == SyncNotice::CacheNotDeleted);
        }
    }

    /// The next attempt (backing off from 50 ms to 5 s), while any deletion is left and none runs.
    pub(super) fn schedule_wipes(&mut self) {
        if self.wipes.is_empty() {
            self.wipe_at = None;
            self.wipe_delay = WIPE_RETRY_FIRST;
            return;
        }
        if self.wipe_at.is_none() && !self.is_running(|job| job == Job::Wipe) {
            self.wipe_at = Some(Instant::now() + self.wipe_delay);
            self.wipe_delay = (self.wipe_delay * 2).min(WIPE_RETRY_CAP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An account with a catalogue on disk and its wipe marker.
    fn account_on_disk(dir: &Path) -> (AccountPaths, PathBuf) {
        let paths = Paths::for_tests(dir);
        let key = AccountKey::derive("http://127.0.0.1:3000", "someone");
        let account = paths.account_dir(&key);
        drop(StoreHandle::open(&account).unwrap());
        let marker = account::wipe_marker(&paths, &key);
        account::write_marker(&marker).unwrap();
        (account, marker)
    }

    #[test]
    fn a_late_attempt_never_deletes_an_account_whose_marker_went_while_it_claimed_it() {
        // B6 re-review m2: an account opened again removes its marker first; an attempt that found the marker and
        // then claims the catalogue checks it again under the claim.
        let dir = tempfile::tempdir().unwrap();
        let (account, marker) = account_on_disk(dir.path());
        let removed = || std::fs::remove_file(&marker).unwrap();
        assert!(wipe_claimed(&account, &marker, true, removed).unwrap());
        assert!(account.catalogue.exists(), "kept: it was opened again");
        drop(StoreHandle::open(&account).unwrap());
    }

    #[test]
    fn an_attempt_deletes_while_the_marker_stays_and_without_one_when_unchecked() {
        let dir = tempfile::tempdir().unwrap();
        let (account, marker) = account_on_disk(dir.path());
        let held = StoreHandle::open(&account).unwrap();
        assert!(
            !wipe_claimed(&account, &marker, true, || {}).unwrap(),
            "held elsewhere: not yet"
        );
        drop(held);
        assert!(wipe_claimed(&account, &marker, true, || {}).unwrap());
        assert!(!account.catalogue.exists() && !account.data_dir.exists() && !marker.exists());
        // Unchecked (the marker could not be written): deleted all the same.
        drop(StoreHandle::open(&account).unwrap());
        assert!(wipe_claimed(&account, &marker, false, || {}).unwrap());
        assert!(!account.catalogue.exists());
    }
}
