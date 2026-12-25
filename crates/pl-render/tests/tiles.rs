// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C3: tile planning (spec §8.3) and the CPU tile cache budget.

use std::collections::HashSet;
use std::time::Duration;

use crossbeam_channel::{Receiver, bounded};
use pl_format::fixtures;
use pl_format::ids::Hash;
use pl_format::json::Content;
use pl_render::geom::{
    DocKey, FileRef, PageGeometry, PdfInfo, PdfPageBox, Rect, UNITS_PER_PT, describe_pages,
};
use pl_render::pool::tiles::{
    CPU_TILE_BUDGET, TileCache, TilePlan, level_for, plan_adjacent, plan_tiles, tile_grid,
};
use pl_render::pool::{
    MAX_LEVEL, MIN_LEVEL, MemoryMode, Priority, RenderEvent, RenderPool, TILE_PX, TileKey,
    TileRequest, level_scale,
};
use proptest::prelude::*;

const W: f32 = 1404.0; // a note-sized page in page units, here a PDF page of that size
const H: f32 = 1872.0;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

/// A one-page PDF's Info with a `w` × `h` point page (unrotated), and that page described from it.
fn pdf_page_pt(w: f32, h: f32, rotate: u16) -> (PageGeometry, PdfInfo) {
    let b = PdfPageBox {
        crop_w_pt: w,
        crop_h_pt: h,
        rotate,
    };
    (PageGeometry::pdf_backed(0, &b), PdfInfo { pages: vec![b] })
}

/// A PDF page of about `w` × `h` page units, described from its Info.
fn pdf_page(w: f32, h: f32) -> (PageGeometry, PdfInfo) {
    pdf_page_pt(w / UNITS_PER_PT, h / UNITS_PER_PT, 0)
}

fn plan(page: &(PageGeometry, PdfInfo), view: Rect, zoom: f32) -> TilePlan {
    plan_tiles(&page.0, Some(&page.1), view, zoom)
}

#[test]
fn level_for_never_renders_softer_than_the_screen() {
    assert_eq!(level_for(1.0), 0);
    assert_eq!(level_for(1.5), 2, "1.25^2 = 1.5625 >= 1.5");
    assert_eq!(level_for(0.5), -3, "1.25^-3 = 0.512 >= 0.5");
    assert_eq!(level_for(1.25), 1);
    assert_eq!(level_for(1000.0), MAX_LEVEL);
    assert_eq!(level_for(0.0001), MIN_LEVEL);
    assert_eq!(level_for(f32::NAN), 0);
    assert_eq!(level_for(-2.0), 0);
    assert_eq!(level_for(0.0), 0);
    assert_eq!(level_for(f32::INFINITY), 0);
    for level in MIN_LEVEL..=MAX_LEVEL {
        assert_eq!(
            level_for(level_scale(level)),
            level,
            "a zoom of exactly 1.25^{level} renders at level {level}"
        );
    }
}

#[test]
fn the_grid_counts_partial_tiles() {
    let note_sized = pdf_page(W, H);
    let grid = |p: &(PageGeometry, PdfInfo), level| tile_grid(&p.0, Some(&p.1), level);
    assert_eq!(
        grid(&note_sized, 0),
        Some((3, 4)),
        "1404 / 512 → 3 columns, 1872 / 512 → 4 rows"
    );
    assert_eq!(grid(&note_sized, -12), Some((1, 1)));
    assert_eq!(grid(&pdf_page(1.0, 1.0), 0), Some((1, 1)));
    // A US letter page rasterises to 1921 × 2486 px at level 0, 4690 × 6070 at level 4 and
    // 984 × 1273 at level -3 (612 × 792 pt × 226/72 × 1.25^L, rounded up).
    let letter = pdf_page_pt(612.0, 792.0, 0);
    assert_eq!(grid(&letter, 0), Some((4, 5)));
    assert_eq!(grid(&letter, 4), Some((10, 12)));
    assert_eq!(grid(&letter, -3), Some((2, 3)));
    // A quarter turn swaps columns and rows; levels outside the range are clamped like the pool's.
    assert_eq!(grid(&pdf_page_pt(612.0, 792.0, 90), 0), Some((5, 4)));
    assert_eq!(grid(&letter, i8::MAX), grid(&letter, MAX_LEVEL));
    assert_eq!(grid(&letter, i8::MIN), grid(&letter, MIN_LEVEL));
}

