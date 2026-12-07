// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pen calibration (spec §8.5 calibration plan, §15.2, §15.6; R4 §7 spike #6): the box guide and
//! its checklist, the crops a fit compares, the scrubber that makes a tablet page safe to commit,
//! and the fit of one pen's parameters against the tablet's own rendering of the same page.
//! Task C11b.
//!
//! A calibration pair is a `.rm` page and the tablet's PNG of it at 226 dpi, one pixel per page
//! unit of a 1404 × 1872 note page. The fit renders the page with Paperline's model
//! ([`render_page_cpu`]) and scores each crop over its ink (`golden/ssim.rs`, `ink_score`). The
//! guide lives in `calib/guide.rs`, the scrubber in `calib/scrub.rs`; both are published here.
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

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use pl_format::ids::{FormatError, PageId};
use pl_format::rm::blocks::Line;
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::ItemView;

mod guide;
mod scrub;

pub use guide::{GuideBox, Pass, guide_layout, guide_pages};
pub use scrub::scrub_rm;

use super::fit::{grid_search, nelder_mead};
use crate::error::RenderError;
use crate::export::{ExportPage, RgbaImage, render_page_cpu};
use crate::geom::{Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, Rect};
use crate::pens::PenRegistry;
use crate::pens::config::PenConfig;
use crate::vector::FontSet;

/// The spec's single held-out threshold (spec §8.5, approved in §20 #35), on the plan's whole-crop
/// mean SSIM. Not the pass rule any more (Task C11b pre-review fix, a deviation from spec §8.5
/// recorded in spike #6): on those crops a blank page scored 0.96-0.97, so the fit now scores
/// SSIM over ink against a threshold derived per pen ([`FitReport::threshold`]).
pub const CALIB_PASS: f64 = 0.95;

/// The `(table, key)` parameters of `pen-models.toml` the synthetic derivation found not
/// identifiable (`derive_the_pass_thresholds` in `tests/calib.rs`, release build, 2026-12-06,
/// seed-40 pages that vary presets, pressure, speed and tilt): a 25 % error in them (the harder to
/// see of 0.75× and 1.25×) scores within 0.04 of what the true model scores when another
/// rasteriser draws it a quarter pixel off, so a device image cannot tell their error from
/// rasteriser jitter. Every parameter scoring ≥ 0.999 both ways (the pencil's `cap`) is among
/// them. [`fit_pen`] leaves them as they are. The scores are in `Section::threshold`'s table.
pub const FROZEN_PARAMETERS: [(&str, &str); 23] = [
    ("ballpoint", "w0"),
    ("ballpoint", "w_pressure"),
    ("ballpoint", "w_speed"),
    ("ballpoint", "i0"),
    ("ballpoint", "i_pressure"),
    ("ballpoint", "i_speed"),
    ("ballpoint", "grey_cap"),
    ("marker", "tilt"),
    ("marker", "smooth"),
    ("pencil", "pressure"),
    ("pencil", "tilt"),
    ("pencil", "speed"),
    ("pencil", "cap"),
    ("pencil", "o_speed"),
    ("pencil", "o_offset"),
    ("mechanical_pencil", "grain"),
    ("paintbrush", "tilt"),
    ("paintbrush", "speed"),
    ("paintbrush", "l_speed"),
    ("paintbrush", "l_gain"),
    ("paintbrush", "grain"),
    ("calligraphy", "tilt"),
    ("calligraphy", "smooth"),
];

/// Padding of every crop, page units.
const CROP_PAD: f32 = 8.0;
/// A region of a calibration page to compare: the strokes of one tool (and width preset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    /// The tool: the guide box's, or the strokes' when grouped without a guide.
    pub tool: u32,
    /// The region in page units, padded and clamped to the note page.
    pub rect: Rect,
}

/// A stroke's tool, `thickness_scale` and box (its points, padded by half its widest point).
struct StrokeBox {
    tool: u32,
    thickness: f64,
    rect: Rect,
}

/// `line`'s finite points' box padded by half the widest point the built-in model draws it with
/// (no padding for a tool that is not a pen); `None` without a finite point.
fn stroke_box(line: &Line, pens: &PenRegistry) -> Option<StrokeBox> {
    let mut b: Option<(f32, f32, f32, f32)> = None;
    for p in line
        .points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
    {
        b = Some(b.map_or((p.x, p.y, p.x, p.y), |(x0, y0, x1, y1)| {
            (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y))
        }));
    }
    let (x0, y0, x1, y1) = b?;
    let pad = pens.geometry(line).map_or(0.0, |g| {
        g.segs.iter().fold(0.0_f32, |r, s| r.max(s.r0).max(s.r1))
    });
    Some(StrokeBox {
        tool: line.tool,
        thickness: line.thickness_scale,
        rect: Rect {
            x: x0 - pad,
            y: y0 - pad,
            w: x1 - x0 + 2.0 * pad,
            h: y1 - y0 + 2.0 * pad,
        },
    })
}

