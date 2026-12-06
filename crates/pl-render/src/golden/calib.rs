// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pen calibration (spec §8.5 calibration plan, §15.2, §15.6; R4 §7 spike #6): the box guide and
//! its checklist, the crops a fit compares, the scrubber that makes a tablet page safe to commit,
//! and the fit of one pen's parameters against the tablet's own rendering of the same page.
//! Task C11b.
//!
//! A calibration pair is a `.rm` page and the tablet's PNG of it at 226 dpi, one pixel per page
//! unit of a 1404 × 1872 note page. The fit renders the page with Paperline's model
//! ([`render_page_cpu`]) and scores each crop by luminance SSIM ([`crate::golden::ssim`]).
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
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use pl_format::ids::{FormatError, PageId};
use pl_format::rm::blocks::{AuthorIds, BlockView, Line, TextValue, encode_block};
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::ItemView;
use pl_format::template::TemplatePrim;

use super::fit::{grid_search, nelder_mead};
use crate::error::RenderError;
use crate::export::{ExportPage, RgbaImage, render_page_cpu};
use crate::geom::{Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, Rect};
use crate::pens::PenRegistry;
use crate::pens::config::PenConfig;
use crate::vector::{FontFace, FontSet, TextLine};

/// The spec's single held-out threshold (spec §8.5, approved in §20 #35), on the plan's whole-crop
/// mean SSIM. Not the pass rule any more (Task C11b pre-review fix, a deviation from spec §8.5
/// recorded in spike #6): on those crops a blank page scored 0.96-0.97, so the fit now scores
/// SSIM over ink against a threshold derived per pen ([`FitReport::threshold`]).
pub const CALIB_PASS: f64 = 0.95;

/// One pass of the calibration guide: what is drawn in a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pass {
    /// Slow straight lines, left to right.
    SlowLines,
    /// Fast straight lines.
    FastLines,
    /// A pressure ramp, light to heavy.
    PressureRamp,
    /// A tilt sweep, upright to flat (pencil, marker, paintbrush, calligraphy).
    TiltSweep,
    /// Three circles.
    Circles,
    /// Two overlapping passes (highlighter, shader).
    Overlap,
    /// Erasing across strokes drawn first with the ballpoint (the eraser page).
    Erase,
}

/// The pass's name as the guide labels it ("pressure ramp").
impl std::fmt::Display for Pass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Pass::SlowLines => "slow lines",
            Pass::FastLines => "fast lines",
            Pass::PressureRamp => "pressure ramp",
            Pass::TiltSweep => "tilt sweep",
            Pass::Circles => "circles",
            Pass::Overlap => "overlap",
            Pass::Erase => "erase",
        })
    }
}

/// One box of the calibration guide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuideBox {
    /// The guide page, 0-based: an index into [`guide_pages`].
    pub page: u32,
    /// The tool drawn in it (tablet tool id).
    pub tool: u32,
    /// The width preset, 1 to 3: the box's row. The erase area has no width preset; its three
    /// boxes are three attempts, numbered the same way.
    pub preset: u8,
    /// What is drawn in it: the box's column.
    pub pass: Pass,
    /// The box in page units (x = 0 at the page's horizontal centre).
    pub rect: Rect,
}

/// Page margin of the guide, in page units.
const MARGIN: f32 = 60.0;
/// Box width.
const BOX_W: f32 = 200.0;
/// Box height.
const BOX_H: f32 = 450.0;
/// Space between boxes.
const GUTTER: f32 = 10.0;
/// Room for the title line at the top of each guide page.
const TITLE_BAND: f32 = 64.0;
/// Room above each box for its three label lines (24 px text, 28 px apart).
const LABEL_BAND: f32 = 96.0;
/// Label text size, page units (pixels at 226 dpi).
const LABEL_PX: f32 = 24.0;
/// Title text size.
const TITLE_PX: f32 = 32.0;
/// Box outline: width and colour (`0xRRGGBBAA`).
const BOX_STROKE: (f64, u32) = (1.5, 0x9A9A_9AFF);
/// Padding of every crop, page units.
const CROP_PAD: f32 = 8.0;