#[test]
fn a_full_page_view_at_1x_wants_every_tile_and_no_prefetch() {
    let page = pdf_page(W, H);
    let g = &page.0;
    let plan = plan(&page, rect(-g.width / 2.0, 0.0, g.width, g.height), 1.0);
    assert_eq!(plan.level, 0);
    assert_eq!(plan.visible.len(), 12);
    assert!(plan.prefetch.is_empty());
}

#[test]
fn visible_tiles_come_centre_out_and_prefetch_rings_the_view() {
    // A 512 × 512 unit view at 1×: raster x 446..958, y 700..1212, so columns 0-1 and rows 1-2.
    let plan = plan(&pdf_page(W, H), rect(-256.0, 700.0, 512.0, 512.0), 1.0);
    let visible: HashSet<_> = plan.visible.iter().copied().collect();
    assert_eq!(visible, HashSet::from([(0, 1), (1, 1), (0, 2), (1, 2)]));
    // Squared distances from the view centre (702, 956) to the cell centres (768, 768),
    // (768, 1280), (256, 768) and (256, 1280): 39,700, 109,332, 234,260 and 303,892.
    assert_eq!(
        plan.visible,
        [(1, 1), (1, 2), (0, 1), (0, 2)],
        "nearest the view centre first"
    );
    let prefetch: HashSet<_> = plan.prefetch.iter().copied().collect();
    assert!(prefetch.is_disjoint(&visible));
    assert!(
        prefetch.contains(&(1, 0)) && prefetch.contains(&(1, 3)),
        "one screen above and below"
    );
    // Grown by a view each side: raster x -66..1470 (columns 0-2), y 188..1724 (rows 0-3).
    assert_eq!(prefetch.len(), 12 - 4);
}

#[test]
fn a_view_ending_on_a_tile_edge_does_not_want_the_next_tile() {
    // Raster x 702..1024 and y 0..512 at level 0: column 1 and row 0 only.
    let plan = plan(&pdf_page(W, H), rect(0.0, 0.0, 322.0, 512.0), 1.0);
    assert_eq!(plan.visible, [(1, 0)]);
}

#[test]
fn a_view_off_the_page_wants_nothing_visible() {
    let plan = plan(&pdf_page(W, H), rect(5000.0, 5000.0, 100.0, 100.0), 1.0);
    assert!(plan.visible.is_empty());
    assert!(
        plan.prefetch.is_empty(),
        "a view's width away is still off the page"
    );
}

#[test]
fn an_empty_or_unusable_view_plans_nothing() {
    let page = pdf_page(W, H);
    let views = [
        rect(0.0, 0.0, 0.0, 100.0),
        rect(0.0, 0.0, 100.0, -1.0),
        rect(f32::NAN, 0.0, 100.0, 100.0),
        rect(0.0, f32::INFINITY, 100.0, 100.0),
        rect(0.0, 0.0, f32::INFINITY, 100.0),
    ];
    for view in views {
        let plan = plan(&page, view, 1.0);
        assert!(
            plan.visible.is_empty() && plan.prefetch.is_empty(),
            "{view:?}: {plan:?}"
        );
    }
}

#[test]
fn an_absurd_view_is_cut_to_the_tiles_nearest_its_centre() {
    // The largest page there is, seen whole at the highest level: 65,536 columns of tiles. No
    // screen asks for that, so the plan keeps the 128 columns and rows around the view centre.
    let page = pdf_page_pt(734_603.0, 734_603.0, 0);
    let g = &page.0;
    let plan = plan(
        &page,
        rect(-g.width / 2.0, 0.0, g.width, g.height),
        level_scale(MAX_LEVEL),
    );
    assert_eq!(plan.level, MAX_LEVEL);
    assert_eq!(plan.visible.len(), 128 * 128);
    assert!(
        plan.prefetch.is_empty(),
        "the window is full of visible tiles"
    );
    let grid = tile_grid(&page.0, Some(&page.1), MAX_LEVEL).unwrap();
    assert_eq!(
        grid,
        (65_536, 65_536),
        "the u16 tile indices end exactly at this page"
    );
    let centre = tile_of(to_px(g, MAX_LEVEL, 0.0, g.height / 2.0), grid);
    assert!(plan.visible.contains(&centre), "{centre:?}");
    let first = plan.visible[0];
    assert!(
        first.0.abs_diff(centre.0) <= 1 && first.1.abs_diff(centre.1) <= 1,
        "{first:?} first, the view centre is in {centre:?}"
    );
    assert!(
        plan.visible
            .iter()
            .all(|&(tx, ty)| tx.abs_diff(centre.0) <= 64 && ty.abs_diff(centre.1) <= 64)
    );
    // The far corner still plans its own corner tile.
    let corner = plan_tiles(
        &page.0,
        Some(&page.1),
        rect(g.width / 2.0 - 1.0, g.height - 1.0, 1.0, 1.0),
        level_scale(MAX_LEVEL),
    );
    assert_eq!(corner.visible, [(u16::MAX, u16::MAX)]);
}

