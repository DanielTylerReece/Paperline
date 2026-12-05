// SPDX-License-Identifier: AGPL-3.0-or-later
//! Translucent and erase-area strokes as filled outlines (spec §8.4). A stub until Task C6 fills
//! it: the pending strokes of a run produce no vertices yet.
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

use crate::ink::builder::Run;

/// Tessellates `run.pending` into `run.vertices` at `tolerance` page units (Task C6). The stub
/// returns the run unchanged.
pub(crate) fn fill(run: Run, tolerance: f32) -> Run {
    let _ = tolerance;
    run
}
