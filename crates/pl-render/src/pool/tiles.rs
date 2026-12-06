// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tile planning (spec §8.3): which tiles of a PDF page a view needs, at which zoom level, and
//! the CPU tile cache that holds rendered tiles until the render thread uploads them. Task C3.
//!
//! The planner works on the page the render pool lays out: a PDF page described from its
//! document's `RenderEvent::Info`, rasterised by [`PageGeometry::raster_px`] (the pool's own
//! raster rule), so the last column and row of tiles it plans are the pool's to the pixel. It
//! plans nothing for note pages, EPUB pages waiting for their PDF, and PDF pages described before
//! Info arrived.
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

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::{Arc, Mutex, PoisonError};

use quick_cache::sync::{Cache, DefaultLifecycle};
use quick_cache::{DefaultHashBuilder, OptionsBuilder, Weighter};

use crate::geom::{DocKey, PageGeometry, PageKind, PdfInfo, Rect, tile_scale};
use crate::pool::buffers::BufferPool;
use crate::pool::{MAX_LEVEL, MIN_LEVEL, MemoryMode, PooledBuffer, TILE_PX, TileKey};

/// The CPU tile cache's full budget in bytes (spec §8.3: raster tiles, CPU, 64 MiB).
pub const CPU_TILE_BUDGET: u64 = 64 << 20;

/// The most tiles a plan holds along one axis, for its visible and its prefetch tiles alike. A
/// screen needs about 40 at most (a 16K-wide view at 1.25 × its pixel density, the most a level
/// rounds up), and its extended viewport three times that; a larger view (a caller asking for a
/// whole huge page at a high zoom) is planned around its centre, so a plan stays small (at most
/// 128 × 128 tiles per list) whatever it is asked.
const MAX_AXIS_TILES: u32 = 128;

/// How far past a tile edge, in raster pixels, a view must reach to want the next tile: the
/// page-unit to pixel mapping rounds, and a view ending on an edge must not ask for a tile it
/// does not show.
const EDGE_SLACK_PX: f64 = 1e-3;

/// The zoom level to render at for `zoom_dpr` (zoom × devicePixelRatio): the lowest level whose
/// scale is at least `zoom_dpr`, so tiles are never softer than the screen (a zoom within 1e-4 of
/// a level's scale in log space counts as that level, so an exact `1.25^L` lands on `L` despite
/// rounding). Clamped to `MIN_LEVEL..=MAX_LEVEL`; a zoom that is not a positive finite number is
/// level 0.
pub fn level_for(zoom_dpr: f32) -> i8 {
    if !(zoom_dpr.is_finite() && zoom_dpr > 0.0) {
        return 0;
    }
    let level = (zoom_dpr.ln() / 1.25_f32.ln() - 1e-4).ceil();
    level.clamp(f32::from(MIN_LEVEL), f32::from(MAX_LEVEL)) as i8
}

/// The page as the render pool lays it out, if tiles are planned for it: `page` must be a PDF
/// page whose geometry is the one [`PageGeometry::pdf_backed`] makes from `info`'s box for its
/// PDF page (size in points and page units, and rotation). `None` for a note page, an EPUB page
/// waiting for its PDF, no Info yet, Info that does not list the page, and a page described
/// before Info arrived (provisional, note-sized), which is not the page Info describes.
fn info_page(page: &PageGeometry, info: Option<&PdfInfo>) -> Option<PageGeometry> {
    let PageKind::PdfBacked { pdf_page, .. } = page.kind else {
        return None;
    };
    let b = info?.pages.get(usize::try_from(pdf_page).ok()?)?;
    let described = PageGeometry::pdf_backed(pdf_page, b);
    let same = described.kind == page.kind
        && described.width_pt == page.width_pt
        && described.height_pt == page.height_pt
        && described.width == page.width
        && described.height == page.height;
    same.then_some(described)
}

/// Tiles along a raster side of `px` pixels: `ceil(px / 512)`, at least 1.
fn tiles_along(px: u32) -> u32 {
    px.div_ceil(TILE_PX).max(1)
}

