// SPDX-License-Identifier: AGPL-3.0-or-later
//! Payload downloads: requests, retries, follow-ups and the background (prefetch) queue.

use super::*;

/// A download held back (while another download of the document or a pairing runs, or until the keyring has answered),
/// to start when that ends.
pub(super) enum Again {
    /// A request, with the newest request's pages first.
    Fetch(Vec<PageId>),
    /// A retry (which refetches the payload too when it was requested).
    Retry,
}

/// How a download ended when it did not fail.
pub(super) enum Downloaded {
    Done,
    /// The device token names another account than the open one: nothing was downloaded.
    OtherAccount(AccountInfo),
}

/// Runs a download for the account `key` only if the device token names it, as [`checked`] does for polls (B6
/// re-review m1). A download needs no network when everything is cached, so the account the cached user token names is
/// checked, and without a connection (no token to check) the download goes on: it cannot obtain a token the check did
/// not see, since `Auth` repeats that failed refresh for 30 s, so it can only serve what is cached.
async fn checked_download(
    auth: &Auth,
    origin: &str,
    key: &AccountKey,
    work: impl Future<Output = Result<(), SyncError>>,
) -> Result<Downloaded, SyncError> {
    match auth.account().await {
        Ok(Some(info)) if AccountKey::derive(origin, &info.account_id) != *key => {
            return Ok(Downloaded::OtherAccount(info));
        }
        Ok(Some(_)) | Err(SyncError::Network) => {}
        Ok(None) => return Err(SyncError::NotPaired),
        Err(error) => return Err(error),
    }
    work.await.map(|()| Downloaded::Done)
}

impl Engine {
    /// The open account's mirror, when it can sync.
    pub(super) fn mirror(&self) -> Option<Arc<Mirror>> {
        self.account
            .as_ref()
            .and_then(|account| account.mirror.clone())
    }

    pub(super) fn start_fetch(&mut self, doc: DocId, pages: Vec<PageId>, background: bool) {
        let Some((auth, mirror, key)) = self.account_job() else {
            self.emit(SyncEvent::PayloadFailed(doc));
            return;
        };
        let origin = self.server.origin();
        let partial = !pages.is_empty();
        self.spawn(Job::Fetch { doc, background }, async move {
            let work = async {
                if background {
                    mirror.fetch_payload_background(doc).await
                } else {
                    mirror.fetch_payload(doc, &pages).await
                }
            };
            let result = checked_download(&auth, &origin, &key, work).await;
            Done::Fetch {
                doc,
                background,
                partial,
                result,
            }
        });
    }

    /// A priority download (a request or a retry) of `doc` runs.
    pub(super) fn downloading(&self, doc: DocId) -> bool {
        self.is_running(|job| {
            matches!(job, Job::Fetch { doc: d, background: false } | Job::Retry { doc: d } if d == doc)
        })
    }

    /// Stops a background download of `doc`, so a request for it runs now instead of after it (a partial request
    /// queues the rest again when it ends).
    pub(super) async fn preempt_background(&mut self, doc: DocId) {
        let background = Job::Fetch {
            doc,
            background: true,
        };
        if self.is_running(|job| job == background) {
            self.cancel_jobs(|job| job == background).await;
        }
    }

    /// Refetches `doc` (cached blobs cost nothing: only what is missing or failed), and its payload too when it was
    /// requested this session.
    pub(super) fn start_retry(&mut self, doc: DocId) {
        let Some((auth, mirror, key)) = self.account_job() else {
            self.emit(SyncEvent::PayloadFailed(doc));
            return;
        };
        let origin = self.server.origin();
        let payload = self.requested.contains(&doc);
        self.spawn(Job::Retry { doc }, async move {
            let work = async {
                mirror.refetch(doc).await?;
                if payload {
                    mirror.fetch_payload(doc, &[]).await?;
                }
                Ok(())
            };
            let result = checked_download(&auth, &origin, &key, work).await;
            Done::Retry { doc, result }
        });
    }

