// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the fills of this thread reported (tests only): how many fills each sweep made, how many
//! of them lyon recovered in, and the largest snap seen (G20). Tests can also force the horizontal
//! refill past its trigger, and make it fail, at its end or in its middle (G20b), to reach those
//! paths without a recovering stroke.

use std::cell::Cell;
use std::panic::resume_unwind;

use lyon_tessellation::{FillOptions, FillTessellator};

use super::Outcome;

/// Which sweep a fill was made with; a horizontal one says how it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sweep {
    Vertical,
    Horizontal(Outcome),
    /// The vertical one made again after a horizontal one completed and the budget refused its copy.
    VerticalAgain,
}

/// Vertical fills, the vertical fills lyon recovered in, horizontal refills, the completed ones
/// lyon recovered in too, the ones that did not complete (the vertical fill was kept), of those
/// the ones the budget refused and the ones a forced panic ended, the completed ones whose copy
/// into the mesh the budget refused (the vertical fill was kept), and the largest move of a vertex
/// onto an edge as a fraction of lyon's snap radius (half its tolerance).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Counts {
    pub(super) vertical: u64,
    pub(super) vertical_recovered: u64,
    pub(super) horizontal: u64,
    pub(super) horizontal_recovered: u64,
    pub(super) horizontal_incomplete: u64,
    pub(super) horizontal_refused: u64,
    pub(super) horizontal_panicked: u64,
    pub(super) horizontal_dropped: u64,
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
    /// After every vertical fill, bypassing the trigger; from its middle on, every vertex finds the
    /// sink's list full ([`full`]), so the refill grows it until the budget refuses.
    RefusedRefill,
    /// The same, but the refill panics at the vertex after the first such growth.
    PanickedRefill,
    /// Only when lyon recovered; from its middle on, the refill finds the sink's list full once, so
    /// it completes holding more than the vertical fill did.
    GrownRefill,
    /// The vertical fill panics at its second vertex: no fill is kept.
    PanickedFill,
}

thread_local! {
    static COUNTS: Cell<Counts> = Cell::new(Counts::default());
    /// Of the fills kept since [`take_kept_snap`]: the largest snap before the last piece, and the
    /// last piece's (its horizontal fill's, once that one is kept instead of the vertical one).
    static KEPT_SNAP: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    static FORCE: Cell<Force> = const { Cell::new(Force::Off) };
    /// The vertices of the last vertical fill, and how often [`full`] held in its refill.
    static REFILL: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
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
        Force::Off | Force::GrownRefill | Force::PanickedFill => (false, false),
        Force::Refill | Force::RefusedRefill | Force::PanickedRefill => (true, false),
        Force::FailedRefill => (true, true),
    }
}

/// Whether the sink must take its vertex list as full although it is not, asked before the vertex
/// after the first `made` of a fill (`refill`: the horizontal one): the faults of
/// [`Force::RefusedRefill`], [`Force::PanickedRefill`] and [`Force::GrownRefill`], from the vertex
/// on at which the refill has made half as many as the vertical fill. The growth that follows, its charge and its refusal
/// are the sink's own. Also where the forced panics happen, [`Force::PanickedFill`]'s too. They
/// unwind as a panic does, without its message and backtrace (a test makes thousands).
pub(super) fn full(refill: bool, made: usize) -> bool {
    let force = FORCE.with(Cell::get);
    if !refill {
        if force == Force::PanickedFill && made > 0 {
            resume_unwind(Box::new("forced in a fill"));
        }
        REFILL.with(|r| r.set((made + 1, 0)));
        return false;
    }
    let (vertical, grown) = REFILL.with(Cell::get);
    let faulty = match force {
        Force::RefusedRefill | Force::PanickedRefill => true,
        Force::GrownRefill => grown == 0,
        _ => false,
    };
    if !faulty || made < vertical / 2 {
        return false;
    }
    if force == Force::PanickedRefill && grown > 0 {
        COUNTS.with(|c| {
            let n = c.get();
            c.set(Counts {
                horizontal_panicked: n.horizontal_panicked + 1,
                ..n
            });
        });
        resume_unwind(Box::new("forced in the middle of a refill"));
    }
    REFILL.with(|r| r.set((vertical, grown + 1)));
    true
}

/// Counts the fill `tess` just made with `options`.
pub(super) fn record(sweep: Sweep, tess: &FillTessellator, options: &FillOptions) {
    let recovered = u64::from(tess.recoveries() > 0);
    let snap = tess.largest_snap();
    KEPT_SNAP.with(|k| {
        let (before, last) = k.get();
        match sweep {
            Sweep::Vertical => k.set((before.max(last), snap)),
            Sweep::Horizontal(Outcome::Done) | Sweep::VerticalAgain => k.set((before, snap)),
            // The vertical fill is made again and kept: lyon is deterministic, the snap is its.
            Sweep::Horizontal(_) => {}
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
            Sweep::Horizontal(Outcome::Done) => {
                n.horizontal += 1;
                n.horizontal_recovered += recovered;
            }
            Sweep::Horizontal(ended) => {
                n.horizontal += 1;
                n.horizontal_incomplete += 1;
                n.horizontal_refused += u64::from(ended == Outcome::Budget);
            }
            Sweep::VerticalAgain => n.horizontal_dropped += 1,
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