/// Columns and rows of the tile raster the render pool lays `page` out on at `level` (clamped to
/// `MIN_LEVEL..=MAX_LEVEL` as the pool clamps it): `ceil(raster_px / 512)` each way, from
/// [`PageGeometry::raster_px`]. Up to 65,536 each (the largest page at `MAX_LEVEL`), so `u32`.
/// `None` when no tiles are planned for the page (see [`plan_tiles`]): a note page, an EPUB page
/// waiting for its PDF, or a PDF page not described from `info`.
pub fn tile_grid(page: &PageGeometry, info: Option<&PdfInfo>, level: i8) -> Option<(u32, u32)> {
    let (w, h) = info_page(page, info)?.raster_px(level)?;
    Some((tiles_along(w), tiles_along(h)))
}

/// The tiles a view of a page needs at one zoom level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TilePlan {
    /// The zoom level, [`level_for`] of the zoom asked for.
    pub level: i8,
    /// `(tx, ty)` of the tiles the view shows, nearest the view centre first.
    pub visible: Vec<(u16, u16)>,
    /// `(tx, ty)` of the tiles of the extended viewport (the view grown by its own size on each
    /// side, spec §8.3) that are not visible, nearest the view centre first.
    pub prefetch: Vec<(u16, u16)>,
}

/// One axis of the page raster: its length in pixels, the page's extent in page units (the
/// page's left edge to its right, or its top to its bottom), the unit-to-pixel mapping, and the
/// view centre's column (or row).
struct Axis {
    len: u32,
    /// The page's first and last page-unit coordinate on this axis.
    page: (f32, f32),
    /// Pixel of a page-unit coordinate.
    to_px: fn(&PageGeometry, f32, f32) -> f32,
    centre: u32,
}

/// The pixel x of page-unit x at `s` pixels per point (fz page space through `to_pdf`).
fn px_x(g: &PageGeometry, x: f32, s: f32) -> f32 {
    g.units_to_pt(x, 0.0).0 * s
}

/// The pixel y of page-unit y at `s` pixels per point.
fn px_y(g: &PageGeometry, y: f32, s: f32) -> f32 {
    g.units_to_pt(0.0, y).1 * s
}

/// Tiles `first..=last` along one axis, and how many the view wanted before the
/// [`MAX_AXIS_TILES`] cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    first: u16,
    last: u16,
    wanted: u32,
}

impl Span {
    /// How many tiles the span keeps.
    fn kept(self) -> u32 {
        u32::from(self.last - self.first) + 1
    }
}

impl Axis {
    /// The tiles along this axis that `[lo, hi)` (page units) covers inside the page, or `None`.
    /// An end at or past a page edge is that edge of the raster exactly (`raster_px`'s 0 or its
    /// length), so a view reaching an edge always wants the edge tile the pool renders there;
    /// elsewhere the end is mapped to pixels, and a view must reach [`EDGE_SLACK_PX`] past a tile
    /// edge to want the next tile. At most [`MAX_AXIS_TILES`] tiles, those nearest the view
    /// centre.
    fn span(&self, g: &PageGeometry, s: f32, lo: f32, hi: f32) -> Option<Span> {
        let (start, end) = self.page;
        // `start` and `end` are finite, so neither side is NaN (`max` and `min` skip a NaN).
        if lo.max(start) >= hi.min(end) {
            return None;
        }
        let len = f64::from(self.len);
        let lo_px = if lo <= start {
            0.0
        } else {
            f64::from((self.to_px)(g, lo, s)).clamp(0.0, len)
        };
        let hi_px = if hi >= end {
            len
        } else {
            f64::from((self.to_px)(g, hi, s)).clamp(0.0, len)
        };
        let tile = f64::from(TILE_PX);
        let last_tile = f64::from(tiles_along(self.len) - 1);
        let first = (lo_px / tile).floor().clamp(0.0, last_tile);
        let last = ((hi_px - EDGE_SLACK_PX) / tile)
            .floor()
            .clamp(first, last_tile);
        let (first, last) = (first as u32, last as u32);
        let wanted = last - first + 1;
        let (first, last) = if wanted <= MAX_AXIS_TILES {
            (first, last)
        } else {
            let start = self
                .centre
                .saturating_sub(MAX_AXIS_TILES / 2 - 1)
                .clamp(first, last - (MAX_AXIS_TILES - 1));
            (start, start + MAX_AXIS_TILES - 1)
        };
        Some(Span {
            first: u16::try_from(first).unwrap_or(u16::MAX),
            last: u16::try_from(last).unwrap_or(u16::MAX),
            wanted,
        })
    }
}

