// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the fills of this thread reported (tests only): how many fills each sweep made, how many
//! of them lyon recovered in, and the largest snap seen (G20). Tests can also force the horizontal
//! refill past its trigger, and make it fail, to reach those paths without a recovering stroke.

use std::cell::Cell;

use lyon_tessellation::{FillOptions, FillTessellator};

/// Which sweep a fill was made with; a horizontal one says whether it completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sweep {
    Vertical,
    Horizontal(bool),
}

/// Vertical fills, the vertical fills lyon recovered in, horizontal refills, the completed ones
/// lyon recovered in too, the ones that did not complete (the vertical fill was kept), and the
/// largest move of a vertex onto an edge as a fraction of lyon's snap radius (half its tolerance).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Counts {
    pub(super) vertical: u64,
    pub(super) vertical_recovered: u64,
    pub(super) horizontal: u64,
    pub(super) horizontal_recovered: u64,
    pub(super) horizontal_incomplete: u64,
    pub(super) largest_snap: f32,
}

/// How the horizontal refill is reached.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Force {
    /// Only when lyon recovered (the product's trigger).
    #[default]
    Off,
    /// After every vertical fill, bypassing the trigger.
    Refill,
    /// After every vertical fill, bypassing the trigger, and taken as not completed.
    FailedRefill,
}

thread_local! {
    static COUNTS: Cell<Counts> = Cell::new(Counts::default());
    /// Of the fills kept since [`take_kept_snap`]: the largest snap before the last piece, and the
    /// last piece's (its horizontal fill's, once that one is kept instead of the vertical one).
    static KEPT_SNAP: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    static FORCE: Cell<Force> = const { Cell::new(Force::Off) };
}

/// Sets how this thread's fills reach the horizontal refill, until the guard is dropped.
pub(super) fn force(mode: Force) -> Forced {
    FORCE.with(|f| f.set(mode));
    Forced
}

/// Sets [`Force::Off`] again when dropped (also when a test fails while forcing).
#[must_use = "the force ends when this is dropped"]
pub(super) struct Forced;

impl Drop for Forced {
    fn drop(&mut self) {
        FORCE.with(|f| f.set(Force::Off));
    }
}

/// `(refill whatever lyon reported, take the refill as not completed)`.
pub(super) fn forced() -> (bool, bool) {
    match FORCE.with(Cell::get) {
        Force::Off => (false, false),
        Force::Refill => (true, false),
        Force::FailedRefill => (true, true),
    }
}

/// Counts the fill `tess` just made with `options`.
pub(super) fn record(sweep: Sweep, tess: &FillTessellator, options: &FillOptions) {
    let recovered = u64::from(tess.recoveries() > 0);
    let snap = tess.largest_snap();
    KEPT_SNAP.with(|k| {
        let (before, last) = k.get();
        match sweep {
            Sweep::Vertical => k.set((before.max(last), snap)),
            Sweep::Horizontal(true) => k.set((before, snap)),
            // The vertical fill is made again and kept: lyon is deterministic, the snap is its.
            Sweep::Horizontal(false) => {}
        }
    });
    let snap = snap / (options.tolerance * 0.5);
    COUNTS.with(|c| {
        let mut n = c.get();
        match sweep {
            Sweep::Vertical => {
                n.vertical += 1;
                n.vertical_recovered += recovered;
            }
            Sweep::Horizontal(true) => {
                n.horizontal += 1;
                n.horizontal_recovered += recovered;
            }
            Sweep::Horizontal(false) => {
                n.horizontal += 1;
                n.horizontal_incomplete += 1;
            }
        }
        n.largest_snap = n.largest_snap.max(snap);
        c.set(n);
    });
}

/// The largest distance (page units) lyon moved a vertex onto an edge in the fills kept since the
/// last call, which resets it: 0 when it moved none. Apart from [`Counts`], so that reading it for
/// one fill leaves the counts of several alone.
pub(super) fn take_kept_snap() -> f32 {
    let (before, last) = KEPT_SNAP.with(|k| k.replace((0.0, 0.0)));
    before.max(last)
}

/// The counts since the last call, which resets them.
pub(super) fn take() -> Counts {
    COUNTS.with(|c| c.replace(Counts::default()))
}