const BASIC: [Pass; 4] = [
    Pass::SlowLines,
    Pass::FastLines,
    Pass::PressureRamp,
    Pass::Circles,
];
const TILTED: [Pass; 5] = [
    Pass::SlowLines,
    Pass::FastLines,
    Pass::PressureRamp,
    Pass::TiltSweep,
    Pass::Circles,
];
const OVERLAPPING: [Pass; 5] = [
    Pass::SlowLines,
    Pass::FastLines,
    Pass::PressureRamp,
    Pass::Circles,
    Pass::Overlap,
];

/// The pen pages of the guide in page order: tool, name, passes (the columns).
const PENS: [(u32, &str, &[Pass]); 9] = [
    (15, "Ballpoint", &BASIC),
    (17, "Fineliner", &BASIC),
    (16, "Marker", &TILTED),
    (14, "Pencil", &TILTED),
    (13, "Mechanical pencil", &BASIC),
    (12, "Paintbrush", &TILTED),
    (21, "Calligraphy", &TILTED),
    (18, "Highlighter", &OVERLAPPING),
    (23, "Shader", &OVERLAPPING),
];

/// The last guide page, the eraser's: one column per tool, each `Pass::Erase`.
const ERASERS: [(u32, &str); 2] = [(6, "Eraser"), (8, "Erase area")];

/// The box in row `row` (0-based: preset − 1) and column `col` of a guide page.
fn cell(row: usize, col: usize) -> Rect {
    Rect {
        x: -NOTE_W / 2.0 + MARGIN + col as f32 * (BOX_W + GUTTER),
        y: MARGIN + TITLE_BAND + LABEL_BAND + row as f32 * (LABEL_BAND + BOX_H + GUTTER),
        w: BOX_W,
        h: BOX_H,
    }
}

/// Every box of the calibration guide (spec §8.5 calibration plan; open decision 3 (a) of the M1
/// list), in page order and on each page in reading order: one page per pen (ballpoint 15,
/// fineliner 17, marker 16, pencil 14, mechanical pencil 13, paintbrush 12, calligraphy 21,
/// highlighter 18, shader 23) and a tenth page for the eraser (6) and the erase area (8). Rows are
/// the width presets 1 to 3; columns are the passes that apply to the pen: slow lines, fast
/// lines, pressure ramp, circles for every pen, a tilt sweep for pencil, marker, paintbrush and
/// calligraphy, overlapping passes for highlighter and shader, erasing on the eraser page. Boxes
/// are 200 × 450 page units with 10-unit gutters inside 60-unit margins of a 1404 × 1872 note
/// page, under a title line, each with three label lines above it.
pub fn guide_layout() -> Vec<GuideBox> {
    let mut boxes = Vec::new();
    for (page, (tool, _, passes)) in (0_u32..).zip(PENS) {
        for (row, preset) in (1_u8..=3).enumerate() {
            for (col, pass) in passes.iter().enumerate() {
                boxes.push(GuideBox {
                    page,
                    tool,
                    preset,
                    pass: *pass,
                    rect: cell(row, col),
                });
            }
        }
    }
    let eraser_page = PENS.len() as u32;
    for (row, preset) in (1_u8..=3).enumerate() {
        for (col, (tool, _)) in ERASERS.iter().enumerate() {
            boxes.push(GuideBox {
                page: eraser_page,
                tool: *tool,
                preset,
                pass: Pass::Erase,
                rect: cell(row, col),
            });
        }
    }
    boxes
}

/// The name a guide label gives `tool`.
fn pen_name(tool: u32) -> &'static str {
    PENS.iter()
        .map(|&(t, name, _)| (t, name))
        .chain(ERASERS)
        .find(|&(t, _)| t == tool)
        .map_or("", |(_, name)| name)
}

