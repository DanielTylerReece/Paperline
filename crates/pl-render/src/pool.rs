// SPDX-License-Identifier: AGPL-3.0-or-later
//! The MuPDF worker pool (spec §8.2, §8.3): K dedicated threads, each its own MuPDF context
//! family, page-affinity routing, latest-wins priority queues, epoch cancellation. Types by Task
//! C2a, workers by C2b, tile planning and the CPU tile cache by C3.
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

pub(crate) mod buffers;
pub(crate) mod queue;
pub mod tiles;

use std::sync::{Arc, Weak};

use crate::error::RenderError;
use crate::geom::{DocKey, PdfInfo};
use crate::text::{PageLink, PageText, Quad};

/// Edge length of a raster tile in pixels.
pub const TILE_PX: u32 = 512;
/// Lowest zoom level (`1.25^-12`, about 7 % of 1:1).
pub const MIN_LEVEL: i8 = -12;
/// Highest zoom level (`1.25^12`, about 14.6× 1:1).
pub const MAX_LEVEL: i8 = 12;

/// Pixels per page unit at `level`: `1.25^level` (spec §8.3 "Zoom levels step by ×1.25").
///
/// Levels `MIN_LEVEL..=MAX_LEVEL` read a table computed at compile time, so the tile planner and
/// the workers get the same bits for a level; other levels use the same arithmetic at run time.
pub fn level_scale(level: i8) -> f32 {
    usize::try_from(i16::from(level) - i16::from(MIN_LEVEL))
        .ok()
        .and_then(|i| LEVEL_SCALES.get(i))
        .copied()
        .unwrap_or_else(|| scale_at(level))
}

/// How many zoom levels there are (`MIN_LEVEL..=MAX_LEVEL`).
const LEVELS: usize = (MAX_LEVEL as i16 - MIN_LEVEL as i16 + 1) as usize;

/// [`level_scale`] of every level from `MIN_LEVEL` to `MAX_LEVEL`, evaluated at compile time.
const LEVEL_SCALES: [f32; LEVELS] = {
    let mut table = [0.0_f32; LEVELS];
    let mut rest: &mut [f32] = &mut table;
    let mut level = MIN_LEVEL;
    while let [slot, tail @ ..] = rest {
        *slot = scale_at(level);
        level += 1;
        rest = tail;
    }
    table
};

/// `1.25^level` from basic IEEE operations only: repeated multiplication by 1.25 in `f64` (exact
/// up to `1.25^22`, since `5^22 < 2^53`), the reciprocal for a negative level, one rounding to
/// `f32`. `f32::powi`'s precision is documented as platform- and call-dependent; this gives the
/// same bits at compile time, at run time and on every platform.
const fn scale_at(level: i8) -> f32 {
    let mut scale = 1.0_f64;
    let mut n = level.unsigned_abs();
    while n > 0 {
        scale *= 1.25;
        n -= 1;
    }
    if level < 0 {
        scale = 1.0 / scale;
    }
    scale as f32
}

/// Which queue lane a job waits in. Declaration order is service order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Priority {
    /// On screen now.
    Visible,
    /// The extended viewport and the adjacent pages.
    Prefetch,
    /// Library and filmstrip thumbnails.
    Thumbnail,
}

/// Tiles wanted for one page at one zoom level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileRequest {
    /// The open document.
    pub doc: DocKey,
    /// 0-based page index in the PDF.
    pub page: u32,
    /// Zoom level, see [`level_scale`].
    pub level: i8,
    /// `(tx, ty)` tile coordinates, in the order they should render.
    pub tiles: Vec<(u16, u16)>,
    /// Queue lane.
    pub priority: Priority,
    /// The view epoch the request was made under.
    pub epoch: u64,
}

/// Identifies one rendered tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    /// The open document.
    pub doc: DocKey,
    /// 0-based page index in the PDF.
    pub page: u32,
    /// Zoom level.
    pub level: i8,
    /// Tile column.
    pub tx: u16,
    /// Tile row.
    pub ty: u16,
}

/// How hard the caches may hold memory (spec §8.3, §13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryMode {
    /// Full budgets.
    Normal,
    /// Every window hidden or minimised: budgets halve.
    Hidden,
    /// The system reported memory pressure: evict to 50 % now and pause prefetch.
    Pressure,
}

/// RGBA8888 premultiplied pixels with tightly packed rows; the allocation returns to its pool on drop.
pub struct PooledBuffer {
    data: Vec<u8>,
    width: u32,
    height: u32,
    home: Weak<buffers::BufferPool>,
}

impl PooledBuffer {
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn new(
        data: Vec<u8>,
        width: u32,
        height: u32,
        home: &Arc<buffers::BufferPool>,
    ) -> PooledBuffer {
        PooledBuffer {
            data,
            width,
            height,
            home: Arc::downgrade(home),
        }
    }

    /// The pixels, `width × height × 4` bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }
}

impl Drop for PooledBuffer {
    fn drop(&mut self) {
        if let Some(home) = self.home.upgrade() {
            home.give(std::mem::take(&mut self.data));
        }
    }
}

