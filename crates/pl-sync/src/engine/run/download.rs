// SPDX-License-Identifier: AGPL-3.0-or-later
//! Payload downloads: requests, retries, follow-ups and the background (prefetch) queue.

use super::*;

impl Engine {
    /// The open account's mirror, when it can sync.
    pub(super) fn mirror(&self) -> Option<Arc<Mirror>> {
        self.account
            .as_ref()
            .and_then(|account| account.mirror.clone())
    }

    pub(super) fn start_fetch(&mut self, doc: DocId, pages: Vec<PageId>, background: bool) {
        let Some(mirror) = self.mirror() else {
            self.emit(SyncEvent::PayloadFailed(doc));
            return;
        };
        let partial = !pages.is_empty();
        self.spawn(Job::Fetch { doc, background }, async move {
            let result = if background {
                mirror.fetch_payload_background(doc).await
            } else {
                mirror.fetch_payload(doc, &pages).await
            };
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

    /// A priority download of `doc` ended: the request that came meanwhile runs now.
    pub(super) fn fetch_follow_up(&mut self, doc: DocId) {
        if let Some(pages) = self.fetch_again.remove(&doc) {
            self.start_fetch(doc, pages, false);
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

    /// Starts the next background download unless one runs (prefetch is one document at a time).
    pub(super) fn pump_background(&mut self) {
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