/// Every tile of the columns `cols` and rows `rows`, nearest `centre` (raster pixels) first, ties
/// by row then column, leaving out those in `skip`.
fn tiles(
    cols: Span,
    rows: Span,
    centre: (f64, f64),
    skip: &HashSet<(u16, u16)>,
) -> Vec<(u16, u16)> {
    let cell = |i: u16| (f64::from(i) + 0.5) * f64::from(TILE_PX);
    let mut keyed: Vec<(f64, (u16, u16))> = (rows.first..=rows.last)
        .flat_map(|ty| (cols.first..=cols.last).map(move |tx| (tx, ty)))
        .filter(|t| !skip.contains(t))
        .map(|(tx, ty)| {
            let (dx, dy) = (cell(tx) - centre.0, cell(ty) - centre.1);
            (dx * dx + dy * dy, (tx, ty))
        })
        .collect();
    keyed.sort_unstable_by(|(da, a), (db, b)| da.total_cmp(db).then((a.1, a.0).cmp(&(b.1, b.0))));
    keyed.into_iter().map(|(_, t)| t).collect()
}

/// The plan of [`plan_tiles`], with or without its prefetch tiles.
fn plan(
    page: &PageGeometry,
    info: Option<&PdfInfo>,
    view: Rect,
    zoom_dpr: f32,
    prefetch: bool,
) -> TilePlan {
    let level = level_for(zoom_dpr);
    let mut out = TilePlan {
        level,
        visible: Vec::new(),
        prefetch: Vec::new(),
    };
    let Some(g) = info_page(page, info) else {
        return out;
    };
    let Some((w, h)) = g.raster_px(level) else {
        return out;
    };
    let Rect { x, y, w: vw, h: vh } = view;
    if ![x, y, vw, vh].iter().all(|v| v.is_finite()) || vw <= 0.0 || vh <= 0.0 {
        return out;
    }
    let s = tile_scale(level);
    // The view centre in raster pixels, from the view's mapped corners.
    let centre = (
        (f64::from(px_x(&g, x, s)) + f64::from(px_x(&g, x + vw, s))) / 2.0,
        (f64::from(px_y(&g, y, s)) + f64::from(px_y(&g, y + vh, s))) / 2.0,
    );
    let tile_of = |c: f64, len: u32| {
        (c / f64::from(TILE_PX))
            .floor()
            .clamp(0.0, f64::from(tiles_along(len) - 1)) as u32
    };
    let half = g.width / 2.0;
    let ax = Axis {
        len: w,
        page: (-half, half),
        to_px: px_x,
        centre: tile_of(centre.0, w),
    };
    let ay = Axis {
        len: h,
        page: (0.0, g.height),
        to_px: px_y,
        centre: tile_of(centre.1, h),
    };
    let none = HashSet::new();
    if let (Some(cols), Some(rows)) = (ax.span(&g, s, x, x + vw), ay.span(&g, s, y, y + vh)) {
        if cols.kept() < cols.wanted || rows.kept() < rows.wanted {
            // Documented behaviour (no screen asks for this many tiles: a view much larger than
            // its zoom implies), so it is logged, not asserted. Counts only.
            tracing::debug!(
                wanted_cols = cols.wanted,
                wanted_rows = rows.wanted,
                kept_cols = cols.kept(),
                kept_rows = rows.kept(),
                "visible tiles cut to those around the view centre"
            );
        }
        out.visible = tiles(cols, rows, centre, &none);
    }
    if prefetch {
        let grown = (
            ax.span(&g, s, x - vw, x + 2.0 * vw),
            ay.span(&g, s, y - vh, y + 2.0 * vh),
        );
        if let (Some(cols), Some(rows)) = grown {
            let visible: HashSet<(u16, u16)> = out.visible.iter().copied().collect();
            out.prefetch = tiles(cols, rows, centre, &visible);
        }
    }
    out
}