impl std::fmt::Debug for PooledBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PooledBuffer({}x{})", self.width, self.height)
    }
}

/// A result from a worker. No `Debug`: `Text` carries document text.
pub enum RenderEvent {
    /// One rendered tile.
    Tile {
        /// Which tile.
        key: TileKey,
        /// Its pixels.
        buf: PooledBuffer,
        /// The epoch of the request that produced it.
        epoch: u64,
    },
    /// Page boxes for the whole document, or why they could not be read.
    Info {
        /// The document.
        doc: DocKey,
        /// The boxes.
        info: Result<PdfInfo, RenderError>,
    },
    /// The document is encrypted and no (or a wrong) password was given.
    NeedsPassword {
        /// The document.
        doc: DocKey,
    },
    /// Extracted text of a page.
    Text {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// The text.
        text: Arc<PageText>,
        /// The request's epoch.
        epoch: u64,
    },
    /// Search hits on a page, in page units.
    SearchHits {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// One quad per hit fragment.
        quads: Vec<Quad>,
        /// The request's epoch.
        epoch: u64,
    },
    /// The links on a page, in page units.
    Links {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// The links.
        links: Vec<PageLink>,
    },
    /// A job on this page failed; the page shows the reason (spec §13.1).
    PageError {
        /// The document.
        doc: DocKey,
        /// 0-based page index.
        page: u32,
        /// Why.
        reason: RenderError,
    },
}

// Contract checks for the types above. Named `type_tests` so Task C2b's `mod tests` (crate-private
// statistics) can be added next to it unchanged.
#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn levels_step_by_a_quarter_from_about_7_percent_to_about_14_6_times() {
        assert_eq!(level_scale(0), 1.0);
        assert_eq!(level_scale(1), 1.25);
        assert!((level_scale(-1) - 0.8).abs() < 1e-6);
        assert!((level_scale(MAX_LEVEL) - 14.552).abs() < 1e-3);
        assert!((level_scale(MIN_LEVEL) - 0.068_72).abs() < 1e-5);
        for level in MIN_LEVEL..MAX_LEVEL {
            let step = level_scale(level + 1) / level_scale(level);
            assert!((step - 1.25).abs() < 1e-5, "level {level} steps by {step}");
        }
    }

    #[test]
    fn every_level_reads_its_compile_time_table_entry_within_half_an_ulp_of_1_25_pow_level() {
        assert_eq!(LEVEL_SCALES.len(), 25);
        for (level, &entry) in (MIN_LEVEL..=MAX_LEVEL).zip(LEVEL_SCALES.iter()) {
            assert_eq!(
                level_scale(level).to_bits(),
                entry.to_bits(),
                "level {level}"
            );
            // 1.25^n = 5^n / 4^n, from exact integers: exact in f64 for n <= 12, one rounding for
            // the reciprocal. A correctly rounded f32 is within half an ulp, at most 2^-24 × value.
            let n = u32::from(level.unsigned_abs());
            let (five, four) = (5_u64.pow(n) as f64, 4_u64.pow(n) as f64);
            let exact = if level < 0 { four / five } else { five / four };
            let err = (f64::from(entry) - exact).abs();
            assert!(
                err <= exact * (2_f64.powi(-24) + 2_f64.powi(-50)),
                "level {level}: {entry} is {err} from {exact}"
            );
        }
        assert_eq!(level_scale(4), 625.0 / 256.0, "exact in f32");
    }

    #[test]
    fn levels_outside_the_range_use_the_same_arithmetic() {
        let above = level_scale(MAX_LEVEL + 1);
        let exact = 5_u64.pow(13) as f64 / 4_u64.pow(13) as f64;
        assert!((f64::from(above) - exact).abs() <= exact * 2_f64.powi(-24));
        assert!((above / level_scale(MAX_LEVEL) - 1.25).abs() < 1e-6);
        assert!((level_scale(MIN_LEVEL) / level_scale(MIN_LEVEL - 1) - 1.25).abs() < 1e-6);
        for extreme in [i8::MIN, i8::MAX] {
            let s = level_scale(extreme);
            assert!(s.is_finite() && s > 0.0, "level {extreme} gives {s}");
        }
    }

    #[test]
    fn a_pooled_buffer_prints_only_its_size() {
        let pool = buffers::BufferPool::new(1);
        let buf = PooledBuffer::new(vec![7; 2 * 3 * 4], 2, 3, &pool);
        assert_eq!(format!("{buf:?}"), "PooledBuffer(2x3)");
        assert_eq!(
            (buf.width(), buf.height(), buf.as_slice().len()),
            (2, 3, 24)
        );
    }

    #[test]
    fn buffers_and_events_cross_threads_and_a_buffer_dropped_elsewhere_returns_home() {
        fn is_send<T: Send>() {}
        is_send::<PooledBuffer>();
        is_send::<RenderEvent>();
        let pool = buffers::BufferPool::new(1);
        let buf = PooledBuffer::new(pool.take(16), 2, 2, &pool);
        std::thread::spawn(move || drop(buf)).join().unwrap();
        assert_eq!(pool.free_count(), 1);
    }
}
