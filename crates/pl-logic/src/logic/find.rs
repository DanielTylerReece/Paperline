// SPDX-License-Identifier: AGPL-3.0-or-later
//! In-document find (spec VIEW-15, §4.6.2): M1 has no search index, so a find scans the pages one by
//! one, in `pl_render::text::find::scan_order` (the current page, the pages after it, then from the
//! first page). At most [`MAX_IN_FLIGHT`] pages are asked for at once; each result issues at most one
//! more request, so the work per result is bounded whatever the document's length. Searches can
//! vanish without an answer (a full Prefetch lane, `MemoryMode::Pressure`), so the pages still in
//! flight are sent again by [`FindState::reissue`].
use std::collections::BTreeMap;
use std::ops::Bound;

use pl_render::text::find::{ScanOrder, scan_order};

/// The most pages searched at once.
pub const MAX_IN_FLIGHT: usize = 8;

/// How long a page may stay in flight before [`FindState::reissue`] sends it again.
pub const STALE_MS: u64 = 10_000;

/// What a page is searched in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSource {
    /// Page `n` (0-based) of the document's PDF.
    Pdf(u32),
    /// The page's typed text (its `.rm`).
    Text,
    /// Nothing to search: the page counts as scanned with no hits at once.
    None,
}

/// One search to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindCmd {
    /// `RenderPool::request_search` of `pdf_page` for document page `page`.
    SearchPdf {
        /// The document page (0-based).
        page: u32,
        /// The PDF page (0-based).
        pdf_page: u32,
        /// The find's epoch.
        epoch: u64,
    },
    /// The typed text of document page `page`.
    SearchText {
        /// The document page (0-based).
        page: u32,
        /// The find's epoch.
        epoch: u64,
    },
}

/// One page asked for and not answered yet.
#[derive(Debug, Clone)]
struct InFlight {
    page: u32,
    cmd: FindCmd,
    /// When a `reissue` call first saw it (or last sent it again); `None` before that.
    stamp: Option<u64>,
}

/// One find over a document.
#[derive(Debug, Clone)]
pub struct FindState {
    epoch: u64,
    /// The pages not asked for yet, in scan order.
    order: ScanOrder,
    /// Pages this find scans (1 for page only, 0 for an empty needle).
    total: u32,
    /// Pages taken from `order` so far.
    issued: u32,
    /// Pages answered (or counted at once).
    scanned: u32,
    /// The document's page count (`scanning`'s second number).
    doc_pages: u32,
    /// The pages asked for and not answered, in scan order (at most `MAX_IN_FLIGHT`).
    in_flight: Vec<InFlight>,
    /// Hits by page, pages with at least one hit only.
    hits: BTreeMap<u32, u32>,
    /// The sum of `hits`.
    hit_total: u32,
    /// The current hit: (page, ordinal within the page).
    current: Option<(u32, u32)>,
    /// `next`/`prev` moved the current hit: new results no longer move it.
    navigated: bool,
    /// The page the find started on.
    start_page: u32,
    truncated: bool,
}