/// Pushes the box of every live line under `items` (groups included) onto `out`.
fn collect_lines(items: &[ItemView<'_>], pens: &PenRegistry, out: &mut Vec<StrokeBox>) {
    for item in items {
        match item {
            ItemView::Line(l) => out.extend(stroke_box(l.line, pens)),
            ItemView::Group(g) => collect_lines(&g.items, pens, out),
            ItemView::Glyph(_) | ItemView::Image(_) => {}
        }
    }
}

/// The smallest rectangle holding `a` and `b`.
fn union(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

/// `r` padded by [`CROP_PAD`] and clamped to the note page `[−702, 702] × [0, 1872]`; `None`
/// when nothing of it is on the page.
fn pad_and_clamp(r: Rect) -> Option<Rect> {
    let x0 = (r.x - CROP_PAD).max(-NOTE_W / 2.0);
    let y0 = (r.y - CROP_PAD).max(0.0);
    let x1 = (r.x + r.w + CROP_PAD).min(NOTE_W / 2.0);
    let y1 = (r.y + r.h + CROP_PAD).min(NOTE_H);
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

/// A width group: `thickness_scale` to the nearest 0.25 (as quarters); non-finite values share
/// one group of their own.
fn thickness_group(scale: f64) -> i64 {
    let quarters = (scale * 4.0).round();
    if quarters.is_finite() {
        quarters.clamp(-1.0e15, 1.0e15) as i64
    } else {
        i64::MIN
    }
}

/// The crops of one calibration page (spec §8.5): every live line of every layer (groups
/// included; anchor offsets ignored, since a calibration page has no typed text) as the box of
/// its points padded by half its widest point (as the built-in pen model draws it). With a
/// `guide` (the boxes of this page, for example [`guide_layout`] filtered to one page): one crop
/// per box holding the strokes whose box centre lies in it, with the box's tool; strokes in no
/// box are left out. Without one (a freely drawn notebook page, open decision 3 (b)): one crop
/// per `(tool, thickness_scale rounded to 0.25)` group, the union of its strokes. Each crop is
/// padded by 8 units and clamped to the 1404 × 1872 note page; one left with no area on the page
/// is dropped. Crops come in reading order (by top, then left).
///
/// # Errors
///
/// [`RenderError::Format`] for bytes that do not parse as a `.rm` page.
pub fn crops(rm: &[u8], guide: Option<&[GuideBox]>) -> Result<Vec<Crop>, RenderError> {
    Ok(group_crops(
        &page_strokes(rm, &PenRegistry::builtin())?,
        guide,
    ))
}

/// Every live line of every layer and group of `rm` as a [`StrokeBox`], widths as `pens` draws
/// them.
fn page_strokes(rm: &[u8], pens: &PenRegistry) -> Result<Vec<StrokeBox>, RenderError> {
    let file = RmFile::parse(rm)?;
    let scene = file.scene()?;
    let mut strokes = Vec::new();
    for layer in scene.layers() {
        collect_lines(&layer.items, pens, &mut strokes);
    }
    Ok(strokes)
}

/// The crops of [`crops`] from a page's strokes.
fn group_crops(strokes: &[StrokeBox], guide: Option<&[GuideBox]>) -> Vec<Crop> {
    let mut out: Vec<Crop> = match guide {
        Some(boxes) => {
            let mut held: Vec<Option<Rect>> = vec![None; boxes.len()];
            for s in strokes {
                let (cx, cy) = (s.rect.x + s.rect.w / 2.0, s.rect.y + s.rect.h / 2.0);
                let inside = boxes.iter().position(|b| {
                    cx >= b.rect.x
                        && cx <= b.rect.x + b.rect.w
                        && cy >= b.rect.y
                        && cy <= b.rect.y + b.rect.h
                });
                if let Some(slot) = inside.and_then(|i| held.get_mut(i)) {
                    *slot = Some(slot.map_or(s.rect, |r| union(r, s.rect)));
                }
            }
            boxes
                .iter()
                .zip(held)
                .filter_map(|(b, r)| {
                    r.and_then(pad_and_clamp)
                        .map(|rect| Crop { tool: b.tool, rect })
                })
                .collect()
        }
        None => {
            let mut groups: BTreeMap<(u32, i64), Rect> = BTreeMap::new();
            for s in strokes {
                groups
                    .entry((s.tool, thickness_group(s.thickness)))
                    .and_modify(|r| *r = union(*r, s.rect))
                    .or_insert(s.rect);
            }
            groups
                .into_iter()
                .filter_map(|((tool, _), r)| pad_and_clamp(r).map(|rect| Crop { tool, rect }))
                .collect()
        }
    };
    out.sort_by(|a, b| {
        a.rect
            .y
            .total_cmp(&b.rect.y)
            .then(a.rect.x.total_cmp(&b.rect.x))
            .then(a.tool.cmp(&b.tool))
    });
    out
}

/// The part of `img` (a page `page_w` units wide rendered at one pixel per unit) under `r`
/// (page units): pixel column `x + page_w / 2`, row `y`, widened to whole pixels and clamped to
/// the raster. A crop with nothing left, or a malformed `img` (whose `data` does not hold
/// `width × height × 4` bytes), is an empty 0 × 0 image. The crop is `approximated` exactly when
/// `img` is.
pub fn crop_image(img: &RgbaImage, r: Rect, page_w: f32) -> RgbaImage {
    let empty = RgbaImage {
        width: 0,
        height: 0,
        data: Vec::new(),
        approximated: img.approximated,
    };
    let expected = u64::from(img.width) * u64::from(img.height) * 4;
    if expected != img.data.len() as u64 {
        return empty;
    }
    let edge = |v: f32, max: u32| -> u32 {
        if v.is_nan() || v <= 0.0 {
            0
        } else {
            (v.min(max as f32) as u32).min(max)
        }
    };
    let left = r.x + page_w / 2.0;
    let x0 = edge(left.floor(), img.width);
    let x1 = edge((left + r.w).ceil(), img.width);
    let y0 = edge(r.y.floor(), img.height);
    let y1 = edge((r.y + r.h).ceil(), img.height);
    if x1 <= x0 || y1 <= y0 {
        return empty;
    }
    let row_bytes = img.width as usize * 4;
    let (from, to) = (x0 as usize * 4, x1 as usize * 4);
    let mut data = Vec::with_capacity((to - from) * (y1 - y0) as usize);
    for y in y0..y1 {
        let start = y as usize * row_bytes;
        if let Some(row) = img.data.get(start + from..start + to) {
            data.extend_from_slice(row);
        }
    }
    RgbaImage {
        width: x1 - x0,
        height: y1 - y0,
        data,
        approximated: img.approximated,
    }
}

/// One calibration pair: a `.rm` page and the tablet's own rendering of it at 226 dpi (one pixel
/// per page unit: 1404 × 1872 for a note page).
#[derive(Clone)]
pub struct CalibPage {
    /// The page.
    pub rm: Vec<u8>,
    /// The tablet's rendering of it.
    pub device: RgbaImage,
}

/// What [`fit_pen`] (or [`score_pen`]) found for one pen. Scores are the mean SSIM over ink of
/// the crops (see [`fit_pen`]).
#[derive(Debug, Clone, PartialEq)]
pub struct FitReport {
    /// The tool the fit was asked for.
    pub tool: u32,
    /// Mean score of the training crops with the starting parameters.
    pub before: f64,
    /// Mean score of the training crops at the best grid point (`before` for a pen without grid
    /// parameters).
    pub grid: f64,
    /// Mean score of the training crops with the fitted parameters.
    pub after: f64,
    /// Mean score of the held-out crops with the fitted parameters.
    pub held_out: f64,
    /// The pen's pass threshold.
    pub threshold: f64,
    /// Objective evaluations the search made (grid search and Nelder–Mead), each one render of
    /// the training pages unless the same parameters were already measured.
    pub evaluations: u32,
    /// `held_out` ≥ `threshold`.
    pub passed: bool,
}

/// The pen sections of `pen-models.toml` and their numeric parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Ballpoint,
    Fineliner,
    Marker,
    Pencil,
    Mechanical,
    Paintbrush,
    Calligraphy,
    Highlighter,
    Shader,
    Eraser,
    EraseArea,
}

impl Section {
    const ALL: [Section; 11] = [
        Section::Ballpoint,
        Section::Fineliner,
        Section::Marker,
        Section::Pencil,
        Section::Mechanical,
        Section::Paintbrush,
        Section::Calligraphy,
        Section::Highlighter,
        Section::Shader,
        Section::Eraser,
        Section::EraseArea,
    ];

    /// The section that draws `tool`.
    fn of(cfg: &PenConfig, tool: u32) -> Option<Section> {
        Section::ALL
            .into_iter()
            .find(|s| s.tools(cfg).contains(&tool))
    }

    fn tools(self, cfg: &PenConfig) -> &[u32] {
        match self {
            Section::Ballpoint => &cfg.ballpoint.tools,
            Section::Fineliner => &cfg.fineliner.tools,
            Section::Marker => &cfg.marker.tools,
            Section::Pencil => &cfg.pencil.tools,
            Section::Mechanical => &cfg.mechanical_pencil.tools,
            Section::Paintbrush => &cfg.paintbrush.tools,
            Section::Calligraphy => &cfg.calligraphy.tools,
            Section::Highlighter => &cfg.highlighter.tools,
            Section::Shader => &cfg.shader.tools,
            Section::Eraser => &cfg.eraser.tools,
            Section::EraseArea => &cfg.erase_area.tools,
        }
    }

    /// The section's table name and its numeric keys, in the struct's (and file's) order: what
    /// [`Section::fields`], [`Section::grid`] and [`Section::frozen`] index or name.
    fn names(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Section::Ballpoint => (
                "ballpoint",
                &[
                    "w0",
                    "w_pressure",
                    "w_width",
                    "w_speed",
                    "i0",
                    "i_pressure",
                    "i_speed",
                    "grey_cap",
                ],
            ),
            Section::Fineliner => ("fineliner", &["k"]),
            Section::Marker => ("marker", &["a", "tilt", "smooth"]),
            Section::Pencil => (
                "pencil",
                &[
                    "a",
                    "base_k",
                    "pressure",
                    "tilt",
                    "tilt_exp",
                    "speed",
                    "cap",
                    "o_pressure",
                    "o_speed",
                    "o_offset",
                    "grain",
                ],
            ),
            Section::Mechanical => ("mechanical_pencil", &["opacity", "grain"]),
            Section::Paintbrush => (
                "paintbrush",
                &[
                    "a", "pressure", "tilt", "speed", "l_exp", "l_speed", "l_gain", "grain",
                ],
            ),
            Section::Calligraphy => ("calligraphy", &["a", "tilt", "smooth"]),
            Section::Highlighter => ("highlighter", &["width", "opacity"]),
            Section::Shader => ("shader", &["width", "opacity"]),
            Section::Eraser => ("eraser", &["k"]),
            Section::EraseArea => ("erase_area", &[]),
        }
    }

    /// The section's numeric fields, in the struct's (and file's) order.
    fn fields(self, cfg: &mut PenConfig) -> Vec<&mut f32> {
        match self {
            Section::Ballpoint => {
                let b = &mut cfg.ballpoint;
                vec![
                    &mut b.w0,
                    &mut b.w_pressure,
                    &mut b.w_width,
                    &mut b.w_speed,
                    &mut b.i0,
                    &mut b.i_pressure,
                    &mut b.i_speed,
                    &mut b.grey_cap,
                ]
            }
            Section::Fineliner => vec![&mut cfg.fineliner.k],
            Section::Marker => {
                let m = &mut cfg.marker;
                vec![&mut m.a, &mut m.tilt, &mut m.smooth]
            }
            Section::Pencil => {
                let q = &mut cfg.pencil;
                vec![
                    &mut q.a,
                    &mut q.base_k,
                    &mut q.pressure,
                    &mut q.tilt,
                    &mut q.tilt_exp,
                    &mut q.speed,
                    &mut q.cap,
                    &mut q.o_pressure,
                    &mut q.o_speed,
                    &mut q.o_offset,
                    &mut q.grain,
                ]
            }
            Section::Mechanical => {
                let m = &mut cfg.mechanical_pencil;
                vec![&mut m.opacity, &mut m.grain]
            }
            Section::Paintbrush => {
                let p = &mut cfg.paintbrush;
                vec![
                    &mut p.a,
                    &mut p.pressure,
                    &mut p.tilt,
                    &mut p.speed,
                    &mut p.l_exp,
                    &mut p.l_speed,
                    &mut p.l_gain,
                    &mut p.grain,
                ]
            }
            Section::Calligraphy => {
                let c = &mut cfg.calligraphy;
                vec![&mut c.a, &mut c.tilt, &mut c.smooth]
            }
            Section::Highlighter => {
                let h = &mut cfg.highlighter;
                vec![&mut h.width, &mut h.opacity]
            }
            Section::Shader => {
                let s = &mut cfg.shader;
                vec![&mut s.width, &mut s.opacity]
            }
            Section::Eraser => vec![&mut cfg.eraser.k],
            Section::EraseArea => Vec::new(),
        }
    }

    /// The parameters the grid search varies (indices into [`Section::fields`]): ballpoint
    /// `w_width`, `w0`; fineliner `k`; marker `a`, `tilt`; pencil `a`, `o_offset`; mechanical
    /// pencil `opacity`, `grain`; paintbrush `a`, `l_gain`; calligraphy `a`, `tilt`; highlighter
    /// and shader `width`, `opacity`; eraser `k`; erase area none.
    fn grid(self) -> &'static [usize] {
        match self {
            Section::Ballpoint => &[2, 0],
            Section::Fineliner | Section::Eraser => &[0],
            Section::Pencil => &[0, 9],
            Section::Paintbrush => &[0, 6],
            Section::Marker
            | Section::Mechanical
            | Section::Calligraphy
            | Section::Highlighter
            | Section::Shader => &[0, 1],
            Section::EraseArea => &[],
        }
    }

    /// The held-out score ([`crop_score`]: SSIM over ink × ink overlap × tone, on `min(R, G, B)`)
    /// the pen must reach (Task C11b review fix 1; replaces the plan's single [`CALIB_PASS`]).
    ///
    /// Derived from synthetic runs (`tests/calib.rs`, `derive_the_pass_thresholds`, release build,
    /// 2026-12-06) on the pinned rmc values and seed-40 pages that vary presets, pressure, speed
    /// and tilt:
    /// - J, the jitter reference: the true model against its own page drawn 0.25 px off, what a
    ///   perfect model can expect from another rasteriser;
    /// - every parameter at 0.75× and 1.25× (± 0.05 for a 0, clamped to 1 where over 1 is
    ///   invalid); one whose higher score is below J − 0.04 is identifiable, the others are
    ///   [`FROZEN_PARAMETERS`];
    /// - threshold = half-way between the highest identifiable score and J, rounded down to 0.01
    ///   (the erase area, without parameters: a device that does not erase, 0.2870). The midpoint
    ///   keeps a perfect model under rasteriser jitter passing and every identifiable 25 % error
    ///   failing, each by half the gap; the controller's (1 + worst) / 2 with a 0.999 cut-off gave
    ///   0.97-0.99 for five pens, which the true model fails a quarter pixel off (0.93-0.95).
    ///
    /// | Pen | J (0.25 px) | Identifiable: highest score of ±25 % | Frozen | Threshold |
    /// |---|---|---|---|---|
    /// | ballpoint | 0.9511 | `w_width` 0.5993 | `w0`, `w_pressure`, `w_speed`, `i0`, `i_pressure`, `i_speed`, `grey_cap` | 0.77 |
    /// | fineliner | 0.9486 | `k` 0.6327 | | 0.79 |
    /// | marker | 0.9376 | `a` 0.5621 | `tilt`, `smooth` | 0.74 |
    /// | pencil | 0.9392 | `a` 0.6376, `base_k` 0.5945, `tilt_exp` 0.8155, `o_pressure` 0.7705, `grain` 0.8923 | `pressure`, `tilt`, `speed`, `cap`, `o_speed`, `o_offset` | 0.91 |
    /// | mechanical pencil | 0.9344 | `opacity` 0.7686 | `grain` | 0.85 |
    /// | paintbrush | 0.9252 | `a` 0.3544, `pressure` 0.5162, `l_exp` 0.8560 | `tilt`, `speed`, `l_speed`, `l_gain`, `grain` | 0.89 |
    /// | calligraphy | 0.9444 | `a` 0.4345 | `tilt`, `smooth` | 0.68 |
    /// | highlighter | 0.9692 | `width` 0.3808, `opacity` 0.7838 | | 0.87 |
    /// | shader | 0.9812 | `width` 0.5700, `opacity` 0.8192 | | 0.90 |
    /// | eraser | 0.8127 | `k` 0.3288 | | 0.57 |
    /// | erase area | 0.9378 | (none; a device that does not erase 0.2870) | | 0.61 |
    ///
    /// A blank device scores 0.0000 for every pen.
    fn threshold(self) -> f64 {
        match self {
            Section::Ballpoint => 0.77,
            Section::Fineliner => 0.79,
            Section::Marker => 0.74,
            Section::Pencil => 0.91,
            Section::Mechanical => 0.85,
            Section::Paintbrush => 0.89,
            Section::Calligraphy => 0.68,
            Section::Highlighter => 0.87,
            Section::Shader => 0.90,
            Section::Eraser => 0.57,
            Section::EraseArea => 0.61,
        }
    }

    /// An eraser (the eraser and the erase area): its crops keep the strokes it erases, since it
    /// shows only on them, and it is fitted after the drawing pens.
    fn is_eraser(self) -> bool {
        matches!(self, Section::Eraser | Section::EraseArea)
    }

    /// The section's keys in [`FROZEN_PARAMETERS`]: the fit leaves them as they are.
    fn frozen(self) -> Vec<&'static str> {
        let (table, _) = self.names();
        FROZEN_PARAMETERS
            .iter()
            .filter(|(t, _)| *t == table)
            .map(|(_, key)| *key)
            .collect()
    }

    /// The indices into [`Section::fields`] the fit varies: every parameter but the frozen ones.
    fn free(self) -> Vec<usize> {
        let (_, names) = self.names();
        let frozen = self.frozen();
        (0..names.len())
            .filter(|&i| names.get(i).is_none_or(|n| !frozen.contains(n)))
            .collect()
    }

    fn params(self, cfg: &PenConfig) -> Vec<f64> {
        let mut copy = cfg.clone();
        self.fields(&mut copy)
            .into_iter()
            .map(|v| f64::from(*v))
            .collect()
    }

    fn set(self, cfg: &mut PenConfig, theta: &[f64]) {
        for (field, value) in self.fields(cfg).into_iter().zip(theta) {
            *field = *value as f32;
        }
    }
}

