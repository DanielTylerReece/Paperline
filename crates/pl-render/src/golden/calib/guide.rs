// SPDX-License-Identifier: AGPL-3.0-or-later
//! The calibration guide (spec §8.5 calibration plan; open decision 3 (a) of the M1 list): its
//! boxes and pages. Published at `crate::golden::calib`. Task C11b.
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

use pl_format::template::TemplatePrim;

use super::note_page_with;
use crate::export::ExportPage;
use crate::geom::{NOTE_W, Rect};
use crate::vector::{FontFace, TextLine};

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
    /// Erasing across strokes drawn first with the ballpoint (the eraser pages).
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

/// The ballpoint's columns: no pressure ramp (Task C11b review round 2, R2). The score cannot
/// see the ballpoint's pressure response even at 0.5× and 2× (`w_pressure` 0.92 against the
/// true model's 0.95 a quarter pixel off), so a ramp would cost a column and tell the fit
/// nothing; `w_pressure` and `i_pressure` stay frozen, gross-checked on the other passes.
const UNRAMPED: [Pass; 3] = [Pass::SlowLines, Pass::FastLines, Pass::Circles];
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
    (15, "Ballpoint", &UNRAMPED),
    (17, "Fineliner", &BASIC),
    (16, "Marker", &TILTED),
    (14, "Pencil", &TILTED),
    (13, "Mechanical pencil", &BASIC),
    (12, "Paintbrush", &TILTED),
    (21, "Calligraphy", &TILTED),
    (18, "Highlighter", &OVERLAPPING),
    (23, "Shader", &OVERLAPPING),
];

/// The last two guide pages, one per eraser, each a single column of `Pass::Erase` boxes. Each
/// eraser has a page of its own (Task C11b review round 2): on a shared page the crops of one
/// would reach the other's strokes, and the fit leaves such crops out.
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
/// highlighter 18, shader 23), then a page for the eraser (6) and one for the erase area (8). Rows
/// are the width presets 1 to 3; columns are the passes that apply to the pen: slow lines, fast
/// lines, circles for every pen, a pressure ramp for every pen but the ballpoint (whose pressure
/// response the score cannot measure), a tilt sweep for pencil, marker, paintbrush and
/// calligraphy, overlapping passes for highlighter and shader, erasing on the eraser pages (the
/// erase area's rows are three attempts: it has no width preset). Boxes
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
    for (page, (tool, _)) in (PENS.len() as u32..).zip(ERASERS) {
        for (row, preset) in (1_u8..=3).enumerate() {
            boxes.push(GuideBox {
                page,
                tool,
                preset,
                pass: Pass::Erase,
                rect: cell(row, 0),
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
    let titles = PENS
        .iter()
        .map(|&(_, name, _)| name)
        .chain(ERASERS.map(|(_, name)| name));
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
