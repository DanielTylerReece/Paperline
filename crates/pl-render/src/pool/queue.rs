// SPDX-License-Identifier: AGPL-3.0-or-later
//! The per-worker job queue and the shared epoch registry (spec §5.5). Task C2a.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::geom::DocKey;
use crate::pool::Priority;

/// Most jobs one lane holds.
#[allow(dead_code)] // used by Task C2b, which removes this line
pub(crate) const LANE_CAP: usize = 1024;

/// What a job does.
#[allow(dead_code)] // used by Task C2b, which removes this line
pub(crate) enum JobKind {
    /// Render these tiles of the page at `level`.
    Tiles { level: i8, tiles: Vec<(u16, u16)> },
    /// Extract the page's text.
    Text,
    /// Find this needle on the page.
    Search(String),
    /// Read the page's links.
    Links,
    /// Read the document's page boxes.
    Info,
}

impl JobKind {
    /// Jobs replace each other only within one tag.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn tag(&self) -> u8 {
        match self {
            JobKind::Tiles { .. } => 0,
            JobKind::Text => 1,
            JobKind::Search(_) => 2,
            JobKind::Links => 3,
            JobKind::Info => 4,
        }
    }
}

/// One unit of worker work.
#[allow(dead_code)] // used by Task C2b, which removes this line
pub(crate) struct Job {
    pub(crate) doc: DocKey,
    pub(crate) page: u32,
    pub(crate) priority: Priority,
    /// `None`: never stale (info, links).
    pub(crate) epoch: Option<u64>,
    pub(crate) kind: JobKind,
}

/// Three latest-wins FIFO lanes, served Visible, then Prefetch, then Thumbnail.
#[derive(Default)]
#[allow(dead_code)] // used by Task C2b, which removes this line
pub(crate) struct JobQueue {
    lanes: [VecDeque<Job>; 3],
}

impl JobQueue {
    /// An empty queue. Test-only: the pool builds its queues through `Default`.
    #[cfg(test)]
    pub(crate) fn new() -> JobQueue {
        JobQueue::default()
    }

    /// Adds or replaces (latest wins); returns `true` when a full lane dropped its oldest job.
    ///
    /// A job with the same `doc`, `page` and [`JobKind::tag`] already waiting in the lane is
    /// overwritten in place: the newer payload wins and keeps the older one's queue position, so a
    /// page asked for repeatedly is not starved.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn push(&mut self, job: Job) -> bool {
        let Some(lane) = self.lanes.get_mut(job.priority as usize) else {
            return false;
        };
        let tag = job.kind.tag();
        if let Some(slot) = lane
            .iter_mut()
            .find(|j| j.doc == job.doc && j.page == job.page && j.kind.tag() == tag)
        {
            *slot = job;
            return false;
        }
        let mut dropped = false;
        if lane.len() >= LANE_CAP {
            // Drop the front: the position queued longest. It is not always the stalest request,
            // because a refreshed job keeps its place (and so may carry the newest epoch), but
            // evicting it keeps the lane bounded; the `true` lets the caller count the drop.
            dropped = lane.pop_front().is_some();
        }
        lane.push_back(job);
        dropped
    }

    /// The next job; skips the Prefetch lane when `prefetch_paused`.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn pop(&mut self, prefetch_paused: bool) -> Option<Job> {
        let skip = prefetch_paused.then_some(Priority::Prefetch as usize);
        self.lanes
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| Some(*i) != skip)
            .find_map(|(_, lane)| lane.pop_front())
    }

    /// Removes jobs of `doc` whose epoch is below `current`; returns how many.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn drop_stale(&mut self, doc: DocKey, current: u64) -> usize {
        self.retain(|j| !(j.doc == doc && j.epoch.is_some_and(|e| e < current)))
    }

    /// Removes every job of `doc`.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn drop_doc(&mut self, doc: DocKey) -> usize {
        self.retain(|j| j.doc != doc)
    }

    /// Empties one lane.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn drop_lane(&mut self, priority: Priority) -> usize {
        self.lanes.get_mut(priority as usize).map_or(0, |lane| {
            let n = lane.len();
            lane.clear();
            n
        })
    }

    /// Jobs waiting in all lanes. Test-only: nothing outside the tests needs the count.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lanes.iter().map(VecDeque::len).sum()
    }

    /// Keeps the jobs `keep` accepts in every lane, in order; returns how many were removed.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    fn retain(&mut self, mut keep: impl FnMut(&Job) -> bool) -> usize {
        self.lanes
            .iter_mut()
            .map(|lane| {
                let before = lane.len();
                lane.retain(&mut keep);
                before - lane.len()
            })
            .sum()
    }
}