#[test]
fn adjacent_pages_prefetch_their_first_or_last_screenful() {
    let page = pdf_page(W, H);
    let adjacent = |from_top| plan_adjacent(&page.0, Some(&page.1), 800.0, 600.0, 1.0, from_top);
    let top = adjacent(true);
    assert!(!top.is_empty());
    assert!(
        top.iter().all(|&(_, ty)| ty <= 1),
        "rows 0-1 cover the top 600 units: {top:?}"
    );
    let bottom = adjacent(false);
    assert!(!bottom.is_empty());
    assert!(bottom.iter().all(|&(_, ty)| ty >= 2), "{bottom:?}");
    // The screenful is horizontally centred: the plan of that view, its visible tiles.
    let g = &page.0;
    let view = rect(-400.0, g.height - 600.0, 800.0, 600.0);
    assert_eq!(bottom, plan(&page, view, 1.0).visible);
}

/// A PDF document of two pages (the first annotated) as the catalogue lists it, and its Info.
fn pdf_document() -> (Content, Vec<(String, Hash)>, PdfInfo) {
    let doc = fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 2, &[0]);
    let names = doc
        .files
        .iter()
        .map(|(n, b)| (n.clone(), Hash::of(b)))
        .collect();
    let content = Content::parse(
        &doc.files
            .iter()
            .find(|(n, _)| n.ends_with(".content"))
            .unwrap()
            .1,
    )
    .unwrap();
    let info = PdfInfo {
        pages: vec![
            PdfPageBox {
                crop_w_pt: 540.0,
                crop_h_pt: 696.0,
                rotate: 0,
            };
            2
        ],
    };
    (content, names, info)
}

#[test]
fn no_tiles_are_planned_for_a_pdf_page_before_its_info() {
    let (content, names, info) = pdf_document();
    let files: Vec<FileRef<'_>> = names
        .iter()
        .map(|(n, h)| FileRef { name: n, hash: *h })
        .collect();
    let full = |g: &PageGeometry| rect(-g.width / 2.0, 0.0, g.width, g.height);
    let nothing = |g: &PageGeometry, info: Option<&PdfInfo>| {
        let plan = plan_tiles(g, info, full(g), 1.0);
        plan.visible.is_empty()
            && plan.prefetch.is_empty()
            && plan_adjacent(g, info, 800.0, 600.0, 1.0, true).is_empty()
            && tile_grid(g, info, 0).is_none()
    };
    // Before Info: provisional, note-sized pages over the PDF.
    let early = describe_pages(DocKey(1), &content, &files, None);
    assert_eq!(early.len(), 2);
    for d in &early {
        assert!(nothing(&d.geometry, None), "provisional page {}", d.number);
        assert!(
            nothing(&d.geometry, Some(&info)),
            "provisional page {} is not Info's page even once Info is here",
            d.number
        );
    }
    // Described again with Info: tiles.
    let late = describe_pages(DocKey(1), &content, &files, Some(&info));
    for d in &late {
        let plan = plan_tiles(&d.geometry, Some(&info), full(&d.geometry), 1.0);
        assert_eq!(plan.visible.len(), 4 * 5, "page {}: {plan:?}", d.number);
        assert!(!nothing(&d.geometry, Some(&info)));
        assert!(nothing(&d.geometry, None), "no Info, no tiles");
    }
    // Info that does not list the page, or lists another size for it.
    let short = PdfInfo {
        pages: info.pages[..1].to_vec(),
    };
    assert!(nothing(&late[1].geometry, Some(&short)));
    let other = PdfInfo {
        pages: vec![
            PdfPageBox {
                crop_w_pt: 541.0,
                ..info.pages[0]
            };
            2
        ],
    };
    assert!(nothing(&late[0].geometry, Some(&other)));
}

