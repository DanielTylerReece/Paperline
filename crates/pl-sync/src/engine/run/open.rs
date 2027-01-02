// SPDX-License-Identifier: AGPL-3.0-or-later
//! Startup, opening an account's catalogue, and adopting the account the device token names.

use super::unpair::wipe_waiting;
use super::*;

/// Opens an account's catalogue and blob cache, waiting up to [`OPEN_WAIT`] while the catalogue is open
/// elsewhere (`Io(ResourceBusy)`: an engine that is shutting down, handles the GUI still holds).
async fn open_local(paths: AccountPaths) -> Result<(StoreHandle, BlobCache), StoreError> {
    let deadline = Instant::now() + OPEN_WAIT;
    loop {
        let open = paths.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let store = StoreHandle::open(&open)?;
            let blobs = BlobCache::open(&open.blobs)?;
            Ok::<_, StoreError>((store, blobs))
        })
        .await
        .map_err(|_| StoreError::Corrupt("an engine task did not finish"))?;
        match opened {
            Err(error) if busy(&error) && Instant::now() < deadline => {
                tokio::time::sleep(BUSY_RECHECK).await;
            }
            other => return other,
        }
    }
}

impl Engine {
    pub(super) async fn startup(&mut self) {
        if self.auth.is_none() {
            self.raise(SyncNotice::TlsUntrusted {
                fingerprint_sha256: String::new(),
            });
            self.halted = true;
            // Published before the event, so a GUI that reacts to it reads the notice.
            self.publish();
            self.emit(SyncEvent::Offline);
        }
        self.starting = true;
        let file = self.account_file.clone();
        let stored = blocking(move || account::read(&file)).await;
        // An unpair an earlier run recorded and did not finish (B6 re-review R4-I1) is finished first: its keyring
        // delete stands in for the keyring read (whose answer it overrides), and polls, adoption and pairing wait for
        // it as for any pending unpair.
        let marker = account::unpair_marker(&self.paths, &self.token_key.scope);
        let recorded = match blocking(move || account::read_unpair_marker(&marker)).await {
            Ok(recorded) => recorded,
            // Pending, in the safe direction (R6-m1): its token delete runs, and the data stays.
            Err(error) => {
                tracing::warn!(%error, "the recorded unpair could not be read; it is finished as one that keeps the data");
                Some(false)
            }
        };
        // Deletions an earlier run recorded and did not finish: each goes before its account is opened again, except
        // the account file's while an unpair is recorded. That one belongs to the unpair (whatever its record says or
        // whether it can be read, R6-m1), and goes only once the keyring has deleted the token (a refusal keeps the
        // data).
        let paths = self.paths.clone();
        match blocking(move || account::pending_wipes(&paths)).await {
            Ok(keys) => {
                self.wipes_found_at_start = !keys.is_empty();
                for key in keys {
                    if recorded.is_some()
                        && stored
                            .as_ref()
                            .is_ok_and(|stored| stored.as_ref() == Some(&key))
                    {
                        self.unpair_wipe = Some((key, true));
                        continue;
                    }
                    self.wipes.insert(
                        key,
                        Wiping {
                            since: Instant::now(),
                            marked: true,
                            failed: false,
                        },
                    );
                }
            }
            Err(error) => tracing::warn!(%error, "the recorded cache deletions could not be read"),
        }
        match stored {
            Ok(Some(key)) => {
                // Paired as far as the disk says (unpair removes the account file); the keyring read corrects it.
                // Published before the catalogue, so a GUI that sees the store also sees `paired`.
                self.status.paired = true;
                self.start_open(key);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "the account file could not be read; the account is adopted online")
            }
        }
        if let Some(delete) = recorded {
            // The account's own recorded deletion goes with the unpair, after the token.
            self.unpairing = Some(delete || self.unpair_wipe.is_some());
            self.unpair_at_start = true;
        }
        // With `unpair_pending` when a recorded unpair is finished first.
        self.publish();
        match recorded {
            Some(_) => self.start_unpair_job(),
            None => {
                // A record cancelled in place (R5-m1) goes once the directory allows it; nothing else is there.
                let marker = account::unpair_marker(&self.paths, &self.token_key.scope);
                let _ = blocking(move || account::remove(&marker)).await;
                self.start_keyring();
            }
        }
        self.start_wipes();
        // Resolving the host can take up to 2 s, so the LAN check runs as a job (a poll that finishes first just
        // skips prefetch once).
        let server = self.server.clone();
        self.spawn(Job::Lan, async move {
            Done::Lan(prefetch::lan_rmfakecloud(&server).await)
        });
    }

    /// Reads whether a device token is stored, as a job: a locked wallet can hold the read on its unlock prompt for
    /// minutes, and the loop serves commands meanwhile.
    pub(super) fn start_keyring(&mut self) {
        match self.auth.clone() {
            // Through `Auth`, which keeps the token it reads.
            Some(auth) => self.spawn(Job::Keyring, async move {
                Done::Keyring(auth.has_device_token().await)
            }),
            None => {
                let (secrets, key) = (self.secrets.clone(), self.token_key.clone());
                self.spawn(Job::Keyring, async move {
                    Done::Keyring(
                        secrets
                            .get(&key)
                            .await
                            .map(|token| token.is_some())
                            .map_err(SyncError::from),
                    )
                });
            }
        }
    }

    /// Once the keyring was read and the account file's catalogue opened (or not): the startup poll, or the
    /// adoption of the token's account when no catalogue is open.
    pub(super) fn startup_done(&mut self) {
        if !self.starting || self.is_running(|job| matches!(job, Job::Keyring | Job::Open)) {
            return;
        }
        self.starting = false;
        let asked = self.poll_again.take();
        if !self.status.paired || self.halted || self.auth.is_none() {
            return;
        }
        if self.account.is_none() {
            // A device token without an account file (or whose catalogue did not open): learn the account.
            self.start_adopt();
            return;
        }
        self.start_notifications();
        if self.timer.startup_poll() || asked.is_some() {
            self.start_poll(Trigger::Strong);
        }
    }

    /// Opens `key`'s catalogue as a job; [`Engine::opened`] installs it. The caller has released any open account.
    pub(super) fn start_open(&mut self, key: AccountKey) {
        let paths = self.paths.account_dir(&key);
        // A deletion the user asked for goes first: the account's old data is never used again.
        let wipe = self
            .wipes
            .contains_key(&key)
            .then(|| account::wipe_marker(&self.paths, &key));
        self.opening = Some(key.clone());
        self.spawn(Job::Open, async move {
            let wiped = match wipe {
                Some(marker) => match wipe_waiting(paths.clone(), marker).await {
                    Ok(()) => true,
                    Err(error) => {
                        return Done::Open {
                            key,
                            wiped: false,
                            result: Err(OpenError::NotWiped(error)),
                        };
                    }
                },
                None => false,
            };
            let result = open_local(paths).await.map_err(OpenError::Store);
            Done::Open { key, wiped, result }
        });
    }

    /// A [`Job::Open`] ended: installs the account, or reports why it did not open; then runs what waited for it.
    pub(super) async fn opened(
        &mut self,
        key: AccountKey,
        wiped: bool,
        result: Result<(StoreHandle, BlobCache), OpenError>,
    ) {
        if wiped {
            self.wiped(vec![(key.clone(), Ok(true))]);
        }
        if self.opening.as_ref() != Some(&key) {
            // Superseded (an account switch or an unpair cancels the open, so this is only a safeguard).
            let _ = tokio::task::spawn_blocking(move || drop(result)).await;
            return;
        }
        self.opening = None;
        let result = match result {
            Ok(opened) => Ok(opened),
            Err(OpenError::Store(error)) => Err(error),
            Err(OpenError::NotWiped(error)) => {
                // Not opened: its data stays until the deletion completes (tried again later).
                tracing::error!(%error, "the requested deletion of the account's data did not complete");
                self.wiped(vec![(key, Err(error))]);
                self.open_failed();
                self.startup_done();
                return;
            }
        };
        match result {
            Ok((store, blobs)) => {
                self.install(key, store, blobs);
                self.account_ready();
            }
            Err(StoreError::NewerSchema { found, supported }) => {
                tracing::warn!(
                    found,
                    supported,
                    "the account's local data is from a newer Paperline: nothing is synced"
                );
                self.raise(SyncNotice::LocalDataNewer { found, supported });
                self.halted = true;
                self.publish();
                self.open_failed();
            }
            Err(error) => {
                tracing::error!(%error, "the account's local data could not be opened");
                self.raise(SyncNotice::LocalDataUnavailable);
                self.publish();
                self.open_failed();
            }
        }
        self.startup_done();
    }

    /// Makes an opened catalogue the account's: published status first, then the store the GUI reads.
    pub(super) fn install(&mut self, key: AccountKey, store: StoreHandle, blobs: BlobCache) {
        // What a previous account's catalogue or token said no longer applies (B6 re-review R3-m2): a catalogue from a
        // newer Paperline is that catalogue's, and sync 1.0 is reported again for this account if it is one. Only an
        // untrusted certificate still halts.
        self.lower(|n| matches!(n, SyncNotice::LocalDataNewer { .. } | SyncNotice::Sync10));
        self.halted = self.has_notice(|n| matches!(n, SyncNotice::TlsUntrusted { .. }));
        let paths = self.paths.account_dir(&key);
        let blobs = Arc::new(blobs);
        let mirror = match (self.http.clone(), self.auth.clone()) {
            (Some(http), Some(auth)) => {
                // One hand-off for both, so verification and parsing share the CPU pool's permits (B2, B4).
                let transport: Arc<dyn Transport> = Arc::new(
                    HttpTransport::new(http, self.server.clone(), auth).with_cpu(self.cpu.clone()),
                );
                let mirror = Mirror::new(
                    transport,
                    store.clone(),
                    blobs.clone(),
                    self.paths.quarantine_dir(),
                )
                .with_cpu(self.cpu.clone())
                .with_missing_state(self.server.missing_blob_state());
                Some(Arc::new(mirror))
            }
            // An unusable CA file: the cached library is still shown (ACC-08); nothing is synced.
            _ => None,
        };
        self.lower(|n| *n == SyncNotice::LocalDataUnavailable);
        self.publish();
        self.shared.local.store(Some(Arc::new(Local {
            store,
            blobs,
            paths,
        })));
        self.account = Some(Account { key, mirror });
    }

    /// The account did not open (its notice says why). A pairing that waited for it is still reported: the device
    /// token is stored, so `paired` is true and `Paired` says so (B6 review M7). So is a switch: the device token names
    /// that account, and the previous account's library is closed (G182). So is an adoption once this run has shown an
    /// account or closed one's library (a switch a pairing stopped, a token that names yet another account); one with
    /// nothing shown yet is reported when its library opens. An adoption is tried again by the next trigger, as is a
    /// switch's library.
    pub(super) fn open_failed(&mut self) {
        match self.after_open.take() {
            Some(AfterOpen::Paired(info)) => self.report_pairing(info),
            Some(AfterOpen::Switched(info)) => {
                self.report_account(info);
            }
            Some(AfterOpen::Adopted(info)) if self.announced.is_some() || self.switched => {
                self.report_account(info);
            }
            Some(AfterOpen::Adopted(_)) | None => {}
        }
    }

    /// What waited for the account, now that it is open.
    pub(super) fn account_ready(&mut self) {
        match self.after_open.take() {
            Some(AfterOpen::Paired(info)) => self.report_pairing(info),
            Some(AfterOpen::Adopted(info) | AfterOpen::Switched(info)) => {
                self.report_adoption(info);
            }
            None => {}
        }
    }

    /// A pairing's account is open: reported every time, then polled.
    pub(super) fn report_pairing(&mut self, info: AccountInfo) {
        self.reset_retry();
        if !info.sync15 {
            // S15: the device token is kept (S12), nothing under /sync is ever asked.
            self.raise(SyncNotice::Sync10);
            self.halted = true;
            self.publish();
            self.emit(SyncEvent::PairFailed(PairError::Sync10));
            return;
        }
        self.lower(|n| {
            matches!(
                n,
                SyncNotice::Sync10
                    | SyncNotice::RePairNeeded
                    | SyncNotice::ServerBusy
                    | SyncNotice::TlsUntrusted { .. }
                    | SyncNotice::UnpairFailed
            )
        });
        // An unnamed deletion belonged to the account before this pairing; it no longer applies.
        self.unnamed_wipe = false;
        self.update_wipe_notice();
        if !self.has_notice(|n| matches!(n, SyncNotice::LocalDataNewer { .. })) {
            self.halted = false;
        }
        self.announced = Some(info.account_id.clone());
        self.publish();
        self.emit(SyncEvent::Paired(info));
        if self.account.is_some() {
            self.start_notifications();
            self.start_poll(Trigger::Strong);
        }
    }

    /// The token's account is open: reported, then polled.
    pub(super) fn report_adoption(&mut self, info: AccountInfo) {
        if self.report_account(info) {
            self.start_notifications();
            self.start_poll(Trigger::Strong);
        }
    }

    /// Reports the token's account: `Paired` unless it is the account last reported in this run ([`Engine::announce`]);
    /// for a sync 1.0 account also its notice, then `Sync10Refused` after `Paired`, so the status names the account
    /// whose library is shown, refused or not (G182; nothing is synced). A pairing reports a sync 1.0 account with
    /// `PairFailed(Sync10)` instead ([`Engine::report_pairing`]). True when the account can sync.
    fn report_account(&mut self, info: AccountInfo) -> bool {
        if !info.sync15 {
            self.raise(SyncNotice::Sync10);
            self.halted = true;
            self.publish();
            self.announce(info);
            self.emit(SyncEvent::Sync10Refused);
            return false;
        }
        self.announce(info);
        true
    }

    /// Closes the open account: the GUI's `store()` becomes `None` at once, and this engine's handles are
    /// dropped on the blocking pool (a catalogue's last handle waits for its writer thread).
    pub(super) async fn release_account(&mut self) {
        let account = self.account.take();
        let local = self.shared.local.swap(None);
        if account.is_some() || local.is_some() {
            let _ = tokio::task::spawn_blocking(move || drop((account, local))).await;
        }
    }

    /// Makes `info`'s account the open one, then runs `then` (at once when it is open already, else once its
    /// catalogue has opened). `AccountKey::derive` is the only source of the key (never the account name).
    pub(super) async fn adopt(&mut self, info: &AccountInfo, then: AfterOpen) {
        let key = AccountKey::derive(&self.server.origin(), &info.account_id);
        if self.account.as_ref().is_some_and(|open| open.key == key) {
            self.after_open = Some(then);
            self.account_ready();
            return;
        }
        if self.opening.as_ref() == Some(&key) {
            // Already opening: a pairing waiting for it stays one, as does a switch, reported with the newer details.
            self.after_open = Some(match (self.after_open.take(), then) {
                (
                    Some(AfterOpen::Paired(_)),
                    AfterOpen::Adopted(info) | AfterOpen::Switched(info),
                ) => AfterOpen::Paired(info),
                (Some(AfterOpen::Switched(_)), AfterOpen::Adopted(info)) => {
                    AfterOpen::Switched(info)
                }
                (_, then) => then,
            });
            return;
        }
        if self.account.is_some() || self.opening.is_some() {
            // Another account on the same server: nothing of the old one may run on, and the notification socket is
            // authenticated as the old account's user (B6 review M3).
            self.drop_held_downloads();
            self.cancel_jobs(|job| job.uses_account() || job == Job::Open)
                .await;
            self.opening = None;
            self.poll_again = None;
            self.clear_background();
            self.requested.clear();
            self.stop_notifications();
            self.release_account().await;
            // The new account is announced, whichever account was last, also if a later adoption takes its place.
            self.announced = None;
            self.switched = true;
        }
        let (file, written) = (self.account_file.clone(), key.clone());
        if let Err(error) = blocking(move || account::write(&file, &written)).await {
            // An older account file would make the next start show that account's library first (its first poll's
            // check then switches back here); without one, the next start adopts the account online.
            let file = self.account_file.clone();
            match blocking(move || account::remove(&file)).await {
                Ok(()) => {
                    tracing::warn!(%error, "the account file was not written; the next start adopts the account online")
                }
                Err(_) => {
                    tracing::warn!(%error, "the account file was not written and the old one stays; the next start corrects the account with its first poll")
                }
            }
        }
        self.after_open = Some(then);
        self.start_open(key);
    }
}