/// What the search scores a parameter vector it cannot use (one that makes an invalid pen file,
/// a failed render or an inexact one): worse than any real score, since `1 − score` is at most 1.
const UNUSABLE: f64 = 3.0;
/// Grid points per varied parameter (0.5× to 1.5× of the start in steps of 0.125).
const GRID_STEPS: u32 = 9;
/// Nelder–Mead stops once every vertex lies within this fraction of its initial step (10 % of
/// each parameter's value) of the best vertex: the parameters are then known to 0.1 % of their
/// own scale (Task C11b pre-review fix; the plan's objective-spread rule stopped at once, because
/// near a match every vertex scores within 1e-4).
const SIMPLEX_TOL: f64 = 1e-2;
/// Nelder–Mead's initial step for a parameter that is 0 (otherwise 10 % of its value).
const ZERO_STEP: f64 = 0.05;

/// One crop to compare: its page (an index into the fit's pages), region and device pixels.
struct Target {
    page: usize,
    rect: Rect,
    device: RgbaImage,
}

/// True when the two rectangles share area.
fn intersects(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// The calibration of one pen: the starting file, the section varied and the crops.
struct Problem {
    tool: u32,
    cfg: PenConfig,
    section: Section,
    pages: Vec<ExportPage>,
    fonts: FontSet,
    train: Vec<Target>,
    held: Vec<Target>,
}

impl Problem {
    /// Parses the file, finds the pen drawing `tool` and cuts its training and held-out crops
    /// (see [`fit_pen`]).
    fn new(pens_toml: &str, tool: u32, pages: &[CalibPage]) -> Result<Problem, RenderError> {
        let cfg = PenConfig::parse(pens_toml).map_err(RenderError::BadPenFile)?;
        let section = Section::of(&cfg, tool)
            .ok_or_else(|| RenderError::BadPenFile(format!("tool {tool} has no pen")))?;
        let pens = PenRegistry::from_toml(pens_toml)?;
        let unsupported = |why: &'static str| RenderError::Format(FormatError::Unsupported(why));
        let mut found: Vec<(usize, Crop)> = Vec::new();
        for (i, page) in pages.iter().enumerate() {
            let strokes = page_strokes(&page.rm, &pens)?;
            for c in group_crops(&strokes, None) {
                if Section::of(&cfg, c.tool) != Some(section) {
                    continue;
                }
                // Another pen's ink in the crop would be scored with that pen's unfitted values:
                // such a crop is left out. An eraser keeps the drawing pens' strokes it erases
                // (it shows only on them; the drawing pens are fitted first), never the other
                // eraser's.
                let foreign = strokes.iter().any(|s| {
                    let other = Section::of(&cfg, s.tool);
                    other != Some(section)
                        && !(section.is_eraser() && other.is_some_and(|o| !o.is_eraser()))
                        && intersects(s.rect, c.rect)
                });
                if !foreign {
                    found.push((i, c));
                }
            }
        }
        // A pen with parameters needs a crop to train on and one to hold out; one without
        // (the erase area, or a pen whose every parameter is frozen) is only measured.
        let needed = if section.free().is_empty() { 1 } else { 2 };
        if found.len() < needed {
            return Err(unsupported(
                "calibration needs at least two crops of a pen with parameters (one is held out) \
                 and one of a pen without",
            ));
        }
        found.sort_by(|(pa, a), (pb, b)| {
            pa.cmp(pb)
                .then(a.rect.y.total_cmp(&b.rect.y))
                .then(a.rect.x.total_cmp(&b.rect.x))
        });
        let n = found.len();
        let mut train = Vec::new();
        let mut held = Vec::new();
        for (k, (page, c)) in found.into_iter().enumerate() {
            let device = &pages
                .get(page)
                .ok_or(unsupported("calibration crop without its page"))?
                .device;
            let expected = NOTE_W as u64 * NOTE_H as u64 * 4;
            if (device.width, device.height) != (NOTE_W as u32, NOTE_H as u32)
                || device.data.len() as u64 != expected
            {
                return Err(unsupported(
                    "device raster that is not the 1404 × 1872 note page at one pixel per unit",
                ));
            }
            let target = Target {
                page,
                rect: c.rect,
                device: crop_image(device, c.rect, NOTE_W),
            };
            // The brief's rule: every fourth crop, or the last one when there are fewer than four.
            let held_out = if n < 4 { k == n - 1 } else { k % 4 == 3 };
            if held_out {
                held.push(target);
            } else {
                train.push(target);
            }
        }
        Ok(Problem {
            tool,
            cfg,
            section,
            pages: pages.iter().map(|p| note_page(&p.rm)).collect(),
            fonts: FontSet::default(),
            train,
            held,
        })
    }

    /// The registry with the section's parameters set to `theta`; `None` when that makes an
    /// invalid pen file.
    fn registry(&self, theta: &[f64]) -> Option<PenRegistry> {
        let mut cfg = self.cfg.clone();
        self.section.set(&mut cfg, theta);
        PenRegistry::from_toml(&cfg.to_toml()).ok()
    }

    /// The registry of `theta`, as an error when it is not a valid file.
    fn registry_or_err(&self, theta: &[f64]) -> Result<PenRegistry, RenderError> {
        self.registry(theta).ok_or_else(|| {
            RenderError::BadPenFile("the pen's values do not make a valid file".into())
        })
    }

    /// The mean [`crop_score`] of `targets` rendered with `pens`, each page rendered once.
    fn score(&self, pens: &PenRegistry, targets: &[Target]) -> Result<f64, RenderError> {
        let mut sum = 0.0;
        let mut rendered: Option<(usize, RgbaImage)> = None;
        for t in targets {
            if rendered.as_ref().is_none_or(|(page, _)| *page != t.page) {
                let page =
                    self.pages
                        .get(t.page)
                        .ok_or(RenderError::Format(FormatError::Unsupported(
                            "calibration crop without its page",
                        )))?;
                let img = render_page_cpu(page, pens, &self.fonts, None, NOTE_W as u32)?;
                if img.approximated {
                    return Err(RenderError::Format(FormatError::Unsupported(
                        "calibration page that does not render exactly",
                    )));
                }
                rendered = Some((t.page, img));
            }
            if let Some((_, img)) = &rendered {
                sum += crop_score(&crop_image(img, t.rect, NOTE_W), &t.device);
            }
        }
        Ok(sum / targets.len().max(1) as f64)
    }

    /// The search objective: mean `1 − score` of the training crops, [`UNUSABLE`] for parameters
    /// that cannot be drawn exactly.
    fn objective(&self, theta: &[f64]) -> f64 {
        self.registry(theta)
            .and_then(|pens| self.score(&pens, &self.train).ok())
            .map_or(UNUSABLE, |s| 1.0 - s)
    }

    /// The training score of `pens`; the held-out score when there is nothing to train on (a pen
    /// without parameters measured on one crop).
    fn train_score(&self, pens: &PenRegistry) -> Result<f64, RenderError> {
        if self.train.is_empty() {
            self.score(pens, &self.held)
        } else {
            self.score(pens, &self.train)
        }
    }

    /// The report for parameters `theta` after a search that started at `before` and found
    /// `grid` at its best grid point.
    fn report(
        &self,
        before: f64,
        grid: f64,
        theta: &[f64],
        evaluations: u32,
    ) -> Result<FitReport, RenderError> {
        let pens = self.registry_or_err(theta)?;
        let after = self.train_score(&pens)?;
        let held_out = self.score(&pens, &self.held)?;
        let threshold = self.section.threshold();
        Ok(FitReport {
            tool: self.tool,
            before,
            grid,
            after,
            held_out,
            threshold,
            evaluations,
            passed: held_out >= threshold,
        })
    }
}

/// How well a render's crop matches the device's (Task C11b review fixes; recorded in spike #6):
/// `ink_score` of `golden/ssim.rs` on the darkest channel `min(R, G, B)`, the product of the
/// SSIM over the windows that hold ink, the ink overlap (ink the device does not show scores 0,
/// however faint) and the tone (the ratio of the two crops' ink mass). 1 for identical crops.
fn crop_score(render: &RgbaImage, device: &RgbaImage) -> f64 {
    super::ssim::ink_score(render, device).value()
}

/// Measures the file's model of the pen that draws `tool` against the tablet's renderings in
/// `pages`, without fitting: the crops, the held-out split and the score of [`fit_pen`], with
/// the file's values as they are (`before`, `grid` and `after` are all the training score,
/// `evaluations` is 0). For checking a pen file against device captures (spec §8.5).
///
/// Renders with MuPDF's shared context on the caller's thread: never call it on the GUI thread.
///
/// # Errors
///
/// As [`fit_pen`].
pub fn score_pen(
    pens_toml: &str,
    tool: u32,
    pages: &[CalibPage],
) -> Result<FitReport, RenderError> {
    let problem = Problem::new(pens_toml, tool, pages)?;
    let theta = problem.section.params(&problem.cfg);
    let pens = problem.registry_or_err(&theta)?;
    let train = problem.train_score(&pens)?;
    problem.report(train, train, &theta, 0)
}

/// Fits the parameters of the pen that draws `tool` to the tablet's renderings in `pages` (spec
/// §8.5 calibration plan, with the Task C11b review changes recorded in spike #6) and returns the
/// rewritten `pen-models.toml` text with the report.
///
/// - Crops: [`crops`] of each page without a guide, with the widths of the file being fitted,
///   those of the pen's tools (both ids of a pen draw the same), ordered by `(page, top, left)`.
///   A crop that another pen's strokes reach is left out (their unfitted values would leak into
///   the score), except that an eraser keeps the drawing pens' strokes it erases. Every fourth
///   crop (index % 4 == 3) is held out, or the last one when there are fewer than four; a pen
///   with parameters needs two crops, a pen without (the erase area) one.
/// - Score of a crop: `ink_score` (SSIM over the windows holding ink × ink overlap × tone, on
///   `min(R, G, B)`; see `crop_score`). Objective for a parameter vector θ: the mean over the
///   training crops of `1 − score` of the crop of [`render_page_cpu`] (the page at one pixel per
///   unit, with a registry made from the file with θ substituted) against the same crop of the
///   device raster. Each page is rendered once per evaluation; parameters that make an invalid
///   file score 3, worse than any render.
/// - Search: a grid over the pen's first parameters (ballpoint `w_width`, `w0`; fineliner `k`;
///   marker `a`, `tilt`; pencil `a`, `o_offset`; mechanical pencil `opacity`, `grain`;
///   paintbrush `a`, `l_gain`; calligraphy `a`, `tilt`; highlighter and shader `width`,
///   `opacity`; eraser `k`) at 9 values from 0.5× to 1.5× of the start, then Nelder–Mead over
///   its parameters but the frozen ones (`Section::frozen`: not identifiable in the synthetic
///   derivation) from the best grid point (initial step 10 % of each value, 0.05 for 0),
///   stopping after `max_evals` evaluations or once every vertex is within 1 % of its initial
///   step of the best one. The erase area has no parameters: it is only measured.
/// - Pass: the held-out mean score reaches the pen's threshold (`FitReport::threshold`), derived
///   per pen from synthetic runs (see `Section::threshold`).
/// - Result: the file with the fitted values and `version` + 1, whatever the outcome (any
///   parameter change must invalidate caches keyed on the version, CA49). The caller writes the
///   file only when every pen passed, fitting pens in [`fit_order`].
///
/// Renders with MuPDF's shared context on the caller's thread: never call it on the GUI thread.
/// A pen with strokes over most of two pages takes about a minute in a release build.
///
/// # Errors
///
/// [`RenderError::BadPenFile`] when `pens_toml` is invalid, `tool` has no pen, or the version
/// cannot be raised; `Format(Unsupported)` with too few crops of the pen, a device raster that is
/// not 1404 × 1872 RGBA, or a page that does not render exactly with the starting parameters;
/// `Format` for a page that does not parse; otherwise as [`render_page_cpu`].
pub fn fit_pen(
    pens_toml: &str,
    tool: u32,
    pages: &[CalibPage],
    max_evals: u32,
) -> Result<(String, FitReport), RenderError> {
    let problem = Problem::new(pens_toml, tool, pages)?;
    let section = problem.section;
    let theta0 = section.params(&problem.cfg);
    let free = section.free();
    let start = problem.registry_or_err(&theta0)?;
    let before = problem.train_score(&start)?;
    // The search varies only the free parameters; `full` puts them back among the frozen ones.
    let full = |sub: &[f64]| -> Vec<f64> {
        let mut theta = theta0.clone();
        for (&i, v) in free.iter().zip(sub) {
            if let Some(slot) = theta.get_mut(i) {
                *slot = *v;
            }
        }
        theta
    };
    let sub0: Vec<f64> = free
        .iter()
        .filter_map(|&i| theta0.get(i).copied())
        .collect();
    // Repeated points (the grid's centre is the start; Nelder–Mead starts at the grid's best) are
    // answered from memory.
    let memo: RefCell<HashMap<Vec<u64>, f64>> = RefCell::new(HashMap::new());
    let key = |theta: &[f64]| theta.iter().map(|v| v.to_bits()).collect::<Vec<u64>>();
    memo.borrow_mut().insert(key(&sub0), 1.0 - before);
    let objective = |sub: &[f64]| -> f64 {
        if let Some(v) = memo.borrow().get(&key(sub)) {
            return *v;
        }
        let v = problem.objective(&full(sub));
        memo.borrow_mut().insert(key(sub), v);
        v
    };
    let (mut best, mut best_f, mut evaluations) = (sub0.clone(), 1.0 - before, 0_u32);
    if !sub0.is_empty() {
        let dims: Vec<usize> = section
            .grid()
            .iter()
            .filter_map(|d| free.iter().position(|f| f == d))
            .collect();
        let (g, gf, ge) = grid_search(&objective, &sub0, &dims, GRID_STEPS);
        evaluations = ge;
        if gf < best_f {
            (best, best_f) = (g, gf);
        }
    }
    let grid = 1.0 - best_f;
    if !sub0.is_empty() && max_evals > 0 {
        let step: Vec<f64> = best
            .iter()
            .map(|v| if *v == 0.0 { ZERO_STEP } else { 0.1 * v.abs() })
            .collect();
        let (x, fx, ne) = nelder_mead(&objective, &best, &step, max_evals, SIMPLEX_TOL);
        evaluations = evaluations.saturating_add(ne);
        if fx < best_f {
            best = x;
        }
    }
    let theta = full(&best);
    let report = problem.report(before, grid, &theta, evaluations)?;
    let mut out = problem.cfg.clone();
    section.set(&mut out, &theta);
    out.version = out
        .version
        .checked_add(1)
        .ok_or_else(|| RenderError::BadPenFile("version cannot be raised".into()))?;
    Ok((out.to_toml(), report))
}

/// The tools to fit for `pages`, in the order to fit them: one tool per pen drawn on the pages
/// (the smallest tool id the pages use of that pen, so a pen with two ids is fitted once), the
/// drawing pens first in `pen-models.toml` order and the erasers last (their crops show the
/// drawing pens' strokes, which must already be fitted), then any tool without a pen (its fit
/// fails, naming it).
///
/// # Errors
///
/// [`RenderError::BadPenFile`] for an invalid `pens_toml`; `Format` for a page that does not
/// parse.
pub fn fit_order(pens_toml: &str, pages: &[CalibPage]) -> Result<Vec<u32>, RenderError> {
    let cfg = PenConfig::parse(pens_toml).map_err(RenderError::BadPenFile)?;
    let pens = PenRegistry::from_toml(pens_toml)?;
    let mut tools = BTreeSet::new();
    for page in pages {
        tools.extend(page_strokes(&page.rm, &pens)?.iter().map(|s| s.tool));
    }
    let mut order: Vec<u32> = Section::ALL
        .into_iter()
        .filter_map(|s| {
            tools
                .iter()
                .copied()
                .find(|&t| Section::of(&cfg, t) == Some(s))
        })
        .collect();
    order.extend(
        tools
            .iter()
            .copied()
            .filter(|&t| Section::of(&cfg, t).is_none()),
    );
    Ok(order)
}

/// A note page around `ink` (or none): the page every calibration render draws.
fn note_page_with(ink: Option<Arc<[u8]>>) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(0),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
            rm: None,
            template: None,
            background: Background::None,
        },
        rm_bytes: ink,
        template: None,
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: Vec::new(),
    }
}