#[test]
fn note_pages_and_pending_epub_pages_have_no_pdf_tiles() {
    let (_, _, info) = pdf_document();
    for g in [
        PageGeometry::note(W, H),
        PageGeometry::epub_pending(),
        PageGeometry::note(1620.0, 2160.0),
    ] {
        let plan = plan_tiles(
            &g,
            Some(&info),
            rect(-g.width / 2.0, 0.0, g.width, g.height),
            1.0,
        );
        assert!(plan.visible.is_empty() && plan.prefetch.is_empty(), "{g:?}");
        assert_eq!(tile_grid(&g, Some(&info), 0), None);
    }
}

/// Raster pixel of a page-unit point, as the pool lays the page out: fz page space through the
/// page's `to_pdf`, then the pool's tile scale (`level_scale × UNITS_PER_PT` pixels per point).
fn to_px(g: &PageGeometry, level: i8, x: f32, y: f32) -> (f32, f32) {
    let s = level_scale(level) * UNITS_PER_PT;
    let (px, py) = g.units_to_pt(x, y);
    (px * s, py * s)
}

/// The tile holding raster pixel `p`; a point on the right or bottom page edge belongs to the last
/// tile.
fn tile_of(p: (f32, f32), grid: (u32, u32)) -> (u16, u16) {
    let index = |v: f32, n: u32| ((v / TILE_PX as f32) as u32).min(n - 1) as u16;
    (index(p.0, grid.0), index(p.1, grid.1))
}

/// Squared distance from the centre of tile `t`'s 512-pixel cell to raster point `c`.
fn distance2(t: (u16, u16), c: (f64, f64)) -> f64 {
    let centre = |i: u16| (f64::from(i) + 0.5) * f64::from(TILE_PX);
    let (dx, dy) = (centre(t.0) - c.0, centre(t.1) - c.1);
    dx * dx + dy * dy
}

/// How far past a tile edge a view must reach to want that tile (the planner's `EDGE_SLACK_PX`).
const SLACK_PX: f64 = 1e-3;

/// `[lo, hi)` on one axis, page units in, raster pixels out, as the planner sees it: clipped to
/// the page `[start, end)`, an end at or past a page edge is the raster's own edge (0 or `len`),
/// anything else is mapped with `map` and held to the raster. `None` when it misses the page.
fn px_span(
    lo: f32,
    hi: f32,
    (start, end): (f32, f32),
    len: u32,
    map: impl Fn(f32) -> f32,
) -> Option<(f64, f64)> {
    if lo.max(start) >= hi.min(end) {
        return None;
    }
    let len = f64::from(len);
    let lo_px = if lo <= start {
        0.0
    } else {
        f64::from(map(lo)).clamp(0.0, len)
    };
    let hi_px = if hi >= end {
        len
    } else {
        f64::from(map(hi)).clamp(0.0, len)
    };
    Some((lo_px, hi_px))
}

/// Whether tile `t` of a raster `len` pixels long is one a pixel span `[lo, hi)` wants: it holds
/// the span's first pixel (the last tile also holds a start at the raster's very end), or it
/// overlaps the span and starts more than [`SLACK_PX`] before the span's end.
fn wanted(t: u16, (lo, hi): (f64, f64), len: u32) -> bool {
    let (tile, len) = (f64::from(TILE_PX), f64::from(len));
    let start = f64::from(t) * tile;
    let end = (start + tile).min(len);
    let holds_first = start <= lo && (lo < end || end == len);
    holds_first || (end > lo && start <= hi - SLACK_PX)
}