/// The current view epoch per document, shared by the pool front and every worker.
#[derive(Default)]
#[allow(dead_code)] // used by Task C2b, which removes this line
pub(crate) struct Epochs {
    map: Mutex<HashMap<DocKey, u64>>,
}

impl Epochs {
    /// The map, recovered if a panicking job poisoned the lock (spec §8.2 per-job isolation).
    #[allow(dead_code)] // used by Task C2b, which removes this line
    fn map(&self) -> MutexGuard<'_, HashMap<DocKey, u64>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Raises the epoch of `doc` to `epoch` if it is higher; returns whether it moved.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn raise(&self, doc: DocKey, epoch: u64) -> bool {
        let mut map = self.map();
        let cur = map.entry(doc).or_insert(0);
        let moved = epoch > *cur;
        if moved {
            *cur = epoch;
        }
        moved
    }

    /// The current epoch of `doc`; 0 for a document never raised (or removed).
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn current(&self, doc: DocKey) -> u64 {
        self.map().get(&doc).copied().unwrap_or(0)
    }

    /// Whether a job made under `epoch` is out of date; `None` never is.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn is_stale(&self, doc: DocKey, epoch: Option<u64>) -> bool {
        epoch.is_some_and(|e| e < self.current(doc))
    }

    /// Forgets `doc` (closed).
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn remove(&self, doc: DocKey) {
        self.map().remove(&doc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(doc: u64, page: u32, priority: Priority, epoch: u64, tile: u16) -> Job {
        Job {
            doc: DocKey(doc),
            page,
            priority,
            epoch: Some(epoch),
            kind: JobKind::Tiles {
                level: 0,
                tiles: vec![(tile, 0)],
            },
        }
    }

    fn tile_of(job: &Job) -> u16 {
        match &job.kind {
            JobKind::Tiles { tiles, .. } => tiles[0].0,
            _ => panic!("not a tile job"),
        }
    }

    #[test]
    fn lanes_are_served_in_priority_order_and_fifo_inside_a_lane() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 0, Priority::Thumbnail, 1, 9));
        q.push(tiles(1, 1, Priority::Prefetch, 1, 5));
        q.push(tiles(1, 2, Priority::Visible, 1, 1));
        q.push(tiles(1, 3, Priority::Visible, 1, 2));
        let order: Vec<u32> = std::iter::from_fn(|| q.pop(false))
            .map(|j| j.page)
            .collect();
        assert_eq!(order, vec![2, 3, 1, 0]);
    }

    #[test]
    fn the_latest_request_for_a_page_and_lane_wins_and_keeps_its_place() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 7, Priority::Visible, 1, 1));
        q.push(tiles(1, 8, Priority::Visible, 1, 1));
        q.push(tiles(1, 7, Priority::Visible, 2, 4));
        assert_eq!(q.len(), 2);
        let first = q.pop(false).unwrap();
        assert_eq!((first.page, first.epoch, tile_of(&first)), (7, Some(2), 4));
        assert_eq!(q.pop(false).unwrap().page, 8);
    }

    #[test]
    fn different_kinds_and_lanes_for_one_page_do_not_replace_each_other() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 7, Priority::Visible, 1, 1));
        q.push(Job {
            doc: DocKey(1),
            page: 7,
            priority: Priority::Visible,
            epoch: Some(1),
            kind: JobKind::Text,
        });
        q.push(tiles(1, 7, Priority::Prefetch, 1, 1));
        q.push(tiles(2, 7, Priority::Visible, 1, 1));
        assert_eq!(q.len(), 4);
    }

    #[test]
    fn stale_jobs_of_one_document_are_dropped_and_epochless_jobs_stay() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 0, Priority::Visible, 3, 0));
        q.push(tiles(1, 1, Priority::Prefetch, 4, 0));
        q.push(tiles(2, 0, Priority::Visible, 1, 0));
        q.push(Job {
            doc: DocKey(1),
            page: 0,
            priority: Priority::Visible,
            epoch: None,
            kind: JobKind::Info,
        });
        assert_eq!(q.drop_stale(DocKey(1), 4), 1);
        let left: Vec<(u64, u32)> = std::iter::from_fn(|| q.pop(false))
            .map(|j| (j.doc.0, j.page))
            .collect();
        assert_eq!(left, vec![(2, 0), (1, 0), (1, 1)]);
    }

    #[test]
    fn closing_a_document_drops_all_its_jobs() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 0, Priority::Visible, 1, 0));
        q.push(tiles(1, 1, Priority::Thumbnail, 1, 0));
        q.push(tiles(2, 1, Priority::Thumbnail, 1, 0));
        assert_eq!(q.drop_doc(DocKey(1)), 2);
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn pressure_pauses_and_empties_the_prefetch_lane() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 1, Priority::Prefetch, 1, 0));
        q.push(tiles(1, 2, Priority::Thumbnail, 1, 0));
        assert_eq!(
            q.pop(true).unwrap().page,
            2,
            "prefetch skipped while paused"
        );
        assert_eq!(q.drop_lane(Priority::Prefetch), 1);
        assert!(q.pop(false).is_none());
    }

    #[test]
    fn a_full_lane_drops_its_oldest_job() {
        let mut q = JobQueue::new();
        for page in 0..LANE_CAP as u32 {
            assert!(!q.push(tiles(1, page, Priority::Visible, 1, 0)));
        }
        assert!(
            q.push(tiles(1, 5000, Priority::Visible, 1, 0)),
            "reports the drop"
        );
        assert_eq!(q.len(), LANE_CAP);
        assert_eq!(q.pop(false).unwrap().page, 1, "page 0 was the oldest");
    }

    #[test]
    fn a_replacement_never_reports_a_drop_even_into_a_full_lane() {
        let mut q = JobQueue::new();
        q.push(tiles(1, 0, Priority::Visible, 1, 0));
        assert!(
            !q.push(tiles(1, 0, Priority::Visible, 2, 3)),
            "a plain refresh drops nothing"
        );
        for page in 1..LANE_CAP as u32 {
            assert!(!q.push(tiles(1, page, Priority::Visible, 1, 0)));
        }
        assert_eq!(q.len(), LANE_CAP);
        assert!(
            !q.push(tiles(1, 0, Priority::Visible, 3, 7)),
            "replacing in a full lane drops nothing"
        );
        assert_eq!(q.len(), LANE_CAP);
        let first = q.pop(false).unwrap();
        assert_eq!(
            (first.page, first.epoch, tile_of(&first)),
            (0, Some(3), 7),
            "page 0 kept its place"
        );
        assert_eq!(q.pop(false).unwrap().page, 1);
    }

    #[test]
    fn epochs_only_move_forward_and_mark_older_jobs_stale() {
        let e = Epochs::default();
        assert!(!e.is_stale(DocKey(1), Some(0)));
        assert!(e.raise(DocKey(1), 5));
        assert!(
            !e.raise(DocKey(1), 3),
            "an older epoch never lowers the current one"
        );
        assert_eq!(e.current(DocKey(1)), 5);
        assert!(e.is_stale(DocKey(1), Some(4)));
        assert!(!e.is_stale(DocKey(1), Some(5)));
        assert!(!e.is_stale(DocKey(1), None));
        assert!(
            !e.is_stale(DocKey(2), Some(0)),
            "other documents are independent"
        );
        e.remove(DocKey(1));
        assert_eq!(e.current(DocKey(1)), 0);
    }

    #[test]
    fn epochs_survive_a_lock_poisoned_by_a_panicking_job() {
        let e = Epochs::default();
        assert!(e.raise(DocKey(1), 2));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = e.map.lock().unwrap();
            panic!("a job panicked while holding the epochs");
        }));
        assert!(e.map.is_poisoned());
        assert_eq!(e.current(DocKey(1)), 2);
        assert!(e.is_stale(DocKey(1), Some(1)));
        assert!(e.raise(DocKey(1), 3));
        e.remove(DocKey(1));
        assert_eq!(e.current(DocKey(1)), 0);
    }
}