/// A plain 1404 × 1872 note page whose ink is `rm` (no template, text or images): what a
/// calibration pair's `.rm` is rendered as, at one pixel per page unit with
/// `render_page_cpu(.., 1404)`.
pub fn note_page(rm: &[u8]) -> ExportPage {
    note_page_with(Some(Arc::from(rm)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pens::config::BUILTIN;

    #[test]
    fn each_section_owns_its_tools_and_names_its_fields_in_order() {
        let cfg = PenConfig::parse(BUILTIN).unwrap();
        for tool in crate::pens::config::PEN_TOOLS {
            let s = Section::of(&cfg, tool).unwrap();
            assert!(s.tools(&cfg).contains(&tool));
        }
        assert_eq!(Section::of(&cfg, 9), None);
        for s in Section::ALL {
            let (table, names) = s.names();
            let theta = s.params(&cfg);
            assert_eq!(theta.len(), names.len(), "{table}");
            assert!(s.grid().iter().all(|&d| d < names.len()), "{table}");
            // Moving parameter i changes exactly key i of the section's table in the written file.
            let original: toml::Table = toml::from_str(&cfg.to_toml()).unwrap();
            for (i, name) in names.iter().enumerate() {
                let mut moved = theta.clone();
                moved[i] += 0.25;
                let mut c = cfg.clone();
                s.set(&mut c, &moved);
                let written: toml::Table = toml::from_str(&c.to_toml()).unwrap();
                for (t, value) in &written {
                    let changed: Vec<&String> = match (value, &original[t]) {
                        (toml::Value::Table(new), toml::Value::Table(old)) => {
                            new.keys().filter(|k| new[*k] != old[*k]).collect()
                        }
                        (new, old) => {
                            assert_eq!(new, old, "{t}");
                            Vec::new()
                        }
                    };
                    let expected: Vec<&str> = if t == table { vec![name] } else { vec![] };
                    assert_eq!(changed, expected, "{table}.{name}: table {t}");
                }
                assert_eq!(s.params(&c)[i], f64::from((theta[i] + 0.25) as f32));
            }
        }
    }

    #[test]
    fn frozen_parameters_name_real_keys_and_the_rest_are_free() {
        for (table, key) in FROZEN_PARAMETERS {
            let section = Section::ALL.into_iter().find(|s| s.names().0 == table);
            assert!(
                section.is_some_and(|s| s.names().1.contains(&key)),
                "{table}.{key}"
            );
        }
        for s in Section::ALL {
            let (table, names) = s.names();
            let free: Vec<&str> = s.free().iter().map(|&i| names[i]).collect();
            for name in names {
                assert_ne!(
                    free.contains(name),
                    FROZEN_PARAMETERS.contains(&(table, *name)),
                    "{table}.{name} is free or frozen, not both"
                );
            }
            // Every pen with parameters keeps at least one free grid parameter.
            assert!(
                names.is_empty() || s.grid().iter().any(|d| s.free().contains(d)),
                "{table}"
            );
        }
        assert!(Section::EraseArea.free().is_empty());
    }

    #[test]
    fn the_grid_varies_the_parameters_the_plan_names() {
        let named = |s: Section| -> Vec<&'static str> {
            s.grid().iter().map(|&d| s.names().1[d]).collect()
        };
        assert_eq!(named(Section::Ballpoint), ["w_width", "w0"]);
        assert_eq!(named(Section::Fineliner), ["k"]);
        assert_eq!(named(Section::Marker), ["a", "tilt"]);
        assert_eq!(named(Section::Pencil), ["a", "o_offset"]);
        assert_eq!(named(Section::Mechanical), ["opacity", "grain"]);
        assert_eq!(named(Section::Paintbrush), ["a", "l_gain"]);
        assert_eq!(named(Section::Calligraphy), ["a", "tilt"]);
        assert_eq!(named(Section::Highlighter), ["width", "opacity"]);
        assert_eq!(named(Section::Shader), ["width", "opacity"]);
        assert_eq!(named(Section::Eraser), ["k"]);
        assert!(named(Section::EraseArea).is_empty());
    }

    #[test]
    fn thickness_groups_are_quarters() {
        assert_eq!(thickness_group(2.0), 8);
        assert_eq!(thickness_group(2.1), 8);
        assert_eq!(thickness_group(2.125), 9);
        assert_eq!(thickness_group(1.875), 8);
        assert_eq!(thickness_group(f64::NAN), i64::MIN);
        assert_eq!(thickness_group(f64::INFINITY), i64::MIN);
        assert_eq!(thickness_group(1e300), 1_000_000_000_000_000);
    }
}