/// The plan of an `x, y, w, h` view of `page` at zoom `z`, checked against what it must hold:
/// - on the grid, no tile twice, at the zoom's level;
/// - coverage: every corner and the centre of view ∩ page in a visible tile, and the corners of
///   the grown view (the view widened by its own size each way, spec §8.3) inside the page in a
///   visible or prefetch tile;
/// - nothing extra: each visible tile wanted by view ∩ page, each prefetch tile by the grown view;
/// - both lists nearest the view centre first, ties by row then column.
fn check_plan(
    page: &(PageGeometry, PdfInfo),
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    z: f32,
) -> Result<(), TestCaseError> {
    let g = &page.0;
    let plan = plan(page, rect(x, y, w, h), z);
    let level = plan.level;
    prop_assert_eq!(level, level_for(z));
    let grid = tile_grid(g, Some(&page.1), level).unwrap();
    let (rw, rh) = g.raster_px(level).unwrap();
    let all: Vec<_> = plan.visible.iter().chain(&plan.prefetch).copied().collect();
    let set: HashSet<_> = all.iter().copied().collect();
    prop_assert_eq!(set.len(), all.len(), "no tile twice");
    prop_assert!(
        all.iter()
            .all(|&(tx, ty)| u32::from(tx) < grid.0 && u32::from(ty) < grid.1)
    );
    // Coverage of view ∩ page. The far corner is taken 0.05 units inside (at least 0.0034 px
    // at the lowest level, past SLACK_PX), but not before the near corner.
    let half = g.width / 2.0;
    let (x0, x1) = (x.max(-half), (x + w).min(half));
    let (y0, y1) = (y.max(0.0), (y + h).min(g.height));
    if x0 < x1 && y0 < y1 {
        let far = ((x1 - 0.05).max(x0), (y1 - 0.05).max(y0));
        for (px, py) in [(x0, y0), far, ((x0 + x1) / 2.0, (y0 + y1) / 2.0)] {
            let t = tile_of(to_px(g, level, px, py), grid);
            prop_assert!(
                plan.visible.contains(&t),
                "{:?} missing for point ({}, {})",
                t,
                px,
                py
            );
        }
    } else {
        prop_assert!(plan.visible.is_empty());
    }
    // Coverage of the grown view inside the page (points kept 0.05 units inside its edges).
    let (gx0, gx1) = ((x - w).max(-half) + 0.05, (x + 2.0 * w).min(half) - 0.05);
    let (gy0, gy1) = ((y - h).max(0.0) + 0.05, (y + 2.0 * h).min(g.height) - 0.05);
    if gx0 < gx1 && gy0 < gy1 {
        for (px, py) in [(gx0, gy0), (gx1, gy0), (gx0, gy1), (gx1, gy1)] {
            let t = tile_of(to_px(g, level, px, py), grid);
            prop_assert!(
                set.contains(&t),
                "{:?} missing for point ({}, {})",
                t,
                px,
                py
            );
        }
    }
    // Nothing extra: an extra ring of tiles, or a tile only grazed within the slack, fails here.
    let map_x = |v: f32| to_px(g, level, v, 0.0).0;
    let map_y = |v: f32| to_px(g, level, 0.0, v).1;
    let boxes = [
        (&plan.visible, x, x + w, y, y + h, "visible"),
        (
            &plan.prefetch,
            x - w,
            x + 2.0 * w,
            y - h,
            y + 2.0 * h,
            "prefetch",
        ),
    ];
    for (list, lx, hx, ly, hy, name) in boxes {
        let sx = px_span(lx, hx, (-half, half), rw, map_x);
        let sy = px_span(ly, hy, (0.0, g.height), rh, map_y);
        for &(tx, ty) in list {
            let (Some(sx), Some(sy)) = (sx, sy) else {
                return Err(TestCaseError::fail(format!(
                    "{name} tile {tx},{ty} for a view off the page"
                )));
            };
            prop_assert!(
                wanted(tx, sx, rw) && wanted(ty, sy, rh),
                "{} tile {:?} not wanted by {:?} × {:?}",
                name,
                (tx, ty),
                sx,
                sy
            );
        }
    }
    // Both lists are ordered nearest the view centre first, ties by row then column.
    let (c0, c1) = (to_px(g, level, x, y), to_px(g, level, x + w, y + h));
    let centre = (
        (f64::from(c0.0) + f64::from(c1.0)) / 2.0,
        (f64::from(c0.1) + f64::from(c1.1)) / 2.0,
    );
    for list in [&plan.visible, &plan.prefetch] {
        for pair in list.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (da, db) = (distance2(a, centre), distance2(b, centre));
            prop_assert!(
                da < db || (da == db && (a.1, a.0) < (b.1, b.0)),
                "{:?} before {:?}",
                a,
                b
            );
        }
    }
    Ok(())
}