/// The tiles `view` needs on `page` at `zoom_dpr` (zoom × devicePixelRatio), at
/// [`level_for`]`(zoom_dpr)`.
///
/// `view` is in page units (x from the page's horizontal centre, y from its top); `visible` is
/// the tiles meeting `view ∩ page`, `prefetch` those meeting the view grown by one view size on
/// each side (spec §8.3 "an extended viewport of one screen on each side") that are not visible.
/// Both are ordered nearest the view centre first (squared distance from the centre of a tile's
/// 512-pixel cell to the view centre in raster pixels, ties by row then column), have no
/// duplicates, and hold at most 128 × 128 tiles: a larger view is planned around its centre, and
/// cutting visible tiles logs a debug event with the counts.
///
/// Tiles are planned only for a PDF page described from its document's `RenderEvent::Info`:
/// `page` must be the geometry [`PageGeometry::pdf_backed`] makes from `info`'s box for its PDF
/// page (as `describe_pages` does once it has Info). Otherwise the plan is empty: no Info yet, a
/// page described before Info arrived (provisional, note-sized: its raster is not the pool's), a
/// page Info does not list, a note page or an EPUB page waiting for its PDF (their backgrounds
/// are not PDF tiles). An empty, negative or non-finite `view` plans nothing either.
pub fn plan_tiles(
    page: &PageGeometry,
    info: Option<&PdfInfo>,
    view: Rect,
    zoom_dpr: f32,
) -> TilePlan {
    plan(page, info, view, zoom_dpr, true)
}

/// The tiles of the first screenful (`from_top`) or the last screenful of an adjacent page, for
/// prefetch (spec §8.3 "plus the adjacent pages"): the visible tiles of [`plan_tiles`] for a
/// `view_w` × `view_h` view centred horizontally at the page's top or bottom, at
/// [`level_for`]`(zoom_dpr)`. Empty under the same conditions as [`plan_tiles`].
pub fn plan_adjacent(
    page: &PageGeometry,
    info: Option<&PdfInfo>,
    view_w: f32,
    view_h: f32,
    zoom_dpr: f32,
    from_top: bool,
) -> Vec<(u16, u16)> {
    let y = if from_top { 0.0 } else { page.height - view_h };
    let view = Rect {
        x: -view_w / 2.0,
        y,
        w: view_w,
        h: view_h,
    };
    plan(page, info, view, zoom_dpr, false).visible
}

/// `estimated_items` for the cache, a sizing hint (eviction goes by weight): at most 62 keeps
/// quick_cache at one shard even if the explicit shard count were lost (it halves the shard count
/// until each shard expects at least 32 items), and one shard means a tile up to 97 % of the whole
/// budget is admitted (a sharded cache refuses one heavier than 97 % of a shard, and `get` would
/// then miss silently).
const ESTIMATED_TILES: usize = 32;

/// What a cached tile holds: its pixel allocation's capacity (a reused allocation can be larger
/// than the tile, best fit), plus the buffer's own struct and the shared pointer's counts, so the
/// budget bounds the cache's heap and a tile without pixels still weighs something (quick_cache
/// never evicts an entry of weight 0).
fn tile_weight(buf: &PooledBuffer) -> u64 {
    (buf.data.capacity() as u64)
        .saturating_add((size_of::<PooledBuffer>() + 2 * size_of::<usize>()) as u64)
}

/// Weighs a cached tile by [`tile_weight`].
#[derive(Clone)]
struct TileWeighter;

impl Weighter<TileKey, Arc<PooledBuffer>> for TileWeighter {
    fn weight(&self, _key: &TileKey, buf: &Arc<PooledBuffer>) -> u64 {
        tile_weight(buf)
    }
}

/// Rendered tiles waiting for upload (spec §8.3: raster tiles, CPU, 64 MiB, `quick_cache::sync`;
/// evicted after upload: the render thread [`TileCache::take`]s each tile it uploads). Weighed
/// by memory held ([`TileCache::weight`]), within a budget that halves while every window is
/// hidden or under memory pressure. One shard, so any tile up to 97 % of the budget is kept; a
/// heavier one is not stored. Past the budget, quick_cache (CLOCK-Pro) evicts to make room for
/// each new tile, which is itself kept, so mostly older tiles go first (not strictly the oldest).
/// `Send + Sync`.
pub struct TileCache {
    full: u64,
    budget: Mutex<u64>,
    inner: Cache<TileKey, Arc<PooledBuffer>, TileWeighter>,
}

