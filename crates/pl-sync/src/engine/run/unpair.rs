// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unpair, and the deletion of an account's data it can ask for (durable, retried, finished by a later start).

use super::*;

/// Deletes an account's catalogue, blobs and thumbnails if nothing else holds its catalogue, then removes its wipe
/// marker. The catalogue is claimed as `StoreHandle::open` claims it (refused while any handle exists) but never
/// opened, so a catalogue `open` refuses (a newer Paperline's, ACC-09) is deleted too: the user asked (ACC-05; B6
/// fix round 2). With `checked`, only while the marker is still there, checked while the claim is held: an account
/// that was opened again meanwhile removed it first, so a late attempt never deletes a library in use.
/// `Ok(false)`: still open elsewhere.
async fn try_wipe(paths: AccountPaths, marker: PathBuf, checked: bool) -> Result<bool, SyncError> {
    blocking(move || {
        if checked && !marker.exists() {
            return Ok(true);
        }
        match CatalogueClaim::take(&paths) {
            Ok(claim) if checked && !marker.exists() => {
                drop(claim);
                Ok(true)
            }
            Ok(claim) => {
                claim.wipe(&paths)?;
                account::remove(&marker)?;
                Ok(true)
            }
            Err(error) if busy(&error) => Ok(false),
            Err(error) => Err(SyncError::from(error)),
        }
    })
    .await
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
    pub(super) async fn unpair(&mut self, delete_cache: bool) {
        self.stop_notifications();
        // Everything but the LAN check and other accounts' deletions: a pairing is cancelled too (the keyring item
        // goes next).
        let restart_keyring = self.is_running(|job| job == Job::Keyring);
        let was_starting = self.starting;
        let opening = self.opening.take();
        self.cancel_jobs(|job| !matches!(job, Job::Lan | Job::Wipe))
            .await;
        self.starting = false;
        self.after_open = None;
        self.poll_again = None;
        self.clear_background();
        self.requested.clear();
        self.fetch_again.clear();
        // The keyring first, through `Auth` (which forgets the tokens) or directly without one (an unusable CA file).
        // While it refuses, nothing else changes: still paired, and the user is told (B6 review M6).
        let deleted = match &self.auth {
            Some(auth) => auth.unpair().await,
            None => self
                .secrets
                .delete(&self.token_key)
                .await
                .map_err(SyncError::from),
        };
        if let Err(error) = deleted {
            tracing::error!(%error, "unpair: the keyring did not delete the device token; still paired");
            self.status.notice = Some(SyncNotice::UnpairFailed);
            self.publish();
            self.emit(SyncEvent::UnpairFailed);
            // Back to how it was: what the unpair stopped starts again.
            if let Some(key) = opening {
                self.start_open(key);
            }
            self.starting = was_starting;
            if restart_keyring {
                self.start_keyring();
            }
            if !self.starting && self.status.paired && self.account.is_some() && !self.halted {
                self.start_notifications();
            }
            return;
        }
        // The account to delete: the open one, else the one being opened, else the account file's (its catalogue
        // did not open).
        let mut wipe = None;
        if delete_cache {
            wipe = self
                .account
                .as_ref()
                .map(|account| account.key.clone())
                .or(opening);
            if wipe.is_none() {
                let file = self.account_file.clone();
                wipe = blocking(move || account::read(&file)).await.ok().flatten();
            }
        }
        // The deletion is on disk before anything is reported, so a restart finishes it.
        if let Some(key) = &wipe {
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
        self.release_account().await;
        // At once when nothing else holds the catalogue; otherwise in the background once the GUI has dropped its
        // handles, which it does on `Unpaired`.
        if let Some(key) = wipe {
            let (paths, marker) = (
                self.paths.account_dir(&key),
                account::wipe_marker(&self.paths, &key),
            );
            let result = try_wipe(paths, marker, false).await;
            self.wiped(vec![(key, result)]);
        }
        self.status = SyncStatusSnapshot {
            server_label: self.status.server_label.clone(),
            notice: self.wipe_notice(),
            ..SyncStatusSnapshot::default()
        };
        self.announced = false;
        self.halted = false;
        self.offline_announced = false;
        self.reset_retry();
        self.next_progress = None;
        self.publish();
        self.emit(SyncEvent::Unpaired);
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
        let notice = self.wipe_notice();
        let shown = self.status.notice == Some(SyncNotice::CacheNotDeleted);
        if notice.is_some() && self.status.notice.is_none() || notice.is_none() && shown {
            self.status.notice = notice;
            self.publish();
        }
        self.schedule_wipes();
    }

    /// `CacheNotDeleted` while a requested deletion has failed or has waited longer than [`OPEN_WAIT`].
    pub(super) fn wipe_notice(&self) -> Option<SyncNotice> {
        self.wipes
            .values()
            .any(|wiping| wiping.failed || wiping.since.elapsed() >= OPEN_WAIT)
            .then_some(SyncNotice::CacheNotDeleted)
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