/// Info boxes (unrotated points, `/UserUnit` already applied as Info reports them) of turned and
/// scaled pages for the property test.
const TURNED: [(f32, f32, u16); 5] = [
    (612.0, 792.0, 90),
    (595.276, 841.89, 270),
    (750.75, 1001.75, 90), // 300.3 × 400.7 pt at /UserUnit 2.5
    (174.37, 236.17, 180),
    (402.829, 1055.974, 270), // 302.13 × 792 pt at /UserUnit 1.3333
];

proptest! {
    #[test]
    fn plans_cover_the_view_stay_on_the_grid_and_never_repeat(
        x in -2000.0_f32..2000.0, y in -500.0_f32..2500.0, w in 1.0_f32..3000.0, h in 1.0_f32..3000.0, z in 0.05_f32..12.0,
    ) {
        check_plan(&pdf_page(W, H), x, y, w, h, z)?;
    }

    #[test]
    fn plans_of_turned_and_scaled_pages_hold_the_same_rules(
        i in 0..TURNED.len(), fx in -0.4_f32..1.2, fy in -0.4_f32..1.2, fw in 0.001_f32..1.5, fh in 0.001_f32..1.5, z in 0.05_f32..12.0,
    ) {
        let (cw, ch, rotate) = TURNED[i];
        let page = pdf_page_pt(cw, ch, rotate);
        let (pw, ph) = (page.0.width, page.0.height);
        check_plan(&page, -pw / 2.0 + fx * pw, fy * ph, fw * pw, fh * ph, z)?;
    }

    #[test]
    fn the_level_is_the_lowest_at_least_as_sharp_as_the_screen(
        z in level_scale(MIN_LEVEL)..level_scale(MAX_LEVEL),
    ) {
        let level = level_for(z);
        // The 1e-4 tolerance in log space lets an exact 1.25^L land on L despite rounding.
        prop_assert!(level_scale(level) >= z * 0.9999, "{} at level {}", z, level);
        prop_assert!(level == MIN_LEVEL || level_scale(level - 1) < z, "{} at level {}", z, level);
    }
}

// --- Agreement with the render pool at the page edge.

const WAIT: Duration = Duration::from_secs(20); // debug-build MuPDF on a loaded build host

/// `(MediaBox, CropBox, Rotate, UserUnit)` as PDF source ("" = absent): pages whose raster at
/// some level is a pixel off a raster rebuilt from page units, off the origin, turned, scaled.
const AWKWARD: [[&str; 4]; 5] = [
    ["[43.41 0 345.54 792]", "", "", "1.3333"],
    ["[0 0 612 792]", "[10.5 20.25 500.75 700.125]", "270", ""],
    ["[0 0 300.3 400.7]", "", "90", "2.5"],
    ["[0 0 595.276 841.89]", "", "90", ""],
    ["[3.3 7.7 503.3 707.7]", "", "90", "1.1"],
];

/// A PDF with one blank page per `[MediaBox, CropBox, Rotate, UserUnit]`.
fn pdf_of(pages: &[[&str; 4]]) -> Vec<u8> {
    let mut doc = mupdf::pdf::PdfDocument::new();
    for [media, crop, rotate, unit] in pages {
        let page = doc.new_page((612.0, 792.0)).unwrap();
        let mut dict = page.object();
        dict.dict_delete("MediaBox").unwrap();
        dict.dict_delete("Rotate").unwrap();
        for (key, src) in [
            ("MediaBox", media),
            ("CropBox", crop),
            ("Rotate", rotate),
            ("UserUnit", unit),
        ] {
            if !src.is_empty() {
                dict.dict_put(key, doc.new_object_from_str(src).unwrap())
                    .unwrap();
            }
        }
    }
    let mut out = Vec::new();
    doc.write_to(&mut out).unwrap();
    out
}

/// The next event; panics after `WAIT` or on a page error.
fn next_event(rx: &Receiver<RenderEvent>) -> RenderEvent {
    match rx.recv_timeout(WAIT).expect("an event before the deadline") {
        RenderEvent::PageError { reason, page, .. } => panic!("page {page}: {reason}"),
        ev => ev,
    }
}