impl TileCache {
    /// A cache of `budget_bytes` ([`CPU_TILE_BUDGET`] in the app).
    pub fn new(budget_bytes: u64) -> TileCache {
        let inner = match OptionsBuilder::new()
            .estimated_items_capacity(ESTIMATED_TILES)
            .weight_capacity(budget_bytes)
            .shards(1)
            .build()
        {
            Ok(options) => Cache::with_options(
                options,
                TileWeighter,
                DefaultHashBuilder::default(),
                DefaultLifecycle::default(),
            ),
            // Unreachable: both required options are set. The fallback is one shard as well.
            Err(_) => Cache::with_weighter(ESTIMATED_TILES, budget_bytes, TileWeighter),
        };
        TileCache {
            full: budget_bytes,
            budget: Mutex::new(budget_bytes),
            inner,
        }
    }

    /// Caches `buf` as `key` (replacing a tile cached as `key`), evicting others to stay within
    /// the budget; a tile heavier than 97 % of the budget is dropped instead.
    pub fn insert(&self, key: TileKey, buf: PooledBuffer) {
        self.inner.insert(key, Arc::new(buf));
    }

    /// The cached tile `key`, left in the cache.
    pub fn get(&self, key: &TileKey) -> Option<Arc<PooledBuffer>> {
        self.inner.get(key)
    }

    /// Removes the cached tile `key` and returns it: the render thread takes each tile it uploads
    /// (spec §8.3 "evicted after upload").
    pub fn take(&self, key: &TileKey) -> Option<Arc<PooledBuffer>> {
        self.inner.remove(key).map(|(_, buf)| buf)
    }

    /// Drops every cached tile of `doc` (the document closed).
    pub fn evict_doc(&self, doc: DocKey) {
        self.inner.retain(|k, _| k.doc != doc);
    }

    /// The full budget in [`MemoryMode::Normal`], half of it when hidden or under pressure (spec
    /// §8.3, §13.1); halving evicts at once.
    pub fn set_mode(&self, mode: MemoryMode) {
        let target = match mode {
            MemoryMode::Normal => self.full,
            MemoryMode::Hidden | MemoryMode::Pressure => self.full / 2,
        };
        let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
        if *budget != target {
            self.inner.set_capacity(target);
            *budget = target;
        }
    }

    /// The memory the cached tiles hold, in bytes: each tile's pixel allocation (its capacity)
    /// plus a few bytes of bookkeeping. At most [`TileCache::budget`].
    pub fn weight(&self) -> u64 {
        self.inner.weight()
    }