impl FindState {
    /// Starts a find for `needle` from page `current` of a `count`-page document (`page_only`: that
    /// page alone) under `epoch`; the first requests to send. An empty needle scans nothing.
    pub fn start(
        needle: &str,
        page_only: bool,
        current: u32,
        sources: &dyn Fn(u32) -> PageSource,
        count: u32,
        epoch: u64,
    ) -> (FindState, Vec<FindCmd>) {
        let total = match (needle.is_empty() || count == 0, page_only) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => count,
        };
        let mut state = FindState {
            epoch,
            order: scan_order(current, count),
            total,
            issued: 0,
            scanned: 0,
            doc_pages: count,
            in_flight: Vec::with_capacity(MAX_IN_FLIGHT),
            hits: BTreeMap::new(),
            hit_total: 0,
            current: None,
            navigated: false,
            start_page: if current < count { current } else { 0 },
            truncated: false,
        };
        let cmds = state.issue(sources);
        (state, cmds)
    }

    /// Takes pages from the scan order until `MAX_IN_FLIGHT` are in flight or none is left; a page
    /// with nothing to search counts as scanned at once.
    fn issue(&mut self, sources: &dyn Fn(u32) -> PageSource) -> Vec<FindCmd> {
        let mut out = Vec::new();
        while self.in_flight.len() < MAX_IN_FLIGHT && self.issued < self.total {
            let Some(page) = self.order.next() else {
                // Cannot happen (`total` is at most the order's length); end the scan rather than
                // report a page forever.
                self.total = self.issued;
                break;
            };
            self.issued += 1;
            let cmd = match sources(page) {
                PageSource::Pdf(pdf_page) => FindCmd::SearchPdf {
                    page,
                    pdf_page,
                    epoch: self.epoch,
                },
                PageSource::Text => FindCmd::SearchText {
                    page,
                    epoch: self.epoch,
                },
                PageSource::None => {
                    self.scanned += 1;
                    continue;
                }
            };
            self.in_flight.push(InFlight {
                page,
                cmd: cmd.clone(),
                stamp: None,
            });
            out.push(cmd);
        }
        out
    }

    /// The first hit at or after the page the find started on, else the first hit.
    fn first_from_start(&self) -> Option<(u32, u32)> {
        self.hits
            .range(self.start_page..)
            .next()
            .or_else(|| self.hits.iter().next())
            .map(|(page, _)| (*page, 0))
    }

    /// The answer for `page` under `epoch`: `hits` matches, `truncated` when the page had more than
    /// were kept. Ignored for another epoch or a page not in flight (a late duplicate after a
    /// re-send). The next request to send, if any (at most one).
    pub fn on_hits(
        &mut self,
        page: u32,
        hits: u32,
        truncated: bool,
        epoch: u64,
        sources: &dyn Fn(u32) -> PageSource,
    ) -> Vec<FindCmd> {
        if epoch != self.epoch {
            return Vec::new();
        }
        let Some(at) = self.in_flight.iter().position(|f| f.page == page) else {
            return Vec::new();
        };
        self.in_flight.remove(at);
        self.scanned += 1;
        if hits > 0 {
            self.hits.insert(page, hits);
            self.hit_total = self.hit_total.saturating_add(hits);
        }
        self.truncated |= truncated;
        if !self.navigated {
            self.current = self.first_from_start();
        }
        self.issue(sources)
    }

    /// A `PageError` for `page`: 0 hits when that page is in flight under the current epoch (a
    /// search's error cannot be told from a tile's), else nothing.
    pub fn on_page_error(
        &mut self,
        page: u32,
        sources: &dyn Fn(u32) -> PageSource,
    ) -> Vec<FindCmd> {
        if self.in_flight.iter().any(|f| f.page == page) {
            self.on_hits(page, 0, false, self.epoch, sources)
        } else {
            Vec::new()
        }
    }

    /// The pages in flight to send again, same epoch, in scan order: every one with `all` (the
    /// render pool's memory mode changed), else those a `reissue` call first saw at least
    /// [`STALE_MS`] before `now_ms`. A page is stamped the first time a call sees it and again
    /// whenever it is sent again.
    pub fn reissue(&mut self, now_ms: u64, all: bool) -> Vec<FindCmd> {
        let mut out = Vec::new();
        for f in &mut self.in_flight {
            let due = match f.stamp {
                _ if all => true,
                None => false,
                Some(seen) => now_ms.saturating_sub(seen) >= STALE_MS,
            };
            if due {
                out.push(f.cmd.clone());
            }
            if due || f.stamp.is_none() {
                f.stamp = Some(now_ms);
            }
        }
        out
    }

    /// Whether `page` was asked for and has not answered under this find (a late duplicate after a
    /// re-send is not).
    pub fn in_flight(&self, page: u32) -> bool {
        self.in_flight.iter().any(|f| f.page == page)
    }

    /// Whether any scanned page reported more matches than it kept.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Hits found so far.
    pub fn count(&self) -> u32 {
        self.hit_total
    }

    /// The current hit: its page and its place among that page's hits (0-based), E14's reveal.
    pub(crate) fn current(&self) -> Option<(u32, u32)> {
        self.current
    }

    /// The current hit's 1-based position among the hits in page order.
    pub fn index(&self) -> Option<u32> {
        let (page, ordinal) = self.current?;
        let before = self
            .hits
            .range(..page)
            .fold(0_u32, |sum, (_, n)| sum.saturating_add(*n));
        Some(before.saturating_add(ordinal).saturating_add(1))
    }

    /// Moves to the next hit in page order (after the last, the first): its page.
    #[allow(
        clippy::should_implement_trait,
        reason = "the contract's name (E10 brief); a find is not an iterator: it wraps around and never ends"
    )]
    pub fn next(&mut self) -> Option<u32> {
        let next = match self.current {
            None => self.first_from_start()?,
            Some((page, ordinal)) => {
                if ordinal.saturating_add(1) < self.hits.get(&page).copied().unwrap_or(0) {
                    (page, ordinal + 1)
                } else {
                    self.hits
                        .range((Bound::Excluded(page), Bound::Unbounded))
                        .next()
                        .or_else(|| self.hits.iter().next())
                        .map(|(p, _)| (*p, 0))?
                }
            }
        };
        self.current = Some(next);
        self.navigated = true;
        Some(next.0)
    }

    /// Moves to the previous hit in page order (before the first, the last): its page.
    pub fn prev(&mut self) -> Option<u32> {
        let prev = match self.current {
            None => self.first_from_start()?,
            Some((page, ordinal)) if ordinal > 0 => (page, ordinal - 1),
            Some((page, _)) => self
                .hits
                .range(..page)
                .next_back()
                .or_else(|| self.hits.iter().next_back())
                .map(|(p, n)| (*p, n.saturating_sub(1)))?,
        };
        self.current = Some(prev);
        self.navigated = true;
        Some(prev.0)
    }

    /// While pages are left to scan: the 1-based number of the earliest page in flight (scan
    /// order) and the document's page count ("Searching page x of y").
    pub fn scanning(&self) -> Option<(u32, u32)> {
        if self.scanned >= self.total {
            return None;
        }
        self.in_flight
            .first()
            .map(|f| (f.page.saturating_add(1), self.doc_pages))
    }

    /// The find's epoch.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf(page: u32) -> PageSource {
        PageSource::Pdf(page)
    }

    #[test]
    fn scanning_starts_at_the_current_page_and_keeps_eight_in_flight() {
        let (state, cmds) = FindState::start("word", false, 5, &pdf, 20, 1);
        assert_eq!(cmds.len(), MAX_IN_FLIGHT);
        assert_eq!(
            cmds[0],
            FindCmd::SearchPdf {
                page: 5,
                pdf_page: 5,
                epoch: 1
            }
        );
        assert_eq!(state.scanning(), Some((6, 20)));
    }

    #[test]
    fn hits_are_counted_in_page_order_and_next_wraps() {
        let (mut s, _) = FindState::start("word", false, 2, &pdf, 4, 1);
        for (page, hits) in [(2, 1), (3, 0), (0, 2), (1, 0)] {
            s.on_hits(page, hits, false, 1, &pdf);
        }
        assert_eq!(s.count(), 3);
        assert_eq!(s.scanning(), None);
        assert_eq!(
            s.index(),
            Some(3),
            "first hit at or after page 2 is the third in page order"
        );
        assert_eq!(s.next(), Some(0), "wraps to page 0");
        assert_eq!(s.index(), Some(1));
        assert_eq!(s.prev(), Some(2));
    }

    #[test]
    fn a_stale_epoch_is_ignored() {
        let (mut s, _) = FindState::start("word", false, 0, &pdf, 3, 2);
        assert!(s.on_hits(0, 5, false, 1, &pdf).is_empty());
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn a_truncated_page_is_reported_and_a_late_duplicate_is_ignored() {
        let (mut s, _) = FindState::start("word", false, 0, &pdf, 2, 1);
        s.on_hits(0, 512, true, 1, &pdf);
        assert!(s.truncated());
        s.on_hits(1, 1, false, 1, &pdf);
        assert!(
            s.on_hits(1, 7, false, 1, &pdf).is_empty(),
            "page 1 is no longer in flight"
        );
        assert_eq!(s.count(), 513);
        assert!(s.truncated(), "stays set for the rest of the find");
    }

    #[test]
    fn a_page_error_counts_as_zero_hits_only_for_a_page_in_flight() {
        let (mut s, _) = FindState::start("word", true, 3, &pdf, 9, 1);
        assert!(
            s.on_page_error(4, &pdf).is_empty(),
            "page 4 was never asked for"
        );
        assert_eq!(s.scanning(), Some((4, 9)));
        s.on_page_error(3, &pdf);
        assert_eq!(s.scanning(), None);
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn dropped_searches_are_sent_again_after_ten_seconds_or_at_once_after_a_mode_change() {
        let (mut s, cmds) = FindState::start("word", false, 0, &pdf, 3, 1);
        assert_eq!(cmds.len(), 3);
        assert!(
            s.reissue(1_000, false).is_empty(),
            "the first call only stamps the pages in flight"
        );
        assert!(s.reissue(1_000 + STALE_MS - 1, false).is_empty());
        s.on_hits(0, 1, false, 1, &pdf);
        let again = s.reissue(1_000 + STALE_MS, false);
        assert_eq!(
            again,
            vec![
                FindCmd::SearchPdf {
                    page: 1,
                    pdf_page: 1,
                    epoch: 1
                },
                FindCmd::SearchPdf {
                    page: 2,
                    pdf_page: 2,
                    epoch: 1
                }
            ]
        );
        assert!(
            s.reissue(1_000 + STALE_MS + 1, false).is_empty(),
            "re-sent pages were stamped again"
        );
        assert_eq!(
            s.reissue(1_000 + STALE_MS + 2, true).len(),
            2,
            "a mode change re-sends every page in flight"
        );
    }

    #[test]
    fn in_flight_names_the_pages_still_waiting() {
        let (mut s, _) = FindState::start("word", false, 0, &pdf, 3, 1);
        assert!(s.in_flight(0) && s.in_flight(2));
        s.on_hits(0, 1, false, 1, &pdf);
        assert!(!s.in_flight(0), "answered");
        assert!(!s.in_flight(7), "never asked for");
    }

    #[test]
    fn page_only_scans_one_page_and_pages_without_text_count_as_scanned() {
        let (s, cmds) = FindState::start("word", true, 4, &pdf, 9, 1);
        assert_eq!(
            cmds,
            vec![FindCmd::SearchPdf {
                page: 4,
                pdf_page: 4,
                epoch: 1
            }]
        );
        assert_eq!(
            s.scanning(),
            Some((5, 9)),
            "label: page 5 of the document's 9"
        );
        let none = |_| PageSource::None;
        let (s, cmds) = FindState::start("word", false, 0, &none, 3, 1);
        assert!(cmds.is_empty());
        assert_eq!(s.scanning(), None);
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn a_2400_page_document_is_scanned_with_bounded_work_per_result() {
        let (mut s, cmds) = FindState::start("word", false, 1200, &pdf, 2400, 1);
        assert_eq!(cmds.len(), MAX_IN_FLIGHT);
        let mut pending: std::collections::VecDeque<u32> = cmds
            .iter()
            .map(|c| match c {
                FindCmd::SearchPdf { page, .. } | FindCmd::SearchText { page, .. } => *page,
            })
            .collect();
        let mut issued = pending.len();
        while let Some(page) = pending.pop_front() {
            let more = s.on_hits(page, u32::from(page % 100 == 0), false, 1, &pdf);
            assert!(more.len() <= 1, "one result issues at most one command");
            issued += more.len();
            pending.extend(more.iter().map(|c| match c {
                FindCmd::SearchPdf { page, .. } | FindCmd::SearchText { page, .. } => *page,
            }));
        }
        assert_eq!(issued, 2400);
        assert_eq!(s.count(), 24);
        assert_eq!(s.scanning(), None);
    }

    // --- Beyond the brief's tests. ---

    #[test]
    fn an_empty_needle_or_document_scans_nothing() {
        let (s, cmds) = FindState::start("", false, 0, &pdf, 9, 1);
        assert!(cmds.is_empty());
        assert_eq!((s.scanning(), s.count(), s.index()), (None, 0, None));
        let (mut s, cmds) = FindState::start("word", false, 0, &pdf, 0, 1);
        assert!(cmds.is_empty());
        assert_eq!((s.next(), s.prev()), (None, None), "no hit to move to");
    }

    #[test]
    fn the_current_hit_follows_the_start_page_until_the_user_moves() {
        let (mut s, _) = FindState::start("word", false, 2, &pdf, 4, 1);
        s.on_hits(0, 1, false, 1, &pdf);
        assert_eq!(
            s.index(),
            Some(1),
            "only page 0 has hits so far: wrap to it"
        );
        s.on_hits(3, 1, false, 1, &pdf);
        assert_eq!(s.index(), Some(2), "page 3 is at or after page 2");
        assert_eq!(s.prev(), Some(0));
        s.on_hits(2, 2, false, 1, &pdf);
        assert_eq!(
            s.index(),
            Some(1),
            "the user moved: new results keep the current hit"
        );
        assert_eq!(
            s.next(),
            Some(2),
            "next steps through the hits within page 2"
        );
        assert_eq!(s.next(), Some(2));
        assert_eq!(s.index(), Some(3));
        assert_eq!(s.next(), Some(3));
        assert_eq!(s.next(), Some(0), "wraps after the last");
        assert_eq!(s.prev(), Some(3), "and back");
    }

    #[test]
    fn typed_text_pages_are_searched_as_text_and_mixed_sources_keep_eight_in_flight() {
        let mixed = |p: u32| match p % 3 {
            0 => PageSource::Pdf(p * 2),
            1 => PageSource::Text,
            _ => PageSource::None,
        };
        let (s, cmds) = FindState::start("word", false, 0, &mixed, 30, 4);
        assert_eq!(cmds.len(), MAX_IN_FLIGHT);
        assert_eq!(
            cmds[..3],
            [
                FindCmd::SearchPdf {
                    page: 0,
                    pdf_page: 0,
                    epoch: 4
                },
                FindCmd::SearchText { page: 1, epoch: 4 },
                FindCmd::SearchPdf {
                    page: 3,
                    pdf_page: 6,
                    epoch: 4
                },
            ],
            "page 2 has nothing to search and counts as scanned at once"
        );
        assert_eq!(s.epoch(), 4);
        assert_eq!(s.scanning(), Some((1, 30)));
    }
}