#[test]
fn planned_edge_tiles_are_the_pools_edge_tiles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("awkward.pdf");
    std::fs::write(&path, pdf_of(&AWKWARD)).unwrap();
    let (tx, rx) = bounded(64);
    let pool = RenderPool::new(1, 64 << 20, tx);
    let doc = DocKey(9);
    pool.open(doc, path, None);
    pool.request_info(doc);
    let info = match next_event(&rx) {
        RenderEvent::Info { info, .. } => info.unwrap(),
        _ => panic!("Info first"),
    };
    assert_eq!(info.pages.len(), AWKWARD.len());
    let edge = |len: u32, n: u32| len - (n - 1) * TILE_PX;
    for (i, b) in info.pages.iter().enumerate() {
        let g = PageGeometry::pdf_backed(i as u32, b);
        for level in [MIN_LEVEL, -5, -1, 0, 1, 3] {
            let zoom = level_scale(level);
            let plan = plan_tiles(
                &g,
                Some(&info),
                rect(-g.width / 2.0, 0.0, g.width, g.height),
                zoom,
            );
            assert_eq!(plan.level, level);
            let (cols, rows) = tile_grid(&g, Some(&info), level).unwrap();
            assert_eq!(
                plan.visible.len() as u32,
                cols * rows,
                "page {i} level {level}: a whole-page view wants the whole grid"
            );
            let (w, h) = g.raster_px(level).unwrap();
            let (lx, ly) = ((cols - 1) as u16, (rows - 1) as u16);
            // One past the grid first, then the planned corner tile: the pool answers requests in
            // order, so the corner's answer means it skipped the others without a word.
            pool.request_tiles(TileRequest {
                doc,
                page: i as u32,
                level,
                tiles: vec![(lx + 1, 0), (0, ly + 1), (lx, ly)],
                priority: Priority::Visible,
                epoch: 0,
            });
            match next_event(&rx) {
                RenderEvent::Tile { key, buf, .. } => {
                    assert_eq!(
                        (key.tx, key.ty),
                        (lx, ly),
                        "page {i} level {level}: no tile outside the planned grid"
                    );
                    assert_eq!(
                        (buf.width(), buf.height()),
                        (edge(w, cols), edge(h, rows)),
                        "page {i} level {level}: the planner's edge tile is the pool's ({:?})",
                        AWKWARD[i]
                    );
                }
                _ => panic!("page {i} level {level}: expected the corner tile"),
            }
        }
    }
}

// --- The CPU tile cache.

fn buf(bytes: usize) -> pl_render::pool::PooledBuffer {
    // A tile-sized buffer through the public path: render nothing, just size it.
    pl_render::pool::tiles::test_buffer(bytes)
}

fn key(doc: u64, tx: u16) -> TileKey {
    TileKey {
        doc: DocKey(doc),
        page: 0,
        level: 0,
        tx,
        ty: 0,
    }
}

#[test]
fn the_cache_stays_within_its_budget_and_halves_when_hidden() {
    let cache = TileCache::new(4 << 20);
    for tx in 0..8 {
        cache.insert(key(1, tx), buf(1 << 20));
    }
    // Positive control: a cache that stores nothing would pass the budget checks below.
    assert!(cache.weight() > 0, "a 1 MiB tile fits a 4 MiB cache");
    assert!(cache.get(&key(1, 7)).is_some(), "the newest tile is cached");
    assert!(cache.weight() <= 4 << 20, "weight {}", cache.weight());
    cache.set_mode(MemoryMode::Hidden);
    assert_eq!(cache.budget(), 2 << 20);
    assert!(cache.weight() <= 2 << 20);
    assert!(
        cache.weight() > 0,
        "a 1 MiB tile still fits half the budget"
    );
    cache.set_mode(MemoryMode::Normal);
    assert_eq!(cache.budget(), 4 << 20);
    cache.set_mode(MemoryMode::Pressure);
    assert_eq!(cache.budget(), 2 << 20, "pressure halves the budget too");
    cache.set_mode(MemoryMode::Normal);
    assert_eq!(cache.budget(), 4 << 20);
    assert_eq!(TileCache::new(CPU_TILE_BUDGET).budget(), 64 << 20);
}

#[test]
fn take_removes_after_upload_and_evict_doc_spares_other_documents() {
    let cache = TileCache::new(16 << 20);
    cache.insert(key(1, 0), buf(1024));
    cache.insert(key(1, 1), buf(1024));
    cache.insert(key(2, 0), buf(1024));
    assert!(cache.get(&key(1, 0)).is_some());
    assert!(cache.take(&key(1, 0)).is_some());
    assert!(cache.get(&key(1, 0)).is_none());
    assert!(cache.take(&key(1, 0)).is_none(), "taken once");
    cache.evict_doc(DocKey(1));
    assert!(cache.get(&key(1, 1)).is_none());
    assert!(cache.get(&key(2, 0)).is_some());
}