/// The guide's pages ([`guide_layout`]'s boxes drawn), for export as the box guide PDF: note
/// pages without ink whose `template` holds each box as a thin grey rectangle and whose `text`
/// holds the title ("Paperline pen calibration · Ballpoint", 32 px bold sans) and, above each
/// box, its label in three 24 px lines: pen, preset ("preset 2"; "no preset" for the erase area)
/// and pass ("pressure ramp"). The label is three lines because "Mechanical pencil · preset 2 ·
/// pressure ramp" on one line is far wider than a 200-unit box. Page `p` of the result is
/// [`GuideBox::page`] `p`.
pub fn guide_pages() -> Vec<ExportPage> {
    let boxes = guide_layout();
    let titles = PENS.iter().map(|&(_, name, _)| name).chain([ERASERS[0].1]);
    let line = |x: f32, baseline_y: f32, size_px: f32, font: FontFace, text: String| TextLine {
        x,
        baseline_y,
        size_px,
        font,
        text,
        strike: false,
    };
    (0_u32..)
        .zip(titles)
        .map(|(page, title)| {
            let mine: Vec<&GuideBox> = boxes.iter().filter(|b| b.page == page).collect();
            let mut text = vec![line(
                -NOTE_W / 2.0 + MARGIN,
                MARGIN + 40.0,
                TITLE_PX,
                FontFace::PlexBold,
                format!("Paperline pen calibration · {title}"),
            )];
            let mut prims = Vec::with_capacity(mine.len());
            for b in mine {
                prims.push(TemplatePrim::Rect {
                    x: f64::from(b.rect.x + NOTE_W / 2.0),
                    y: f64::from(b.rect.y),
                    w: f64::from(b.rect.w),
                    h: f64::from(b.rect.h),
                    stroke: Some(BOX_STROKE),
                    fill: None,
                });
                let preset = if b.tool == 8 {
                    "no preset".to_owned()
                } else {
                    format!("preset {}", b.preset)
                };
                let label = [pen_name(b.tool).to_owned(), preset, b.pass.to_string()];
                for (i, part) in (0_u8..).zip(label) {
                    let baseline = b.rect.y - 12.0 - 28.0 * f32::from(2 - i);
                    text.push(line(
                        b.rect.x,
                        baseline,
                        LABEL_PX,
                        FontFace::PlexRegular,
                        part,
                    ));
                }
            }
            let mut out = note_page_with(None);
            out.desc.number = page + 1;
            out.template = Some(prims);
            out.text = text;
            out
        })
        .collect()
}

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
    let file = RmFile::parse(rm)?;
    let scene = file.scene()?;
    let pens = PenRegistry::builtin();
    let mut strokes = Vec::new();
    for layer in scene.layers() {
        collect_lines(&layer.items, &pens, &mut strokes);
    }
    let mut out: Vec<Crop> = match guide {
        Some(boxes) => {
            let mut held: Vec<Option<Rect>> = vec![None; boxes.len()];
            for s in &strokes {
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
            for s in &strokes {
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
    Ok(out)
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

    /// The section's table name and its numeric keys, in the struct's (and file's) order: the
    /// tests' record of what [`Section::fields`] and [`Section::grid`] index.
    #[cfg(test)]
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

    /// The held-out score (SSIM over ink times ink overlap, [`crop_score`]) the pen must reach
    /// (Task C11b pre-review fix; replaces the plan's single [`CALIB_PASS`], which a blank page
    /// passed on the plan's crops).
    ///
    /// Derived from synthetic runs (`tests/calib.rs`, `derive_the_pass_thresholds`, release
    /// build, 2026-12-06), on the pinned rmc values (`tests/data/pen-models-rmc.toml`): two pages
    /// of twelve 40-point strokes per pen, the default model scored against "devices" drawn with
    /// the pen's first grid parameter 0.75× and 1.25× (the main width parameter of every pen but
    /// the mechanical pencil, whose first parameter is its opacity). Rule: halfway between the
    /// better of those two scores (the harder error to see) and a perfect match (1.0), rounded
    /// down to 0.01, so the margin to each side is half the gap. A blank device scores 0.0000 for
    /// every pen.
    ///
    /// | Pen | ×0.75 | ×1.25 | Threshold |
    /// |---|---|---|---|
    /// | ballpoint `w_width` | 0.7782 | 0.7671 | 0.88 |
    /// | fineliner `k` | 0.8520 | 0.8498 | 0.92 |
    /// | marker `a` | 0.8026 | 0.7911 | 0.90 |
    /// | pencil `a` | 0.9089 | 0.9113 | 0.95 |
    /// | mechanical pencil `opacity` | 0.9550 | 0.9698 | 0.98 |
    /// | paintbrush `a` | 0.1445 | 0.2186 | 0.60 |
    /// | calligraphy `a` | 0.5477 | 0.5150 | 0.77 |
    /// | highlighter `width` | 0.4460 | 0.5102 | 0.75 |
    /// | shader `width` | 0.7226 | 0.7566 | 0.87 |
    /// | eraser `k` | 0.8602 | 0.7026 | 0.93 |
    /// | erase area | (no parameter) | | 0.93, the eraser's (it erases the same strokes) |
    fn threshold(self) -> f64 {
        match self {
            Section::Ballpoint => 0.88,
            Section::Fineliner => 0.92,
            Section::Marker => 0.90,
            Section::Pencil => 0.95,
            Section::Mechanical => 0.98,
            Section::Paintbrush => 0.60,
            Section::Calligraphy => 0.77,
            Section::Highlighter => 0.75,
            Section::Shader => 0.87,
            Section::Eraser | Section::EraseArea => 0.93,
        }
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
/// a failed render or an inexact one): worse than any real score, since `1 − SSIM` is at most 2.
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
        let unsupported = |why: &'static str| RenderError::Format(FormatError::Unsupported(why));
        let mut found: Vec<(usize, Crop)> = Vec::new();
        for (i, page) in pages.iter().enumerate() {
            for c in crops(&page.rm, None)? {
                if section.tools(&cfg).contains(&c.tool) {
                    found.push((i, c));
                }
            }
        }
        if found.len() < 2 {
            return Err(unsupported(
                "calibration needs at least two crops of the pen (one is held out)",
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

    /// The registry with `theta` substituted; `None` when that makes an invalid pen file.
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

    /// A report for parameters `theta` after a search that found `grid` and `after`.
    fn report(
        &self,
        before: f64,
        grid: f64,
        theta: &[f64],
        evaluations: u32,
    ) -> Result<FitReport, RenderError> {
        let pens = self.registry_or_err(theta)?;
        let after = self.score(&pens, &self.train)?;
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

/// How well a render's crop matches the device's (Task C11b pre-review fix of spike #6's finding;
/// both factors in `golden/ssim.rs`): SSIM over ink, where only the 11 × 11 windows with ink near
/// their centre in either crop count, so the paper between strokes cannot carry a match;
/// multiplied by the ink overlap, the share of both crops' ink that lies within a pixel of the
/// other's, so ink the device does not show (a blank device, or a pen faded almost to paper by
/// the fit) scores 0. 1 for identical crops.
fn crop_score(render: &RgbaImage, device: &RgbaImage) -> f64 {
    super::ssim::ink_ssim(render, device) * super::ssim::ink_overlap(render, device)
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
    let train = problem.score(&pens, &problem.train)?;
    problem.report(train, train, &theta, 0)
}

/// Fits the parameters of the pen that draws `tool` to the tablet's renderings in `pages` (spec
/// §8.5 calibration plan, with the Task C11b pre-review changes) and returns the rewritten
/// `pen-models.toml` text with the report.
///
/// - Crops: [`crops`] of each page without a guide, those of the pen's tools (both ids of a pen
///   draw the same), ordered by `(page, top, left)`; every fourth (index % 4 == 3) is held out,
///   or the last one when there are fewer than four.
/// - Score of a crop: SSIM over ink (the mean SSIM of the 11 × 11 windows with ink within 3
///   pixels of their centre in either image, so the paper between strokes does not count) times
///   the ink overlap (the share of both images' ink within a pixel of the other's; 0 when the
///   device shows none). Objective for a parameter vector θ: the mean over the training crops
///   of `1 − score` of the crop of [`render_page_cpu`] (the page at one pixel per unit, with a
///   registry made from the file with θ substituted) against the same crop of the device
///   raster. Each page is rendered once per evaluation; parameters that make an invalid file
///   score 3, worse than any render.
/// - Search: a grid over the pen's first parameters (ballpoint `w_width`, `w0`; fineliner `k`;
///   marker `a`, `tilt`; pencil `a`, `o_offset`; mechanical pencil `opacity`, `grain`;
///   paintbrush `a`, `l_gain`; calligraphy `a`, `tilt`; highlighter and shader `width`,
///   `opacity`; eraser `k`) at 9 values from 0.5× to 1.5× of the start, then Nelder–Mead over
///   all its numeric parameters from the best grid point (initial step 10 % of each value, 0.05
///   for 0), stopping after `max_evals` evaluations or once every vertex is within 1 % of its
///   initial step of the best one. The erase area has no parameters: it is only measured.
/// - Pass: the held-out mean score reaches the pen's threshold (`FitReport::threshold`), derived
///   per pen from synthetic runs (see `Section::threshold`).
/// - Result: the file with the fitted values and `version` + 1, whatever the outcome (any
///   parameter change must invalidate caches keyed on the version, CA49). The caller writes the
///   file only when every pen passed.
///
/// Renders with MuPDF's shared context on the caller's thread: never call it on the GUI thread.
/// A pen with strokes over most of two pages takes about a minute in a release build.
///
/// # Errors
///
/// [`RenderError::BadPenFile`] when `pens_toml` is invalid, `tool` has no pen, or the version
/// cannot be raised; `Format(Unsupported)` with fewer than two crops of the pen (nothing to hold
/// out), a device raster that is not 1404 × 1872 RGBA, or a page that does not render exactly
/// with the starting parameters; `Format` for a page that does not parse; otherwise as
/// [`render_page_cpu`].
pub fn fit_pen(
    pens_toml: &str,
    tool: u32,
    pages: &[CalibPage],
    max_evals: u32,
) -> Result<(String, FitReport), RenderError> {
    let problem = Problem::new(pens_toml, tool, pages)?;
    let section = problem.section;
    let theta0 = section.params(&problem.cfg);
    let start = problem.registry_or_err(&theta0)?;
    let before = problem.score(&start, &problem.train)?;

    // Repeated points (the grid's centre is the start; Nelder–Mead starts at the grid's best) are
    // answered from memory.
    let memo: RefCell<HashMap<Vec<u64>, f64>> = RefCell::new(HashMap::new());
    let key = |theta: &[f64]| theta.iter().map(|v| v.to_bits()).collect::<Vec<u64>>();
    memo.borrow_mut().insert(key(&theta0), 1.0 - before);
    let objective = |theta: &[f64]| -> f64 {
        if let Some(v) = memo.borrow().get(&key(theta)) {
            return *v;
        }
        let v = problem.objective(theta);
        memo.borrow_mut().insert(key(theta), v);
        v
    };
    let (mut best, mut best_f, mut evaluations) = (theta0.clone(), 1.0 - before, 0_u32);
    if !theta0.is_empty() {
        let (g, gf, ge) = grid_search(&objective, &theta0, section.grid(), GRID_STEPS);
        evaluations = ge;
        if gf < best_f {
            (best, best_f) = (g, gf);
        }
    }
    let grid = 1.0 - best_f;
    if !theta0.is_empty() && max_evals > 0 {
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
    let report = problem.report(before, grid, &best, evaluations)?;
    let mut out = problem.cfg.clone();
    section.set(&mut out, &best);
    out.version = out
        .version
        .checked_add(1)
        .ok_or_else(|| RenderError::BadPenFile("version cannot be raised".into()))?;
    Ok((out.to_toml(), report))
}

/// Author index 1 in every committed page (contract C0).
const AUTHOR_A: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
/// Author index 2 in every committed page (contract C0).
const AUTHOR_B: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000b);

/// The synthetic id of author index `index`: C0's `AUTHOR_A` and `AUTHOR_B` for 1 and 2, else
/// `5a5a5a5a-0000-4000-8000-0000000000NN` with NN the index in hex.
fn synthetic_author(index: u16) -> uuid::Uuid {
    match index {
        1 => AUTHOR_A,
        2 => AUTHOR_B,
        n => uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_000000000000 | u128::from(n)),
    }
}

/// A layer name the tablet gives itself: empty (the root and sub-groups) or "Layer N" with up to
/// three digits.
fn is_tablet_label(label: &str) -> bool {
    label.is_empty()
        || label
            .strip_prefix("Layer ")
            .is_some_and(|n| (1..=3).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_digit()))
}

/// A tablet calibration page made safe to commit (spec §15.2): the author table rewritten to the
/// synthetic identities of contract C0 (index 1 → `AUTHOR_A`, 2 → `AUTHOR_B`, any other index →
/// `5a5a5a5a-0000-4000-8000-0000000000NN` with NN the index in hex), every other block kept byte
/// for byte, so only calibration strokes are committed. The result re-parses and re-encodes to
/// itself; scrubbing it again changes nothing.
///
/// # Errors
///
/// `Format` for bytes that do not parse or whose scene cannot be built;
/// `Format(Unsupported)` for a page that holds anything but strokes and the tablet's own
/// structure: typed text (any text item with characters, live or not), a text highlight (it
/// copies document text), images, a layer the user named (anything but "Layer N"), a block this
/// build cannot read (its content cannot be checked), or an author table that would map two
/// indices to one id (index 10 or 11 beside 1 or 2).
pub fn scrub_rm(bytes: &[u8]) -> Result<Vec<u8>, RenderError> {
    let refuse = |why: &'static str| Err(RenderError::Format(FormatError::Unsupported(why)));
    let file = RmFile::parse(bytes)?;
    for b in file.blocks() {
        match b.view() {
            None | Some(BlockView::Unknown) => {
                return refuse("calibration page with a block this build cannot read");
            }
            Some(BlockView::RootText(t))
                if t.items
                    .iter()
                    .any(|i| matches!(&i.value, TextValue::Text(s) if !s.is_empty())) =>
            {
                return refuse("calibration page with typed text");
            }
            Some(BlockView::Glyph(_)) => {
                return refuse("calibration page with highlighted text");
            }
            Some(BlockView::ImageInfo(_) | BlockView::Image(_)) => {
                return refuse("calibration page with images");
            }
            Some(BlockView::TreeNode(n))
                if n.label.as_ref().is_some_and(|l| !is_tablet_label(&l.value)) =>
            {
                return refuse("calibration page with a layer the user named");
            }
            _ => {}
        }
    }
    let scene = file.scene()?;
    if scene.flags().has_images {
        return refuse("calibration page with images");
    }
    let header = bytes
        .get(..43)
        .ok_or(RenderError::Format(FormatError::BadHeader))?;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(header);
    for b in file.blocks() {
        let h = b.header();
        if let Some(BlockView::AuthorIds(a)) = b.view() {
            let authors: Vec<(u16, uuid::Uuid)> = a
                .authors
                .iter()
                .map(|&(index, _)| (index, synthetic_author(index)))
                .collect();
            let unique: HashSet<uuid::Uuid> = authors.iter().map(|&(_, u)| u).collect();
            if unique.len() != authors.len() {
                return refuse("calibration page whose authors cannot all get their own id");
            }
            let view = BlockView::AuthorIds(AuthorIds { authors });
            out.extend(encode_block(&view, h.kind, h.min_version, h.cur_version)?);
        } else {
            out.extend_from_slice(&h.len.to_le_bytes());
            out.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
            out.extend_from_slice(b.raw());
        }
    }
    if RmFile::parse(&out)?.encode() != out {
        return refuse("calibration page that does not re-encode to itself");
    }
    Ok(out)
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
    fn tablet_layer_names_are_recognised() {
        for ok in ["", "Layer 1", "Layer 12", "Layer 999"] {
            assert!(is_tablet_label(ok), "{ok}");
        }
        for bad in [
            "Layer",
            "Layer ",
            "Layer 1000",
            "Layer 1a",
            "layer 1",
            "Notes",
            "Layer 5551234",
        ] {
            assert!(!is_tablet_label(bad), "{bad}");
        }
    }

    #[test]
    fn synthetic_authors_follow_contract_c0() {
        assert_eq!(
            synthetic_author(1).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000000a"
        );
        assert_eq!(
            synthetic_author(2).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000000b"
        );
        assert_eq!(
            synthetic_author(3).to_string(),
            "5a5a5a5a-0000-4000-8000-000000000003"
        );
        assert_eq!(
            synthetic_author(0xffff).to_string(),
            "5a5a5a5a-0000-4000-8000-00000000ffff"
        );
        assert_eq!(
            synthetic_author(10),
            synthetic_author(1),
            "why scrub_rm checks for collisions"
        );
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