    /// Holds a request for `doc` back (another download of it, or a pairing, runs, or the keyring has not answered): a
    /// retry is kept over a request, otherwise the newest request's pages win.
    pub(super) fn hold(&mut self, doc: DocId, again: Again) {
        if !matches!(self.fetch_again.get(&doc), Some(Again::Retry))
            || matches!(again, Again::Retry)
        {
            self.fetch_again.insert(doc, again);
        }
    }

    /// A priority download of `doc` ended: the request that came meanwhile runs now (unless a pairing runs, which
    /// holds it until it ends, or the keyring has not answered, B6f fix round 2: `resume` starts it once it has).
    pub(super) fn fetch_follow_up(&mut self, doc: DocId) {
        if self.is_running(|job| job == Job::Pair) || self.keyring_unknown() {
            return;
        }
        match self.fetch_again.remove(&doc) {
            Some(Again::Fetch(pages)) => self.start_fetch(doc, pages, false),
            Some(Again::Retry) => self.start_retry(doc),
            None => {}
        }
    }

    /// Drops every held request with `PayloadFailed` (B6 re-review R3-m3); one whose own download runs is reported when
    /// that download is cancelled. Called before the jobs are cancelled.
    pub(super) fn drop_held_downloads(&mut self) {
        let held: Vec<DocId> = self.fetch_again.drain().map(|(doc, _)| doc).collect();
        for doc in held {
            if !self.downloading(doc) {
                self.emit(SyncEvent::PayloadFailed(doc));
            }
        }
    }

    /// Starts every held request whose document no longer downloads, once no pairing runs.
    pub(super) fn resume_downloads(&mut self) {
        if self.fetch_again.is_empty() || self.is_running(|job| job == Job::Pair) {
            return;
        }
        let ready: Vec<DocId> = self
            .fetch_again
            .keys()
            .copied()
            .filter(|doc| !self.downloading(*doc))
            .collect();
        for doc in ready {
            self.fetch_follow_up(doc);
        }
    }

    /// A download failed. One the account cannot do at all (no connection, a refused token or certificate, sync 1.0)
    /// also stops the prefetch queue, which waits for the next poll instead of failing document by document, and the
    /// status says why (B6 review M5).
    pub(super) fn download_failed(&mut self, doc: DocId, error: SyncError) {
        tracing::info!(doc = %doc.0, %error, "a payload download failed");
        self.emit(SyncEvent::PayloadFailed(doc));
        if matches!(
            error,
            SyncError::Network
                | SyncError::Unauthorized
                | SyncError::Tls { .. }
                | SyncError::NotPaired
                | SyncError::Sync10
        ) {
            self.clear_background();
            self.fetch_again.remove(&doc);
            self.poll_failed(error);
        }
    }

    pub(super) fn fetching(&self, doc: DocId) -> bool {
        self.is_running(|job| job.doc() == Some(doc))
    }

    /// Starts the next background download unless one runs (prefetch is one document at a time), or, while the keyring
    /// has not answered, notes that the queue waits (B6f fix round 2: `resume` starts it once it has).
    pub(super) fn pump_background(&mut self) {
        if self.keyring_unknown() {
            self.background_waiting |= !self.background.is_empty();
            return;
        }
        if self.is_running(|job| {
            matches!(
                job,
                Job::Fetch {
                    background: true,
                    ..
                }
            )
        }) {
            return;
        }
        while let Some(doc) = self.background.pop_front() {
            self.queued.remove(&doc);
            if !self.fetching(doc) {
                self.start_fetch(doc, Vec::new(), true);
                return;
            }
        }
    }

    pub(super) fn queue_background(&mut self, doc: DocId, front: bool) {
        if !self.queued.insert(doc) {
            return;
        }
        if front {
            self.background.push_front(doc);
        } else {
            self.background.push_back(doc);
        }
    }

    pub(super) fn clear_background(&mut self) {
        self.background.clear();
        self.queued.clear();
    }
}