#[test]
fn a_full_64_mib_cache_admits_full_tiles_in_every_mode() {
    let full_tile = (TILE_PX * TILE_PX * 4) as usize;
    let cache = TileCache::new(CPU_TILE_BUDGET);
    for mode in [MemoryMode::Normal, MemoryMode::Hidden, MemoryMode::Pressure] {
        cache.set_mode(mode);
        for tx in 0..100 {
            cache.insert(key(1, tx), buf(full_tile));
        }
        assert!(
            cache.get(&key(1, 99)).is_some(),
            "{mode:?}: the newest full tile is cached"
        );
        assert!(
            cache.weight() <= cache.budget(),
            "{mode:?}: {}",
            cache.weight()
        );
        assert!(
            cache.weight() > cache.budget() / 2,
            "{mode:?}: the budget is used"
        );
    }
}

#[test]
fn tiles_without_pixels_still_count_and_leave() {
    let cache = TileCache::new(4096);
    for tx in 0..1000 {
        cache.insert(key(1, tx), buf(0));
    }
    assert!(cache.weight() > 0, "an empty buffer weighs its bookkeeping");
    assert!(cache.weight() <= 4096);
    assert!(
        (0..1000)
            .filter(|&tx| cache.get(&key(1, tx)).is_some())
            .count()
            < 1000,
        "empty tiles are evicted like any other"
    );
}

#[test]
fn a_tile_heavier_than_the_budget_is_not_kept() {
    let cache = TileCache::new(1 << 20);
    cache.insert(key(1, 0), buf(2 << 20));
    assert!(cache.get(&key(1, 0)).is_none());
    assert_eq!(cache.weight(), 0);
}

#[test]
fn a_tile_up_to_97_percent_of_the_budget_is_kept_and_a_heavier_one_is_not() {
    let cache = TileCache::new(100_000);
    for mode in [MemoryMode::Normal, MemoryMode::Hidden] {
        cache.set_mode(mode);
        let budget = cache.budget();
        // About 96 % (pixels plus the cache's few bytes of bookkeeping per tile): kept.
        cache.insert(key(1, 0), buf((budget as usize) * 959 / 1000));
        assert!(cache.get(&key(1, 0)).is_some(), "{mode:?}: 96 % is kept");
        let w = cache.weight();
        assert!(
            (budget * 955 / 1000..=budget * 965 / 1000).contains(&w),
            "{mode:?}: {w} of {budget}"
        );
        // About 98 %: not stored, and the kept tile stays.
        cache.insert(key(1, 1), buf((budget as usize) * 98 / 100));
        assert!(cache.get(&key(1, 1)).is_none(), "{mode:?}: 98 % is refused");
        assert!(cache.get(&key(1, 0)).is_some());
        assert_eq!(cache.weight(), w);
        cache.take(&key(1, 0));
    }
}

#[test]
fn inserting_a_key_again_replaces_its_tile() {
    let cache = TileCache::new(16 << 20);
    cache.insert(key(1, 0), buf(4096));
    let once = cache.weight();
    cache.insert(key(1, 0), buf(4096));
    assert_eq!(cache.weight(), once);
    cache.insert(key(1, 0), buf(8192));
    assert_eq!(cache.get(&key(1, 0)).unwrap().as_slice().len(), 8192);
}

#[test]
fn the_cache_is_shared_across_threads() {
    fn shareable<T: Send + Sync>() {}
    shareable::<TileCache>();
    let cache = std::sync::Arc::new(TileCache::new(16 << 20));
    let writers: Vec<_> = (0..4_u64)
        .map(|doc| {
            let cache = std::sync::Arc::clone(&cache);
            std::thread::spawn(move || {
                for tx in 0..16 {
                    cache.insert(key(doc, tx), buf(4096));
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    for doc in 0..4 {
        for tx in 0..16 {
            assert!(cache.take(&key(doc, tx)).is_some(), "doc {doc} tile {tx}");
        }
    }
    assert_eq!(cache.weight(), 0);
}