    /// The budget in bytes for the current [`MemoryMode`].
    pub fn budget(&self) -> u64 {
        *self.budget.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A `bytes`-byte zeroed tile buffer (`bytes / 4` × 1 pixels) without a render, so tests can
/// size cache entries. Its pool is gone when it returns, so the allocation is freed on drop.
#[doc(hidden)]
pub fn test_buffer(bytes: usize) -> PooledBuffer {
    let pool = BufferPool::new(1);
    PooledBuffer::new(
        vec![0; bytes],
        u32::try_from(bytes / 4).unwrap_or(u32::MAX),
        1,
        &pool,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::PdfPageBox;

    #[test]
    fn a_tile_weighs_its_allocation_not_its_length() {
        let pool = BufferPool::new(1);
        // A reused allocation: a full tile's capacity behind a 16-byte edge tile.
        let mut data = Vec::with_capacity(1 << 20);
        data.resize(16, 0);
        let buf = PooledBuffer::new(data, 4, 1, &pool);
        assert!(tile_weight(&buf) >= 1 << 20, "{}", tile_weight(&buf));
        let cache = TileCache::new(4 << 20);
        cache.insert(
            TileKey {
                doc: DocKey(1),
                page: 0,
                level: 0,
                tx: 0,
                ty: 0,
            },
            buf,
        );
        assert!(cache.weight() >= 1 << 20, "{}", cache.weight());
        let empty = PooledBuffer::new(Vec::new(), 0, 0, &pool);
        assert!(tile_weight(&empty) > 0, "bookkeeping counts");
    }

    #[test]
    fn a_view_reaching_the_page_edge_wants_the_pools_last_column_even_when_mapping_falls_short() {
        // Page widths whose raster just passes a multiple of 512 px. Mapped from page units, the
        // page's right edge can land on or before that multiple, which would drop the pool's
        // one-pixel-wide last column; the edge is the raster's own length instead.
        let mut short = 0;
        for level in [-3_i8, 0, 2, 5] {
            let s = tile_scale(level);
            for k in 1..=8_u32 {
                let at = (512 * k) as f32 / s;
                for step in -40..=40 {
                    let w_pt = at * (1.0 + step as f32 * 1e-7);
                    let b = PdfPageBox {
                        crop_w_pt: w_pt,
                        crop_h_pt: 100.0,
                        rotate: 0,
                    };
                    let info = PdfInfo { pages: vec![b] };
                    let g = PageGeometry::pdf_backed(0, &b);
                    let (rw, _) = g.raster_px(level).unwrap();
                    let full = Rect {
                        x: -g.width / 2.0,
                        y: 0.0,
                        w: g.width,
                        h: g.height,
                    };
                    let plan = plan_tiles(&g, Some(&info), full, crate::pool::level_scale(level));
                    let cols: HashSet<u16> = plan.visible.iter().map(|t| t.0).collect();
                    assert_eq!(
                        cols.len() as u32,
                        tiles_along(rw),
                        "{w_pt} pt at level {level}: raster {rw} px"
                    );
                    let edge = f64::from(px_x(&g, g.width / 2.0, s));
                    if rw > 512 * k && edge - EDGE_SLACK_PX <= f64::from(512 * k) {
                        short += 1;
                    }
                }
            }
        }
        assert!(
            short > 0,
            "the cases must include an edge the mapping puts short"
        );
    }

    #[test]
    fn a_window_of_tiles_is_kept_around_an_off_centre_view() {
        let ax = Axis {
            len: 65_536 * TILE_PX,
            page: (0.0, 1.0),
            to_px: px_x,
            centre: 10,
        };
        let g = PageGeometry::pdf_backed(
            0,
            &PdfPageBox {
                crop_w_pt: 100.0,
                crop_h_pt: 100.0,
                rotate: 0,
            },
        );
        // The whole axis, centre near its start: the first 128 tiles.
        assert_eq!(ax.span(&g, 1.0, -1.0, 2.0), Some(window(0)));
        let near_end = Axis {
            centre: 65_530,
            ..ax
        };
        assert_eq!(near_end.span(&g, 1.0, -1.0, 2.0), Some(window(65_408)));
        let middle = Axis {
            centre: 1000,
            ..near_end
        };
        assert_eq!(middle.span(&g, 1.0, -1.0, 2.0), Some(window(937)));
    }

    /// The 128 tiles from `first`, of the 65,536 the whole axis wants.
    fn window(first: u16) -> Span {
        Span {
            first,
            last: first + 127,
            wanted: 65_536,
        }
    }

    /// The events of the test's own thread as `LEVEL field=value …` lines (pl-render has no
    /// tracing-subscriber; the same minimal subscriber as template_draw's tests).
    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<String>>>);

    impl tracing::Subscriber for Logs {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            use std::fmt::Write as _;
            let mut line = event.metadata().level().to_string();
            event.record(
                &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    let _ = write!(line, " {}={value:?}", field.name());
                },
            );
            self.0.lock().unwrap().push(line);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn cutting_visible_tiles_logs_the_counts_and_nothing_else() {
        let logs = Logs::default();
        let _capture = tracing::subscriber::set_default(logs.clone());
        let b = PdfPageBox {
            crop_w_pt: 734_603.0,
            crop_h_pt: 734_603.0,
            rotate: 0,
        };
        let info = PdfInfo { pages: vec![b] };
        let g = PageGeometry::pdf_backed(0, &b);
        let full = Rect {
            x: -g.width / 2.0,
            y: 0.0,
            w: g.width,
            h: g.height,
        };
        let zoom = crate::pool::level_scale(MAX_LEVEL);
        assert_eq!(
            plan_tiles(&g, Some(&info), full, zoom).visible.len(),
            128 * 128
        );
        assert_eq!(
            *logs.0.lock().unwrap(),
            [
                "DEBUG message=visible tiles cut to those around the view centre wanted_cols=65536 \
                 wanted_rows=65536 kept_cols=128 kept_rows=128"
            ]
        );
        // A screen-sized view at the same zoom wants no cut, and logs nothing.
        logs.0.lock().unwrap().clear();
        let screen = Rect {
            x: 0.0,
            y: 1000.0,
            w: 2880.0 / zoom,
            h: 1920.0 / zoom,
        };
        assert!(!plan_tiles(&g, Some(&info), screen, zoom).visible.is_empty());
        assert!(logs.0.lock().unwrap().is_empty());
    }
}
