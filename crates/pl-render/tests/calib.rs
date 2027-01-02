// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C11b: the calibration harness, proven on synthetic "device" rasters made with perturbed
//! pen parameters (spec §8.5; settles the harness side of R4 §7 spike #6).
//!
//! Everything is synthetic: pages from `pl_format::fixtures`, "device" rasters rendered by
//! Paperline itself with known parameters, made-up author ids and layer names.

#[path = "support/calib_tools.rs"]
mod calib_tools;

use std::path::Path;

use pl_format::fixtures;
use pl_format::ids::FormatError;
use pl_format::rm::blocks::{BlockView, Line, encode_block};
use pl_format::rm::file::RmFile;
use pl_render::error::RenderError;
use pl_render::export::{RgbaImage, render_page_cpu};
use pl_render::geom::Rect;
use pl_render::golden::calib::{
    CalibPage, Crop, FitReport, FrozenGate, GuideBox, Pass, crop_image, crops, fit_pen,
    guide_layout, guide_pages, note_page, scrub_rm,
};
use pl_render::pens::PenRegistry;
use pl_render::vector::FontSet;

/// The bundled pen file (calibrations rewrite it): only the version tests use it.
const DEFAULT_TOML: &str = include_str!("../pen-models.toml");

/// rmc's starting values, pinned (never calibrated): the fits, scores and thresholds are proven
/// from it, so a calibration of the bundled file breaks none of these tests. Version 1.
const RMC_TOML: &str = include_str!("data/pen-models-rmc.toml");

fn device(rm: &[u8], toml: &str) -> RgbaImage {
    let pens = PenRegistry::from_toml(toml).unwrap();
    let page = note_page(rm);
    render_page_cpu(&page, &pens, &FontSet::default(), None, 1404).unwrap()
}

#[test]
fn the_guide_has_a_page_per_pen_and_boxes_inside_the_page() {
    let boxes = guide_layout();
    let pages: std::collections::BTreeSet<u32> = boxes.iter().map(|b| b.page).collect();
    // Review round 2 (R3): each eraser has its own page, so eleven, not the brief's ten.
    assert_eq!(pages.len(), 11, "nine pens and a page for each eraser");
    assert!(boxes.iter().all(|b| b.rect.x >= -702.0 + 60.0 - 1e-3
        && b.rect.x + b.rect.w <= 702.0 - 60.0 + 1e-3
        && b.rect.y >= 60.0
        && b.rect.y + b.rect.h <= 1872.0 - 60.0));
    assert!(
        boxes
            .iter()
            .any(|b| b.tool == 18 && b.pass == Pass::Overlap)
    );
    assert!(
        !boxes
            .iter()
            .any(|b| b.tool == 15 && b.pass == Pass::TiltSweep),
        "no tilt sweep for ballpoint"
    );
    assert!(
        boxes
            .iter()
            .any(|b| b.tool == 15 && b.pass == Pass::PressureRamp),
        "a pressure ramp for the ballpoint too (review round 3)"
    );
    assert_eq!(guide_pages().len(), 11);
}

#[test]
fn the_guide_rows_are_presets_and_its_columns_the_passes_of_each_pen() {
    use Pass::{Circles, Erase, FastLines, Overlap, PressureRamp, SlowLines, TiltSweep};
    let boxes = guide_layout();
    let pens: [(u32, &[Pass]); 9] = [
        (15, &[SlowLines, FastLines, PressureRamp, Circles]),
        (17, &[SlowLines, FastLines, PressureRamp, Circles]),
        (
            16,
            &[SlowLines, FastLines, PressureRamp, TiltSweep, Circles],
        ),
        (
            14,
            &[SlowLines, FastLines, PressureRamp, TiltSweep, Circles],
        ),
        (13, &[SlowLines, FastLines, PressureRamp, Circles]),
        (
            12,
            &[SlowLines, FastLines, PressureRamp, TiltSweep, Circles],
        ),
        (
            21,
            &[SlowLines, FastLines, PressureRamp, TiltSweep, Circles],
        ),
        (18, &[SlowLines, FastLines, PressureRamp, Circles, Overlap]),
        (23, &[SlowLines, FastLines, PressureRamp, Circles, Overlap]),
    ];
    let mut expected: Vec<(u32, u32, u8, Pass)> = Vec::new();
    for (page, (tool, passes)) in (0_u32..).zip(pens) {
        for preset in 1..=3 {
            for pass in passes {
                expected.push((page, tool, preset, *pass));
            }
        }
    }
    for (page, tool) in [(9, 6), (10, 8)] {
        for preset in 1..=3 {
            expected.push((page, tool, preset, Erase));
        }
    }
    let mut got: Vec<(u32, u32, u8, Pass)> = boxes
        .iter()
        .map(|b| (b.page, b.tool, b.preset, b.pass))
        .collect();
    let key = |t: &(u32, u32, u8, Pass)| (t.0, t.2, t.1, t.3 as u8);
    got.sort_by_key(key);
    expected.sort_by_key(key);
    assert_eq!(got, expected);
    // 200 × 450 boxes, 10-unit gutters: row = preset, column = the pass's place on its page.
    for b in &boxes {
        assert_eq!((b.rect.w, b.rect.h), (200.0, 450.0), "{b:?}");
        let row = boxes
            .iter()
            .filter(|o| o.page == b.page && o.preset == b.preset)
            .filter(|o| o.rect.x < b.rect.x)
            .count();
        assert!(
            (b.rect.x - (-642.0 + 210.0 * row as f32)).abs() < 1e-3,
            "{b:?}"
        );
        let first = boxes
            .iter()
            .find(|o| o.page == b.page && o.preset == 1)
            .unwrap();
        let below = b.rect.y - first.rect.y;
        assert!(
            (below - f32::from(b.preset - 1) * (450.0 + 10.0 + LABEL_BAND)).abs() < 1e-3,
            "{b:?}"
        );
    }
}

/// Room above each box for its three label lines (see `guide_layout`).
const LABEL_BAND: f32 = 96.0;

#[test]
fn guide_pages_draw_every_box_in_grey_with_its_label_above_it() {
    let boxes = guide_layout();
    let pages = guide_pages();
    let names = [
        "Ballpoint",
        "Fineliner",
        "Marker",
        "Pencil",
        "Mechanical pencil",
        "Paintbrush",
        "Calligraphy",
        "Highlighter",
        "Shader",
        "Eraser",
        "Erase area",
    ];
    for (p, page) in pages.iter().enumerate() {
        assert_eq!(page.desc.number as usize, p + 1);
        assert_eq!(
            (page.desc.geometry.width_pt, page.desc.geometry.height_pt),
            (
                note_page(&[]).desc.geometry.width_pt,
                note_page(&[]).desc.geometry.height_pt
            ),
            "a note page"
        );
        assert!(page.rm_bytes.is_none(), "the guide has no ink");
        let title = &page.text[0];
        assert_eq!(
            title.text,
            format!("Paperline pen calibration · {}", names[p])
        );
        let mine: Vec<&GuideBox> = boxes.iter().filter(|b| b.page as usize == p).collect();
        let prims = page.template.as_ref().unwrap();
        assert_eq!(prims.len(), mine.len(), "one rectangle per box");
        for b in &mine {
            assert!(
                prims.iter().any(|prim| *prim
                    == pl_format::template::TemplatePrim::Rect {
                        x: f64::from(b.rect.x + 702.0),
                        y: f64::from(b.rect.y),
                        w: 200.0,
                        h: 450.0,
                        stroke: Some((1.5, 0x9A9A_9AFF)),
                        fill: None,
                    }),
                "{b:?}"
            );
            // Three 24 px lines above the box, inside its column: pen, preset, pass.
            let label: Vec<&str> = page
                .text
                .iter()
                .filter(|t| {
                    t.x == b.rect.x
                        && t.baseline_y < b.rect.y
                        && t.baseline_y > b.rect.y - LABEL_BAND
                })
                .map(|t| {
                    assert_eq!(t.size_px, 24.0);
                    assert_eq!(t.font, pl_render::vector::FontFace::PlexRegular);
                    t.text.as_str()
                })
                .collect();
            let pen = if b.tool == 8 { "Erase area" } else { names[p] };
            let preset = if b.tool == 8 {
                "no preset".to_owned()
            } else {
                format!("preset {}", b.preset)
            };
            assert_eq!(label, [pen, preset.as_str(), &b.pass.to_string()], "{b:?}");
        }
        assert_eq!(page.text.len(), 1 + 3 * mine.len());
    }
    assert_eq!(Pass::PressureRamp.to_string(), "pressure ramp");
    assert_eq!(Pass::TiltSweep.to_string(), "tilt sweep");
    // The first page renders exactly, with grey box outlines.
    let img = render_page_cpu(
        &pages[0],
        &PenRegistry::builtin(),
        &FontSet::default(),
        None,
        1404,
    )
    .unwrap();
    assert!(!img.approximated);
    let b = boxes[0].rect;
    let px = |x: f32, y: f32| {
        let i = ((y as usize) * 1404 + (x + 702.0) as usize) * 4;
        [img.data[i], img.data[i + 1], img.data[i + 2]]
    };
    let left_edge = px(b.x, b.y + 200.0);
    assert!(
        left_edge[0] < 230 && left_edge[0] == left_edge[2],
        "{left_edge:?}"
    );
    assert_eq!(
        px(b.x + 100.0, b.y + 200.0),
        [255, 255, 255],
        "inside is paper"
    );
}

#[test]
fn crops_without_a_guide_group_by_tool_and_thickness() {
    let rm = fixtures::pen_matrix_page(2);
    let c = crops(&rm, None).unwrap();
    assert!(
        c.len() >= 9,
        "at least one crop per pen in the matrix: {}",
        c.len()
    );
    assert!(c.iter().all(|c| c.rect.w > 16.0 && c.rect.h > 16.0));
}

/// The page's live lines, in file order.
fn lines(rm: &[u8]) -> Vec<Line> {
    let file = RmFile::parse(rm).unwrap();
    file.blocks()
        .iter()
        .filter_map(|b| match b.view() {
            Some(BlockView::Line(item)) => item.line.clone(),
            _ => None,
        })
        .collect()
}

/// `rm` with each block's view passed through `edit` and re-encoded when `edit` changes it; other
/// blocks copied byte for byte.
fn rewrite(rm: &[u8], mut edit: impl FnMut(&mut BlockView) -> bool) -> Vec<u8> {
    let file = RmFile::parse(rm).unwrap();
    let mut out = rm[..43].to_vec();
    for b in file.blocks() {
        let h = b.header();
        let mut view = match b.view() {
            Some(BlockView::AuthorIds(a)) => Some(BlockView::AuthorIds(a.clone())),
            Some(BlockView::Line(l)) => Some(BlockView::Line(l.clone())),
            Some(BlockView::TreeNode(t)) => Some(BlockView::TreeNode(t.clone())),
            _ => None,
        };
        if let Some(v) = view.as_mut()
            && edit(v)
        {
            out.extend(encode_block(v, h.kind, h.min_version, h.cur_version).unwrap());
        } else {
            out.extend(h.len.to_le_bytes());
            out.extend([0, h.min_version, h.cur_version, h.kind]);
            out.extend(b.raw());
        }
    }
    out
}

/// `rm` with stroke `k` (in file order) moved by `shift(k, line)`.
fn move_lines(rm: &[u8], mut shift: impl FnMut(usize, &Line) -> (f32, f32)) -> Vec<u8> {
    let mut k = 0;
    rewrite(rm, |v| match v {
        BlockView::Line(item) => match item.line.as_mut() {
            Some(line) => {
                let (dx, dy) = shift(k, line);
                k += 1;
                for p in &mut line.points {
                    p.x += dx;
                    p.y += dy;
                }
                true
            }
            None => false,
        },
        _ => false,
    })
}

/// The centre of `line`'s points' box.
fn centre(line: &Line) -> (f32, f32) {
    let xs = line.points.iter().map(|p| p.x);
    let ys = line.points.iter().map(|p| p.y);
    let (x0, x1) = (
        xs.clone().fold(f32::MAX, f32::min),
        xs.fold(f32::MIN, f32::max),
    );
    let (y0, y1) = (
        ys.clone().fold(f32::MAX, f32::min),
        ys.fold(f32::MIN, f32::max),
    );
    ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
}

fn contains(outer: Rect, inner: Rect) -> bool {
    outer.x <= inner.x + 1e-3
        && outer.y <= inner.y + 1e-3
        && outer.x + outer.w + 1e-3 >= inner.x + inner.w
        && outer.y + outer.h + 1e-3 >= inner.y + inner.h
}

#[test]
fn crops_with_a_guide_hold_the_strokes_of_each_box() {
    let page0: Vec<GuideBox> = guide_layout().into_iter().filter(|b| b.page == 0).collect();
    assert_eq!(page0.len(), 12, "ballpoint: four passes × three presets");
    // Thirteen 30-point ballpoint strokes: stroke k is centred in box k, the last one in no box.
    let rm = fixtures::pen_page(7, 15, 13, 30);
    let moved = move_lines(&rm, |k, line| {
        let (cx, cy) = centre(line);
        let target = page0.get(k).map_or((660.0, 1840.0), |b| {
            (b.rect.x + b.rect.w / 2.0, b.rect.y + b.rect.h / 2.0)
        });
        (target.0 - cx, target.1 - cy)
    });
    let strokes = lines(&moved);
    let c = crops(&moved, Some(&page0)).unwrap();
    assert_eq!(
        c.len(),
        12,
        "one crop per box with strokes; the stray stroke has none"
    );
    for (b, line) in page0.iter().zip(&strokes) {
        let crop = c
            .iter()
            .find(|c| {
                contains(
                    Rect {
                        x: b.rect.x - 30.0,
                        y: b.rect.y - 30.0,
                        w: 260.0,
                        h: 510.0,
                    },
                    c.rect,
                )
            })
            .unwrap_or_else(|| panic!("a crop for {b:?}"));
        assert_eq!(crop.tool, 15);
        let (x0, x1) = line
            .points
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, z), p| (a.min(p.x), z.max(p.x)));
        let (y0, y1) = line
            .points
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, z), p| (a.min(p.y), z.max(p.y)));
        let points = Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        };
        assert!(contains(crop.rect, points), "the crop holds its stroke");
        // Padded by 8 plus half the stroke's widest point (a ballpoint is under 20 units wide).
        assert!(
            crop.rect.x <= x0 - 8.0 && crop.rect.x >= x0 - 18.0,
            "{crop:?} {points:?}"
        );
        assert!(
            crop.rect.y <= y0 - 8.0 && crop.rect.y >= y0 - 18.0,
            "{crop:?} {points:?}"
        );
    }
    // Crops come in reading order: by top, then left.
    assert!(
        c.windows(2)
            .all(|w| (w[0].rect.y, w[0].rect.x) <= (w[1].rect.y, w[1].rect.x))
    );
    // Without the guide the thirteen strokes are one group: one tool, one thickness.
    let all = crops(&moved, None).unwrap();
    assert_eq!(all.len(), 1);
    assert!(c.iter().all(|c| contains(all[0].rect, c.rect)));
}

#[test]
fn crops_are_clamped_to_the_page_and_a_crop_off_the_page_is_dropped() {
    let rm = fixtures::pen_page(8, 17, 1, 10);
    let corner = move_lines(&rm, |_, line| {
        let (x0, y0) = line
            .points
            .iter()
            .fold((f32::MAX, f32::MAX), |(a, b), p| (a.min(p.x), b.min(p.y)));
        (-702.0 - x0, -y0)
    });
    let c = crops(&corner, None).unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!((c[0].rect.x, c[0].rect.y), (-702.0, 0.0), "{:?}", c[0]);
    assert!(c[0].rect.w > 8.0 && c[0].rect.h > 8.0);
    let off = move_lines(&rm, |_, _| (-5000.0, 0.0));
    assert_eq!(crops(&off, None).unwrap(), Vec::<Crop>::new());
    // A page without strokes has no crops; bytes that are not a page are an error.
    assert!(
        crops(&fixtures::pen_page(8, 17, 0, 10), None)
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        crops(b"not an rm file", None),
        Err(RenderError::Format(_))
    ));
    // Strokes of other widths or pens are separate crops: the same stroke at thickness 3 and
    // with the marker makes three groups.
    let mut k = 0;
    let three = rewrite(&fixtures::pen_page(8, 17, 3, 10), |v| match v {
        BlockView::Line(item) => {
            let line = item.line.as_mut().unwrap();
            match k {
                1 => line.thickness_scale = 3.0,
                2 => line.tool = 16,
                _ => {}
            }
            k += 1;
            true
        }
        _ => false,
    });
    let tools: Vec<u32> = crops(&three, None)
        .unwrap()
        .iter()
        .map(|c| c.tool)
        .collect();
    assert_eq!(tools.len(), 3, "{tools:?}");
    assert_eq!(tools.iter().filter(|&&t| t == 17).count(), 2);
}

fn white(width: u32, height: u32) -> RgbaImage {
    RgbaImage {
        width,
        height,
        data: vec![255; (width * height * 4) as usize],
        approximated: false,
    }
}

#[test]
fn crop_image_cuts_page_units_at_one_pixel_per_unit() {
    let mut img = white(1404, 1872);
    let at = |x: u32, y: u32| ((y * 1404 + x) * 4) as usize;
    img.data[at(712, 20)..at(712, 20) + 4].copy_from_slice(&[200, 10, 20, 255]);
    let c = crop_image(
        &img,
        Rect {
            x: 0.0,
            y: 10.0,
            w: 20.0,
            h: 20.0,
        },
        1404.0,
    );
    assert_eq!((c.width, c.height, c.approximated), (20, 20, false));
    let i = ((10 * 20 + 10) * 4) as usize;
    assert_eq!(
        &c.data[i..i + 4],
        &[200, 10, 20, 255],
        "page unit (10, 20) is pixel (712, 20)"
    );
    // Fractional edges widen to whole pixels.
    let c = crop_image(
        &img,
        Rect {
            x: -0.5,
            y: 9.5,
            w: 20.0,
            h: 20.0,
        },
        1404.0,
    );
    assert_eq!((c.width, c.height), (21, 21));
    // Clamped to the raster; nothing left gives an empty image.
    let c = crop_image(
        &img,
        Rect {
            x: -800.0,
            y: -50.0,
            w: 200.0,
            h: 100.0,
        },
        1404.0,
    );
    assert_eq!((c.width, c.height), (102, 50));
    let c = crop_image(
        &img,
        Rect {
            x: 900.0,
            y: 0.0,
            w: 50.0,
            h: 50.0,
        },
        1404.0,
    );
    assert_eq!((c.width, c.height, c.data.len()), (0, 0, 0));
    // A malformed raster gives an empty image, never a panic.
    let mut bad = white(10, 10);
    bad.data.truncate(7);
    let c = crop_image(
        &bad,
        Rect {
            x: -5.0,
            y: 0.0,
            w: 5.0,
            h: 5.0,
        },
        10.0,
    );
    assert_eq!((c.width, c.height, c.data.len()), (0, 0, 0));
    // A crop of an inexact render stays inexact.
    let mut approx = white(10, 10);
    approx.approximated = true;
    assert!(
        crop_image(
            &approx,
            Rect {
                x: -5.0,
                y: 0.0,
                w: 5.0,
                h: 5.0
            },
            10.0
        )
        .approximated
    );
}

/// The same page with author 1 replaced by `who` (a stand-in for a real device author).
fn with_author(rm: &[u8], who: uuid::Uuid) -> Vec<u8> {
    with_authors(rm, &[(1, who), (2, fixed(0xb))])
}

/// The same page with the author table `authors`.
fn with_authors(rm: &[u8], authors: &[(u16, uuid::Uuid)]) -> Vec<u8> {
    rewrite(rm, |v| match v {
        BlockView::AuthorIds(a) => {
            a.authors = authors.to_vec();
            true
        }
        _ => false,
    })
}

/// `5a5a5a5a-0000-4000-8000-<n as 12 hex digits>`, the synthetic identities.
fn fixed(n: u64) -> uuid::Uuid {
    uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_000000000000 | u128::from(n))
}

fn authors_of(rm: &[u8]) -> Vec<(u16, uuid::Uuid)> {
    RmFile::parse(rm)
        .unwrap()
        .blocks()
        .iter()
        .filter_map(|b| match b.view() {
            Some(BlockView::AuthorIds(a)) => Some(a.authors.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn scrubbing_replaces_authors_and_refuses_typed_text() {
    let rm = with_author(
        &fixtures::pen_matrix_page(3),
        uuid::Uuid::from_u128(0x0123_4567_89ab_4cde_8f01_2345_6789_abcd),
    );
    assert!(
        !rm.windows(16).any(|w| w
            == uuid::Uuid::parse_str("5a5a5a5a-0000-4000-8000-00000000000a")
                .unwrap()
                .as_bytes()),
        "author 1 is foreign before scrubbing"
    );
    let clean = scrub_rm(&rm).unwrap();
    let file = RmFile::parse(&clean).unwrap();
    let authors: Vec<uuid::Uuid> = authors_of(&clean).into_iter().map(|(_, u)| u).collect();
    assert_eq!(
        authors.first().map(|u| u.to_string()),
        Some("5a5a5a5a-0000-4000-8000-00000000000a".to_owned())
    );
    assert_eq!(
        file.scene().unwrap().layers().len(),
        RmFile::parse(&rm).unwrap().scene().unwrap().layers().len(),
        "strokes untouched"
    );
    assert!(
        scrub_rm(&fixtures::typed_text_page(1)).is_err(),
        "typed text is not a calibration stroke"
    );
}

#[test]
fn scrubbing_keeps_every_other_block_byte_for_byte_and_is_idempotent() {
    let foreign = uuid::Uuid::from_u128(0x0f0f_0f0f_1111_4222_8333_4444_5555_6666);
    let rm = with_author(&fixtures::pen_page(4, 15, 6, 20), foreign);
    let clean = scrub_rm(&rm).unwrap();
    assert!(
        !clean.windows(16).any(|w| w == foreign.as_bytes()),
        "no foreign id survives"
    );
    let (before, after) = (RmFile::parse(&rm).unwrap(), RmFile::parse(&clean).unwrap());
    assert_eq!(before.blocks().len(), after.blocks().len());
    for (a, b) in before.blocks().iter().zip(after.blocks()) {
        assert_eq!(a.header().kind, b.header().kind);
        // The fixture is built from views, so its blocks re-encode to themselves; only the
        // author table and the page statistics change.
        if !matches!(
            a.view(),
            Some(BlockView::AuthorIds(_) | BlockView::PageInfo(_))
        ) {
            assert_eq!(a.raw(), b.raw(), "block {:#x} unchanged", a.header().kind);
        }
    }
    assert_eq!(lines(&clean), lines(&rm), "every stroke kept");
    assert_eq!(
        scrub_rm(&clean).unwrap(),
        clean,
        "scrubbing twice changes nothing"
    );
    let synthetic = fixtures::pen_page(4, 15, 6, 20);
    assert_eq!(
        authors_of(&scrub_rm(&synthetic).unwrap()),
        authors_of(&synthetic),
        "fixtures already carry C0's ids"
    );
}

/// The page statistics of `rm`.
fn page_info(rm: &[u8]) -> pl_format::rm::blocks::PageInfo {
    RmFile::parse(rm)
        .unwrap()
        .blocks()
        .iter()
        .find_map(|b| match b.view() {
            Some(BlockView::PageInfo(p)) => Some(p.clone()),
            _ => None,
        })
        .unwrap()
}

/// `rm` with `extra` appended to the payload of every block of type `kind`.
fn with_extra(rm: &[u8], kind: u8, extra: &[u8]) -> Vec<u8> {
    let file = RmFile::parse(rm).unwrap();
    let mut out = rm[..43].to_vec();
    for b in file.blocks() {
        let h = b.header();
        let mut payload = b.raw().to_vec();
        if h.kind == kind {
            payload.extend_from_slice(extra);
        }
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend([0, h.min_version, h.cur_version, h.kind]);
        out.extend(payload);
    }
    out
}

#[test]
fn scrubbing_drops_fields_it_does_not_model_and_zeroes_the_page_statistics() {
    // Review fix 3: a field no view models is committed unread unless the block is rebuilt from
    // its view. A sub-block field (tag `index << 4 | 0xC`, length, bytes) holding a marker is
    // added to the scene info (field 6, as 3.27 writes), to every stroke (an envelope field 7)
    // and to every tree node (field 5).
    let marker = b"SYNTHETIC-UNREAD-FIELD";
    let field = |index: u8| {
        let mut f = vec![index << 4 | 0xC];
        f.extend((marker.len() as u32).to_le_bytes());
        f.extend_from_slice(marker);
        f
    };
    let base = with_author(
        &fixtures::pen_page(4, 15, 6, 20),
        uuid::Uuid::from_u128(0x0f0f),
    );
    let mut rm = with_extra(&base, 0x0d, &field(6));
    rm = with_extra(&rm, 0x05, &field(7));
    rm = with_extra(&rm, 0x02, &field(5));
    // The premise: the views still parse, the fields are in the bytes, the statistics are not 0.
    assert_eq!(lines(&rm), lines(&base));
    let count = |bytes: &[u8]| bytes.windows(marker.len()).filter(|w| w == marker).count();
    assert!(count(&rm) >= 8, "{}", count(&rm));
    assert_ne!(page_info(&rm).loads_count, 0);
    let clean = scrub_rm(&rm).unwrap();
    assert_eq!(count(&clean), 0, "every unmodelled field is dropped");
    assert_eq!(lines(&clean), lines(&base), "every stroke kept");
    let p = page_info(&clean);
    assert_eq!(
        (
            p.loads_count,
            p.merges_count,
            p.text_chars_count,
            p.text_lines_count
        ),
        (0, 0, 0, 0)
    );
    assert!(p.type_folio_use_count.is_none_or(|n| n == 0));
    assert_eq!(scrub_rm(&clean).unwrap(), clean, "idempotent");
    assert_eq!(
        scrub_rm(&clean).unwrap(),
        scrub_rm(&base).unwrap(),
        "the same page as without the fields"
    );
}
#[test]
fn scrubbing_maps_every_author_index_and_refuses_a_table_it_would_collide() {
    let foreign = |n: u128| uuid::Uuid::from_u128(0x7777_0000_0000_4000_8000_0000_0000_0000 | n);
    let rm = with_authors(
        &fixtures::pen_page(5, 17, 2, 10),
        &[
            (1, foreign(1)),
            (2, foreign(2)),
            (3, foreign(3)),
            (0x1234, foreign(4)),
            (0, foreign(5)),
        ],
    );
    let clean = scrub_rm(&rm).unwrap();
    assert_eq!(
        authors_of(&clean),
        vec![
            (1, fixed(0xa)),
            (2, fixed(0xb)),
            (3, fixed(0x3)),
            (0x1234, fixed(0x1234)),
            (0, fixed(0))
        ]
    );
    // Index 10 would become AUTHOR_A, which index 1 already is: refused, never two authors in one.
    let colliding = with_authors(
        &fixtures::pen_page(5, 17, 2, 10),
        &[(1, foreign(1)), (10, foreign(2))],
    );
    assert!(matches!(
        scrub_rm(&colliding),
        Err(RenderError::Format(FormatError::Unsupported(_)))
    ));
}

#[test]
fn scrubbing_refuses_images_highlights_unreadable_blocks_and_renamed_layers() {
    let unsupported = |rm: &[u8]| {
        matches!(
            scrub_rm(rm),
            Err(RenderError::Format(FormatError::Unsupported(_)))
        )
    };
    assert!(unsupported(&fixtures::image_page(5)), "images");
    let annotated = fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 1, &[0])
        .files
        .into_iter()
        .find(|(n, _)| n.ends_with(".rm"))
        .unwrap()
        .1;
    assert!(
        unsupported(&annotated),
        "a glyph highlight holds document text"
    );
    let mut unknown = fixtures::pen_page(6, 15, 2, 10);
    unknown.extend([1, 0, 0, 0, 0, 1, 1, 0x30, 0]);
    assert!(unknown.len() > 9 && RmFile::parse(&unknown).is_ok());
    assert!(unsupported(&unknown), "a block this build cannot read");
    let label = |name: &str| {
        rewrite(&fixtures::pen_page(6, 15, 2, 10), |v| match v {
            BlockView::TreeNode(t) => match t.label.as_mut() {
                Some(l) if l.value == "Layer 1" => {
                    l.value = name.to_owned();
                    true
                }
                _ => false,
            },
            _ => false,
        })
    };
    assert!(
        unsupported(&label("Synthetic private name")),
        "a layer name is user text"
    );
    assert!(
        scrub_rm(&label("Layer 2")).is_ok(),
        "the tablet's own layer names are kept"
    );
    assert!(matches!(
        scrub_rm(b"not an rm"),
        Err(RenderError::Format(_))
    ));
}

#[test]
fn fit_pen_refuses_what_it_cannot_fit() {
    let page = |seed: u64, tool: u32| CalibPage {
        rm: fixtures::pen_page(seed, tool, 2, 10),
        device: white(1404, 1872),
    };
    let two = [page(1, 17), page(2, 17)];
    assert!(matches!(
        fit_pen("not toml [", 17, &two, 10),
        Err(RenderError::BadPenFile(_))
    ));
    match fit_pen(RMC_TOML, 9, &two, 10) {
        Err(RenderError::BadPenFile(m)) => assert!(m.contains("tool 9"), "{m}"),
        other => panic!("tool 9 is not a pen: {:?}", other.map(|r| r.1)),
    }
    let refusal = |pages: &[CalibPage]| match fit_pen(RMC_TOML, 17, pages, 10) {
        Err(RenderError::Calibration(m)) => m,
        other => panic!(
            "expected a calibration refusal, got {:?}",
            other.map(|r| r.1)
        ),
    };
    let none = refusal(&[]);
    assert!(
        none.starts_with("tool 17: 0 usable crop(s) of the pen, 2 needed")
            && none.contains("0 crop(s) were left out because other pens' strokes reach them"),
        "{none}"
    );
    assert!(
        refusal(&[page(1, 17)]).contains("1 usable crop(s) of the pen, 2 needed"),
        "one crop leaves nothing to hold out"
    );
    assert!(
        refusal(&[page(1, 15), page(2, 15)]).contains("0 usable crop(s)"),
        "no fineliner strokes"
    );
    // Review round 2 (R3): a fineliner page with a ballpoint stroke over it loses that crop, and
    // the refusal says so.
    let base = retooled(&fixtures::pen_page(3, 17, 3, 10), |k| {
        (k == 0).then_some(15)
    });
    let target = centre(&lines(&base)[1]);
    let mixed = move_lines(&base, |k, line| {
        let c = centre(line);
        if k == 0 {
            (target.0 - c.0, target.1 - c.1)
        } else {
            (0.0, 0.0)
        }
    });
    let one_left = refusal(&[
        page(1, 17),
        CalibPage {
            rm: mixed,
            device: white(1404, 1872),
        },
    ]);
    assert!(
        one_left.contains("1 usable crop(s)") && one_left.contains("1 crop(s) were left out"),
        "{one_left}"
    );
    let mut small = two.clone();
    small[1].device = white(702, 936);
    let size = refusal(&small);
    assert!(
        size.contains("page 2: the device raster is 702 × 936"),
        "{size}"
    );
}

#[test]
fn a_fitted_file_always_has_a_new_version() {
    // Thumbnails are keyed on `PenRegistry::version` (CA49): a calibrated file must never keep the
    // version of the file it came from. Erase area has no parameters, so this fit renders only
    // its measurements (cheap in a debug build) and must still raise the version.
    let pages = calib_pages(8, 20, DEFAULT_TOML);
    let (fitted, report) = fit_pen(DEFAULT_TOML, 8, &pages, 50).unwrap();
    assert_eq!(report.evaluations, 0, "nothing to search");
    assert_eq!(
        (report.before, report.grid, report.after, report.held_out),
        (1.0, 1.0, 1.0, 1.0)
    );
    assert!(report.passed);
    let version = PenRegistry::builtin().version();
    let registry = PenRegistry::from_toml(&fitted).unwrap();
    assert_eq!(registry.version(), version + 1);
    assert_eq!(
        fitted.replacen(
            &format!("version = {}\n", version + 1),
            &format!("version = {version}\n"),
            1
        ),
        DEFAULT_TOML,
        "only the version changed, and the file keeps its layout"
    );
}

/// Guide page `page` (9: the eraser, 10: the erase area) drawn as the checklist asks (review
/// round 2, R3): in each of its boxes three ballpoint strokes across it, then the box's tool in
/// three narrow loops crossing them, at the box's preset (the erase area, which has none, at 1).
fn guide_eraser_page(page: u32, seed: u64) -> Vec<u8> {
    let boxes: Vec<GuideBox> = guide_layout()
        .into_iter()
        .filter(|b| b.page == page)
        .collect();
    let n = boxes.len() * 3;
    let base = exercised(&fixtures::pen_page(seed, 15, 2 * n as u32, 40));
    let mut k = 0_usize;
    rewrite(&base, |v| match v {
        BlockView::Line(item) => {
            let line = item.line.as_mut().unwrap();
            let (s, erasing) = (k % n, k >= n);
            let b = boxes[s / 3];
            let last = line.points.len().max(2) - 1;
            for (j, p) in line.points.iter_mut().enumerate() {
                let t = j as f32 / last as f32;
                (p.x, p.y) = if erasing {
                    // A 24-unit-wide loop from top to bottom of the box, one per third of it.
                    let (x0, y0) = (b.rect.x + 40.0 + 50.0 * (s % 3) as f32, b.rect.y + 30.0);
                    let (w, h) = (24.0, b.rect.h - 60.0);
                    let d = t * 2.0 * (w + h);
                    if d < h {
                        (x0, y0 + d)
                    } else if d < h + w {
                        (x0 + d - h, y0 + h)
                    } else if d < 2.0 * h + w {
                        (x0 + w, y0 + h - (d - h - w))
                    } else {
                        (x0 + w - (d - 2.0 * h - w), y0)
                    }
                } else {
                    (
                        b.rect.x + 20.0 + 160.0 * t,
                        b.rect.y + 75.0 + 150.0 * (s % 3) as f32 + 12.0 * (t * 6.3).sin(),
                    )
                };
            }
            if erasing {
                line.tool = b.tool;
                line.thickness_scale = if b.tool == 8 {
                    1.0
                } else {
                    f64::from(b.preset)
                };
            }
            k += 1;
            true
        }
        _ => false,
    })
}

#[test]
fn each_eraser_keeps_its_crops_on_its_own_guide_page() {
    // Review round 2 (R3): drawn as the guide lays them out, each eraser on its own page keeps
    // every crop (the ballpoint strokes it crosses are allowed in an eraser's crop) and is
    // measured; the ballpoint, whose crops there all hold eraser strokes, keeps none of them.
    for (page, tool) in [(9, 6), (10, 8)] {
        let rm = guide_eraser_page(page, 30 + u64::from(page));
        let pages = [CalibPage {
            device: device(&rm, RMC_TOML),
            rm: rm.clone(),
        }];
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &pages).unwrap();
        assert!(r.passed && r.held_out == 1.0, "tool {tool}: {r:?}");
        match pl_render::golden::calib::score_pen(RMC_TOML, 15, &pages) {
            Err(RenderError::Calibration(m)) => assert!(
                m.contains("0 usable crop(s)") && !m.contains(" 0 crop(s) were left out"),
                "{m}"
            ),
            other => panic!("ballpoint on an eraser page: {:?}", other.map(|r| r.passed)),
        }
    }
}

/// `rm` with its strokes made to exercise every pen parameter (Task C11b review fix 1): stroke k
/// takes width preset k % 3 + 1 (`thickness_scale` 1, 2 or 3) and point width fields scaled by
/// (k % 3 + 1) / 2, and along each stroke the pressure ramps over 0..=255 (up on even strokes,
/// down on odd ones), the tilt over 0..=255 and the speed over 0..=200 plus 60 × (k % 4).
fn exercised(rm: &[u8]) -> Vec<u8> {
    let mut k = 0_usize;
    rewrite(rm, |v| match v {
        BlockView::Line(item) => {
            let Some(line) = item.line.as_mut() else {
                return false;
            };
            let preset = k % 3 + 1;
            line.thickness_scale = preset as f64;
            let n = line.points.len().max(2) - 1;
            for (j, p) in line.points.iter_mut().enumerate() {
                let t = j as f32 / n as f32;
                let up = if k.is_multiple_of(2) { t } else { 1.0 - t };
                p.pressure = (255.0 * up).round() as u8;
                p.direction = (255.0 * t).round() as u8;
                p.speed = (200.0 * t).round() as u16 + 60 * (k % 4) as u16;
                p.width = (u32::from(p.width) * preset as u32 / 2).max(1) as u16;
            }
            k += 1;
            true
        }
        _ => false,
    })
}

/// One synthetic calibration page for `tool`, [`exercised`]: twelve 40-point strokes of the pen;
/// for the eraser (6) and the erase area (8), six ballpoint strokes with the eraser drawn along
/// the same paths over them, so its crops show what it leaves of the ink.
fn calib_rm(tool: u32, seed: u64) -> Vec<u8> {
    if tool != 6 && tool != 8 {
        return exercised(&fixtures::pen_page(seed, tool, 12, 40));
    }
    let rm = exercised(&fixtures::pen_page(seed, 15, 12, 40));
    let under = lines(&rm);
    let mut k = 0;
    rewrite(&rm, |v| match v {
        BlockView::Line(item) => {
            let line = item.line.as_mut().unwrap();
            if k >= 6 {
                line.tool = tool;
                line.points = under[k - 6].points.clone();
            }
            k += 1;
            true
        }
        _ => false,
    })
}

/// Two calibration pages for `tool` whose "device" rasters Paperline renders with `toml`.
fn calib_pages(tool: u32, seed: u64, toml: &str) -> Vec<CalibPage> {
    (0..2)
        .map(|i| {
            let rm = calib_rm(tool, seed + i);
            CalibPage {
                device: device(&rm, toml),
                rm,
            }
        })
        .collect()
}

/// `pages` with every stroke drawn in colour code `color` and no ARGB.
fn recoloured(pages: &[CalibPage], color: u32, toml: &str) -> Vec<CalibPage> {
    pages
        .iter()
        .map(|p| {
            let rm = rewrite(&p.rm, |v| match v {
                BlockView::Line(item) => {
                    let line = item.line.as_mut().unwrap();
                    line.color = color;
                    line.argb = None;
                    true
                }
                _ => false,
            });
            CalibPage {
                device: device(&rm, toml),
                rm,
            }
        })
        .collect()
}

/// Every tool the guide calibrates with its `pen-models.toml` table.
const PEN_TABLES: [(u32, &str); 11] = [
    (15, "ballpoint"),
    (17, "fineliner"),
    (16, "marker"),
    (14, "pencil"),
    (13, "mechanical_pencil"),
    (12, "paintbrush"),
    (21, "calligraphy"),
    (18, "highlighter"),
    (23, "shader"),
    (6, "eraser"),
    (8, "erase_area"),
];

/// The numeric keys of `[table]` in `toml`, in file order.
fn parameters(toml: &str, table: &str) -> Vec<String> {
    let doc: toml::Table = toml::from_str(toml).unwrap();
    let section = doc[table].as_table().unwrap();
    // toml::Table is ordered by key; the file order is the text's.
    let text = &toml[toml.find(&format!("[{table}]\n")).unwrap()..];
    let mut keys: Vec<(usize, String)> = section
        .iter()
        .filter(|(_, v)| v.is_float())
        .map(|(k, _)| (text.find(&format!("\n{k} = ")).unwrap(), k.clone()))
        .collect();
    keys.sort();
    keys.into_iter().map(|(_, k)| k).collect()
}

/// `toml` with `key` of `[table]` set to `value`.
fn set(toml: &str, table: &str, key: &str, value: f32) -> String {
    let header = format!("[{table}]\n");
    let start = toml.find(&header).unwrap() + header.len();
    let prefix = format!("{key} = ");
    let at = start
        + toml[start..]
            .find(&format!("\n{prefix}"))
            .map_or(0, |i| i + 1);
    assert!(toml[at..].starts_with(&prefix), "{table}.{key}");
    let end = at + toml[at..].find('\n').unwrap();
    format!("{}{prefix}{value:?}{}", &toml[..at], &toml[end..])
}

/// The value of `key` in `[table]`.
fn value(toml: &str, table: &str, key: &str) -> f32 {
    let doc: toml::Table = toml::from_str(toml).unwrap();
    doc[table][key].as_float().unwrap() as f32
}

/// The perturbed files of `[table] key` for `factors` (each with its label): the value times the
/// factor, or for a value of 0, ± `zero` instead (the smaller factor gives −, the larger +); a
/// file that would be invalid (an opacity or grain over 1) has the value clamped to 1.
fn scaled_files(
    toml: &str,
    table: &str,
    key: &str,
    factors: [f32; 2],
    zero: f32,
) -> Vec<(String, String)> {
    let v = value(toml, table, key);
    let targets = if v == 0.0 {
        [(-zero, format!("−{zero}")), (zero, format!("+{zero}"))]
    } else {
        factors.map(|f| (v * f, format!("×{f}")))
    };
    targets
        .into_iter()
        .map(|(t, label)| {
            let file = set(toml, table, key, t);
            if PenRegistry::from_toml(&file).is_ok() {
                (label, file)
            } else {
                (format!("{label} clamped to 1"), set(toml, table, key, 1.0))
            }
        })
        .collect()
}

/// The two perturbed files of `[table] key` the thresholds are derived from (review fix 1):
/// ×0.75 and ×1.25 (± 0.05 for a 0), clamped to 1 where over 1 is invalid.
fn perturbed(toml: &str, table: &str, key: &str) -> Vec<(String, String)> {
    scaled_files(toml, table, key, [0.75, 1.25], 0.05)
}

/// The gross errors every frozen parameter is checked with (review round 2, R2): ×0.5 and ×2
/// (± 0.05 for a 0), clamped to 1 where over 1 is invalid.
fn grossly(toml: &str, table: &str, key: &str) -> Vec<(String, String)> {
    scaled_files(toml, table, key, [0.5, 2.0], 0.05)
}

/// The gate of `[table] key` in the library's frozen list, `None` when the fit varies it.
fn gate(table: &str, key: &str) -> Option<FrozenGate> {
    pl_render::golden::calib::FROZEN_PARAMETERS
        .iter()
        .find(|(t, k, _)| *t == table && *k == key)
        .map(|(_, _, g)| *g)
}

/// Whether `[table] key` is in the library's frozen list.
fn frozen(table: &str, key: &str) -> bool {
    gate(table, key).is_some()
}

/// The parameters the fit varies although a 25 % error in them is not identifiable (review
/// round 2, R2): their 0.5× and 2× errors are (both score below J − 0.04) and would pass the
/// threshold, so the fit corrects them instead of a gross-error check catching them.
const GROSS_FITTED: [(&str, &str); 6] = [
    ("marker", "tilt"),
    ("pencil", "pressure"),
    ("paintbrush", "l_speed"),
    ("paintbrush", "grain"),
    ("calligraphy", "tilt"),
    ("calligraphy", "smooth"),
];

/// The tool of a pen table (the first of [`PEN_TABLES`] drawing it).
fn tool_of(table: &str) -> u32 {
    PEN_TABLES.iter().find(|(_, t)| *t == table).unwrap().0
}

/// The sub-pixel offset of the rasteriser-jitter reference: the score of the true model against
/// the same page drawn 0.25 px off (right and down), what a perfect model can expect from another
/// rasteriser at its stroke edges (C11a's colour guard took 0.25 px as the jitter SSIM accepts).
const JITTER_PX: f32 = 0.25;

/// How far below the reference J a parameter's perturbation must score to count as
/// identifiable: twice the 0.02 that keeps the threshold (half-way, rounded down to 0.01)
/// clearly between the two.
const IDENTIFIABLE_MARGIN: f64 = 0.04;

/// The library's gross margin (`GROSS_MARGIN` in `golden/calib.rs`, private there; review
/// round 4): a gross-checked change must gain more than this to flag.
const GROSS_MARGIN: f64 = 0.005;

/// How far the weakest detection must clear [`GROSS_MARGIN`], and the pen's highest false alarm
/// sit below it, for a parameter to be gross-checked (review round 4): seed-to-seed detections
/// moved by up to 0.004 between seeds 40 and 70.
const GATE_DELTA: f64 = 0.005;

/// The seeds the reference J is the minimum over (review round 2, R1); the parameter
/// perturbations are measured on the first.
const J_SEEDS: [u64; 3] = [40, 41, 42];

/// `pages` with their devices drawn by the true model `JITTER_PX` off.
fn jittered(pages: &[CalibPage], toml: &str) -> Vec<CalibPage> {
    pages
        .iter()
        .map(|p| CalibPage {
            rm: p.rm.clone(),
            device: shifted_device(&p.rm, toml, JITTER_PX),
        })
        .collect()
}

/// The page `rm` drawn by the true model with an independent grain texture (review round 2,
/// R1): every stroke moved by (+7, +5) units and the raster moved back by (−7, −5) px, so the
/// strokes land on the same pixels while the grain, a function of page coordinates on a lattice
/// of 2 units, is sampled 3.5 × 2.5 cells away: the same strength, an unrelated pattern, as the
/// tablet's own texture is.
fn textured_device(rm: &[u8], toml: &str) -> RgbaImage {
    let moved = move_lines(rm, |_, _| (7.0, 5.0));
    let pens = PenRegistry::from_toml(toml).unwrap();
    let mut page = note_page(&moved);
    let pt_per_px = page.desc.geometry.width_pt / 1404.0;
    page.desc.geometry.to_pdf[4] -= 7.0 * pt_per_px;
    page.desc.geometry.to_pdf[5] -= 5.0 * pt_per_px;
    render_page_cpu(&page, &pens, &FontSet::default(), None, 1404).unwrap()
}

/// `pages` with their devices drawn by the true model with an independent grain texture.
fn textured(pages: &[CalibPage], toml: &str) -> Vec<CalibPage> {
    pages
        .iter()
        .map(|p| CalibPage {
            rm: p.rm.clone(),
            device: textured_device(&p.rm, toml),
        })
        .collect()
}

/// `pages` with their devices drawn as if the erase area erased nothing (its strokes given a
/// tool id that is not a pen): the clearly wrong model the erase area, which has no parameter,
/// is measured against.
fn not_erasing(pages: &[CalibPage], toml: &str) -> Vec<CalibPage> {
    pages
        .iter()
        .map(|p| {
            let drawn = rewrite(&p.rm, |v| match v {
                BlockView::Line(item) => match item.line.as_mut() {
                    Some(line) if line.tool == 8 => {
                        line.tool = 9;
                        true
                    }
                    _ => false,
                },
                _ => false,
            });
            CalibPage {
                rm: p.rm.clone(),
                device: device(&drawn, toml),
            }
        })
        .collect()
}

/// Reproduces the measurements behind the per-pen thresholds and the frozen parameters
/// (`Section::threshold`, `FROZEN_PARAMETERS` in `golden/calib.rs`); run with `--run-ignored only
/// --no-capture` in a release build (`PL_DERIVE_TOOLS=12,15` limits it to those tools). Per pen:
/// - the reference J: the lowest score of the true model against its own pages drawn 0.25 px
///   off and drawn with an independent grain texture, over the seeds of [`J_SEEDS`] (with the
///   spread of the per-seed values), and the highest gain any gross-error check finds on them
///   (the check's false alarms);
/// - on the first seed's pages, every parameter at ×0.75 and ×1.25 ([`perturbed`]): identifiable
///   when the higher of its two scores is below J − 0.04, else frozen or [`GROSS_FITTED`] (every
///   parameter at ≥ 0.999 is among these);
/// - the threshold: half-way between the highest identifiable score and J, rounded down to 0.01
///   (the erase area, without parameters: between a device that does not erase and J), with the
///   margins to both;
/// - every parameter that is not identifiable at ×0.5 and ×2 ([`grossly`]), on exact pages:
///   whether that gross error is identifiable (both below J − 0.04) and whether it fails the
///   threshold; and on pages drawn 0.25 px off, the held-out score and the highest gain the
///   gross-error check finds for that parameter;
/// - for every gross-checked or negligible parameter, review round 4's gate rule on seeds 40 and
///   70: gross check when its weakest detection gain clears [`GROSS_MARGIN`] by [`GATE_DELTA`]
///   and its pen's highest false alarm sits [`GATE_DELTA`] below it; negligible when detection
///   fails that and both gross errors score at or above J; otherwise a design error (fit the
///   parameter or re-gate it), printed as such.
#[test]
#[ignore = "threshold derivation printout, not a check"]
fn derive_the_pass_thresholds() {
    let only: Option<Vec<u32>> = std::env::var("PL_DERIVE_TOOLS")
        .ok()
        .map(|v| v.split(',').filter_map(|t| t.trim().parse().ok()).collect());
    let mut false_alarm: f64 = f64::NEG_INFINITY;
    for (tool, table) in PEN_TABLES {
        if only.as_ref().is_some_and(|o| !o.contains(&tool)) {
            continue;
        }
        let score = |pages: &[CalibPage]| {
            pl_render::golden::calib::score_pen(RMC_TOML, tool, pages).unwrap()
        };
        let gain_of = |r: &FitReport, key: &str| {
            r.gross
                .iter()
                .filter(|g| g.parameter == format!("{table}.{key}"))
                .map(|g| g.gain)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let mut per_seed = Vec::new();
        let mut pen_alarm: f64 = f64::NEG_INFINITY;
        let mut alarm_of: std::collections::BTreeMap<String, f64> = Default::default();
        for seed in J_SEEDS {
            let truth = calib_pages(tool, seed, RMC_TOML);
            let jit = score(&jittered(&truth, RMC_TOML));
            let tex = score(&textured(&truth, RMC_TOML));
            let alarm = jit
                .gross
                .iter()
                .chain(&tex.gross)
                .map(|g| g.gain)
                .fold(f64::NEG_INFINITY, f64::max);
            pen_alarm = pen_alarm.max(alarm);
            for g in jit.gross.iter().chain(&tex.gross) {
                let a = alarm_of
                    .entry(g.parameter.clone())
                    .or_insert(f64::NEG_INFINITY);
                *a = a.max(g.gain);
            }
            println!(
                "tool {tool} {table} seed {seed}: jitter {:.4}, texture {:.4}, gross false alarm \
                 {alarm:+.4}",
                jit.held_out, tex.held_out
            );
            per_seed.push(jit.held_out.min(tex.held_out));
        }
        false_alarm = false_alarm.max(pen_alarm);
        let j = per_seed.iter().copied().fold(1.0, f64::min);
        let spread = per_seed.iter().copied().fold(0.0, f64::max) - j;
        let mut worst: Option<f64> = None;
        let mut not_identifiable = Vec::new();
        for key in parameters(RMC_TOML, table) {
            let mut row = format!("tool {tool} {table}.{key}:");
            let mut highest: f64 = 0.0;
            for (label, file) in perturbed(RMC_TOML, table, &key) {
                let r = score(&calib_pages(tool, J_SEEDS[0], &file));
                row += &format!(" {label} {:.4};", r.held_out);
                highest = highest.max(r.held_out);
            }
            let identifiable = highest < j - IDENTIFIABLE_MARGIN;
            if identifiable {
                worst = Some(worst.map_or(highest, |w| w.max(highest)));
            } else {
                not_identifiable.push(key.clone());
            }
            println!(
                "{row} {}{}",
                if identifiable {
                    "identifiable"
                } else {
                    "NOT identifiable"
                },
                match gate(table, &key) {
                    Some(g) => format!(" (frozen, {g:?})"),
                    None if GROSS_FITTED.contains(&(table, key.as_str())) => {
                        " (fitted for gross errors)".to_owned()
                    }
                    None => String::new(),
                }
            );
        }
        let wrong = match worst {
            Some(w) => w,
            None if tool == 8 => {
                score(&not_erasing(
                    &calib_pages(tool, J_SEEDS[0], RMC_TOML),
                    RMC_TOML,
                ))
                .held_out
            }
            None => 0.0,
        };
        let rule = ((wrong + j) / 2.0 * 100.0).floor() / 100.0;
        println!(
            "tool {tool} {table}: J {j:.4} (seed spread {spread:.4}), worst identifiable error \
             {wrong:.4}, rule gives {rule:.2} (margins: J − threshold {:.4}, threshold − worst \
             {:.4}); threshold now {}; gross false alarm {pen_alarm:+.4}",
            j - rule,
            rule - wrong,
            score(&calib_pages(tool, J_SEEDS[0], RMC_TOML)).threshold
        );
        for key in not_identifiable {
            let mut row = format!("tool {tool} {table}.{key} gross:");
            let mut highest: f64 = 0.0;
            let mut lowest_gain: f64 = f64::INFINITY;
            let mut lowest: f64 = f64::INFINITY;
            for (label, file) in grossly(RMC_TOML, table, &key) {
                let pages = calib_pages(tool, J_SEEDS[0], &file);
                let exact = score(&pages);
                let off = score(&jittered(&pages, &file));
                let gain = gain_of(&off, &key);
                row += &format!(
                    " {label} {:.4} ({} px off: {:.4}, check gain {gain:+.4});",
                    exact.held_out, JITTER_PX, off.held_out
                );
                highest = highest.max(exact.held_out);
                lowest = lowest.min(exact.held_out);
                lowest_gain = lowest_gain.min(gain);
            }
            println!(
                "{row} {} at this scale; {} the threshold {rule:.2}; lowest check gain \
                 {lowest_gain:+.4}",
                if highest < j - IDENTIFIABLE_MARGIN {
                    "identifiable"
                } else {
                    "NOT identifiable"
                },
                if highest < rule { "fails" } else { "PASSES" }
            );
            if let Some(g @ (FrozenGate::GrossCheck | FrozenGate::Negligible)) = gate(table, &key) {
                // Review round 4's rule, on seeds 40 and 70: gross check when the weakest
                // detection clears the margin by GATE_DELTA and the pen's highest false alarm
                // (its checked or negligible parameters on the true model's pages) sits
                // GATE_DELTA below it; negligible when detection fails that and both gross
                // errors score at or above J; anything else is a design error.
                let (mut weakest70, mut lowest70) = (f64::INFINITY, f64::INFINITY);
                for (_, file) in grossly(RMC_TOML, table, &key) {
                    let pages = calib_pages(tool, 70, &file);
                    lowest70 = lowest70.min(score(&pages).held_out);
                    weakest70 = weakest70.min(gain_of(&score(&jittered(&pages, &file)), &key));
                }
                let own = alarm_of
                    .get(&format!("{table}.{key}"))
                    .copied()
                    .unwrap_or(f64::NEG_INFINITY);
                let weakest = lowest_gain.min(weakest70);
                let gross_low = lowest.min(lowest70);
                let detects = weakest > GROSS_MARGIN + GATE_DELTA;
                let quiet = pen_alarm < GROSS_MARGIN - GATE_DELTA;
                let verdict = if detects && quiet {
                    Some(FrozenGate::GrossCheck)
                } else if !detects && gross_low >= j {
                    Some(FrozenGate::Negligible)
                } else {
                    None
                };
                println!(
                    "tool {tool} {table}.{key} gate: weakest check gain {weakest:+.4} (seed 40 \
                     {lowest_gain:+.4}, seed 70 {weakest70:+.4}) against {GROSS_MARGIN} + \
                     {GATE_DELTA}; pen false alarm {pen_alarm:+.4} (own {own:+.4}) against \
                     {GROSS_MARGIN} − {GATE_DELTA}; lowest gross score {gross_low:.4} (seed 40 \
                     {lowest:.4}, seed 70 {lowest70:.4}) against J {j:.4}: {}",
                    match verdict {
                        Some(v) if v == g => format!("rule {v:?}, file {g:?}"),
                        Some(v) => format!("rule {v:?}, file {g:?} (MISMATCH)"),
                        None => format!("DESIGN ERROR (fit or re-gate), file {g:?}"),
                    }
                );
            }
        }
    }
    println!("gross-error check: highest false alarm over every pen {false_alarm:+.4}");
}

/// The page `rm` rendered with `toml` as [`device`] does, moved by `px` pixels right and down:
/// the sub-pixel offset another rasteriser (the tablet's) may draw the same strokes with.
fn shifted_device(rm: &[u8], toml: &str, px: f32) -> RgbaImage {
    let pens = PenRegistry::from_toml(toml).unwrap();
    let mut page = note_page(rm);
    let pt_per_px = page.desc.geometry.width_pt / 1404.0;
    page.desc.geometry.to_pdf[4] += px * pt_per_px;
    page.desc.geometry.to_pdf[5] += px * pt_per_px;
    render_page_cpu(&page, &pens, &FontSet::default(), None, 1404).unwrap()
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode renders: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn a_blank_or_wrong_device_fails_and_the_true_parameters_pass_for_every_pen() {
    // On other pages than the thresholds were derived from (seed 40): the true parameters pass, a
    // blank device fails, and so does every perturbation of every identifiable parameter.
    for (tool, table) in PEN_TABLES {
        let truth = calib_pages(tool, 70, RMC_TOML);
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &truth).unwrap();
        assert!(
            r.passed && r.held_out == 1.0 && r.after == 1.0 && r.gross_errors.is_empty(),
            "tool {tool}, true: {r:?}"
        );
        let blank: Vec<CalibPage> = truth
            .iter()
            .map(|p| CalibPage {
                rm: p.rm.clone(),
                device: white(1404, 1872),
            })
            .collect();
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &blank).unwrap();
        assert!(!r.passed && r.held_out == 0.0, "tool {tool}, blank: {r:?}");
        // The true model seen through another rasteriser's quarter-pixel offset still passes.
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &jittered(&truth, RMC_TOML))
            .unwrap();
        println!(
            "tool {tool}: true model {JITTER_PX} px off: {:.4}",
            r.held_out
        );
        assert!(
            r.passed,
            "tool {tool}, true model {JITTER_PX} px off: {r:?}"
        );
        // And so does the true model drawn with an independent grain texture (review round 2,
        // R1), the tablet's own grain being one.
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &textured(&truth, RMC_TOML))
            .unwrap();
        println!("tool {tool}: true model, other texture: {:.4}", r.held_out);
        assert!(r.passed, "tool {tool}, true model, other texture: {r:?}");
        if tool == 8 {
            let r =
                pl_render::golden::calib::score_pen(RMC_TOML, tool, &not_erasing(&truth, RMC_TOML))
                    .unwrap();
            println!("tool 8: a device that does not erase: {:.4}", r.held_out);
            assert!(!r.passed, "tool 8, not erasing: {r:?}");
        }
        for key in parameters(RMC_TOML, table) {
            if frozen(table, &key) || GROSS_FITTED.contains(&(table, key.as_str())) {
                continue;
            }
            for (label, file) in perturbed(RMC_TOML, table, &key) {
                let pages = calib_pages(tool, 70, &file);
                let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &pages).unwrap();
                println!("tool {tool}: {table}.{key} {label}: {:.4}", r.held_out);
                assert!(!r.passed, "tool {tool}, {table}.{key} {label}: {r:?}");
            }
        }
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode renders: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn a_gross_error_in_a_frozen_parameter_fails_the_pen_as_its_gate_says() {
    // Review round 2 (R2): the device draws the pen with one frozen parameter at 0.5× or 2× (on
    // pages the thresholds were not derived from, a quarter pixel off as another rasteriser
    // would); the file keeps the rmc value. Every such error fails the pen, on the threshold or
    // through the gross-error check, except for a parameter no stroke shows and (review rounds
    // 3 and 4) a negligible one, whose gross error must cost less than J, the true model a
    // quarter pixel off or with another grain texture on the same pages, and leave the pen
    // passing (exact pages).
    let mut j_of: std::collections::HashMap<u32, f64> = Default::default();
    for (table, key, gate) in pl_render::golden::calib::FROZEN_PARAMETERS {
        let tool = tool_of(table);
        for (label, file) in grossly(RMC_TOML, table, key) {
            let exact = calib_pages(tool, 70, &file);
            if gate == FrozenGate::NoEffect {
                let truth = calib_pages(tool, 70, RMC_TOML);
                assert!(
                    exact.iter().zip(&truth).all(|(a, b)| a.device == b.device),
                    "{table}.{key} {label} changes nothing"
                );
                continue;
            }
            if gate == FrozenGate::Negligible {
                let j = *j_of.entry(tool).or_insert_with(|| {
                    let truth = calib_pages(tool, 70, RMC_TOML);
                    let reference = |devices: Vec<CalibPage>| {
                        pl_render::golden::calib::score_pen(RMC_TOML, tool, &devices)
                            .unwrap()
                            .held_out
                    };
                    reference(jittered(&truth, RMC_TOML)).min(reference(textured(&truth, RMC_TOML)))
                });
                let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &exact).unwrap();
                println!(
                    "{table}.{key} {label} (negligible): held-out {:.4} against J {j:.4}, gross \
                     errors {:?}",
                    r.held_out, r.gross_errors
                );
                assert!(r.held_out >= j, "{table}.{key} {label}: {r:?}");
                assert!(
                    !r.gross_errors
                        .iter()
                        .any(|e| e.starts_with(&format!("{table}.{key} "))),
                    "{table}.{key} {label} never flags itself: {r:?}"
                );
                // Review round 4: nor does it fail the pen through a compensating parameter.
                assert!(r.passed, "{table}.{key} {label}: the pen passes: {r:?}");
                continue;
            }
            let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &jittered(&exact, &file))
                .unwrap();
            println!(
                "{table}.{key} {label}: held-out {:.4} (threshold {}), gross errors {:?}",
                r.held_out, r.threshold, r.gross_errors
            );
            assert!(!r.passed, "{table}.{key} {label}: {r:?}");
            match gate {
                FrozenGate::Threshold => assert!(
                    r.held_out < r.threshold,
                    "{table}.{key} {label} fails the threshold: {r:?}"
                ),
                _ => assert!(
                    r.gross_errors
                        .iter()
                        .any(|e| e.starts_with(&format!("{table}.{key} "))),
                    "{table}.{key} {label}: the gross-error check names it: {r:?}"
                ),
            }
        }
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode renders: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn a_fit_to_the_true_model_another_rasteriser_draws_raises_no_gross_error() {
    // Review round 3 (Minor 2): `calib_fit` runs the gross-error check after the fit, once the
    // free parameters may have moved to absorb rasteriser differences. For every pen with
    // gross-checked parameters, a short fit to the true model drawn a quarter pixel off, and to
    // it drawn with another grain texture, must pass with no gross error.
    let checked: std::collections::BTreeSet<&str> = pl_render::golden::calib::FROZEN_PARAMETERS
        .iter()
        .filter(|(_, _, g)| *g == FrozenGate::GrossCheck)
        .map(|(t, _, _)| *t)
        .collect();
    for table in checked {
        let tool = tool_of(table);
        let truth = calib_pages(tool, 70, RMC_TOML);
        for (name, devices) in [
            ("0.25 px off", jittered(&truth, RMC_TOML)),
            ("other texture", textured(&truth, RMC_TOML)),
        ] {
            let (_, r) = fit_pen(RMC_TOML, tool, &devices, 12).unwrap();
            let worst = r
                .gross
                .iter()
                .filter(|g| g.gate == FrozenGate::GrossCheck)
                .map(|g| g.gain)
                .fold(f64::NEG_INFINITY, f64::max);
            println!(
                "tool {tool} {table}, {name}: held-out {:.4} (threshold {}), {} evaluations, \
                 highest gross gain {worst:+.4}",
                r.held_out, r.threshold, r.evaluations
            );
            assert!(r.gross_errors.is_empty(), "tool {tool}, {name}: {r:?}");
            assert!(r.passed, "tool {tool}, {name}: {r:?}");
        }
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode renders: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn the_fit_absorbs_a_gross_error_in_the_parameters_fitted_for_it() {
    // Review round 2 (R2): a parameter whose 25 % error the score cannot see but whose 0.5× and
    // 2× errors it can, and would pass, is fitted. The fit starts from a file with each of the
    // pen's such parameters at 2× (the direction whose unfitted error passes the threshold for
    // all six) against the true model's pages. It must end passing, and at least as close to the
    // device as J, the true model drawn a quarter pixel off or with another grain texture on the
    // same pages: either it brings the parameter back or the other fitted parameters make up for
    // it (the fitted values are printed).
    for table in ["marker", "pencil", "paintbrush", "calligraphy"] {
        let tool = tool_of(table);
        let mut start = RMC_TOML.to_owned();
        for (_, key) in GROSS_FITTED.iter().filter(|(t, _)| *t == table) {
            start = set(&start, table, key, value(RMC_TOML, table, key) * 2.0);
        }
        let pages = calib_pages(tool, 70, RMC_TOML);
        let reference = |devices: Vec<CalibPage>| {
            pl_render::golden::calib::score_pen(RMC_TOML, tool, &devices)
                .unwrap()
                .held_out
        };
        let j = reference(jittered(&pages, RMC_TOML)).min(reference(textured(&pages, RMC_TOML)));
        let started = std::time::Instant::now();
        let (fitted, r) = fit_pen(&start, tool, &pages, 120).unwrap();
        println!(
            "tool {tool}: before {:.4}, grid {:.4}, after {:.4}, held-out {:.4} (threshold {}, \
             J {j:.4}), {} evaluations, {:.1} s",
            r.before,
            r.grid,
            r.after,
            r.held_out,
            r.threshold,
            r.evaluations,
            started.elapsed().as_secs_f64()
        );
        for key in parameters(RMC_TOML, table) {
            if !frozen(table, &key) {
                println!(
                    "tool {tool}: {table}.{key} start {}, fitted {}, truth {}",
                    value(&start, table, &key),
                    value(&fitted, table, &key),
                    value(RMC_TOML, table, &key)
                );
            }
        }
        assert!(r.passed, "tool {tool}: {r:?}");
        assert!(r.held_out >= j, "tool {tool}: {} < {j}", r.held_out);
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode renders: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn light_palette_colours_are_scored_and_their_tone_errors_fail() {
    // Review fix 2: the palette yellow (code 3, 0xFBF719) on the highlighter at 0.3 and pink
    // (code 5, 0xFFC0CB) on the shader at 0.1 are barely darker than paper on luminance; they
    // are scored on the darkest channel.
    for (tool, table, color) in [(18_u32, "highlighter", 3_u32), (23, "shader", 5)] {
        let truth = recoloured(&calib_pages(tool, 80, RMC_TOML), color, RMC_TOML);
        let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &truth).unwrap();
        assert!(r.passed && r.held_out == 1.0, "tool {tool}, true: {r:?}");
        let blank: Vec<CalibPage> = truth
            .iter()
            .map(|p| CalibPage {
                rm: p.rm.clone(),
                device: white(1404, 1872),
            })
            .collect();
        assert!(
            !pl_render::golden::calib::score_pen(RMC_TOML, tool, &blank)
                .unwrap()
                .passed
        );
        for key in ["opacity", "width"] {
            for (label, file) in perturbed(RMC_TOML, table, key) {
                let pages = recoloured(&truth, color, &file);
                let r = pl_render::golden::calib::score_pen(RMC_TOML, tool, &pages).unwrap();
                println!(
                    "tool {tool} colour {color}: {table}.{key} {label}: {:.4}",
                    r.held_out
                );
                assert!(
                    !r.passed,
                    "tool {tool}, colour {color}, {table}.{key} {label}: {r:?}"
                );
            }
        }
    }
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode fit: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn a_fit_cannot_pass_a_blank_device_by_drawing_the_pen_invisible() {
    // Highlighter and shader opacity may fall to 0, which draws nothing: against a blank device
    // the fit must still fail, never "match" by erasing its own ink.
    for tool in [18, 23] {
        let pages: Vec<CalibPage> = calib_pages(tool, 50, RMC_TOML)
            .into_iter()
            .map(|p| CalibPage {
                rm: p.rm,
                device: white(1404, 1872),
            })
            .collect();
        let (_, r) = fit_pen(RMC_TOML, tool, &pages, 60).unwrap();
        assert!(!r.passed && r.held_out < r.threshold, "tool {tool}: {r:?}");
    }
}

#[test]
// 120 evaluations × 2 pages of full-page renders: minutes in release, far longer in a debug build, so the
// workspace's debug test runs (phase gate, CI) skip it; step 5 runs it in release.
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode fit: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn fitting_recovers_perturbed_ballpoint_and_highlighter_models() {
    // "Device" = Paperline itself with known, perturbed values of the identifiable parameters
    // (the frozen ones cannot be told from a quarter-pixel rasteriser offset), on pages that
    // exercise them (presets, pressure, speed, tilt); the fit starts from rmc's values.
    let truth = set(
        &set(
            &set(RMC_TOML, "ballpoint", "w_width", 1.15),
            "highlighter",
            "width",
            17.0,
        ),
        "highlighter",
        "opacity",
        0.36,
    );
    for (tool, seed, recovered) in [
        (15_u32, 11_u64, &[("ballpoint", "w_width")][..]),
        (
            18,
            12,
            &[("highlighter", "width"), ("highlighter", "opacity")][..],
        ),
    ] {
        let started = std::time::Instant::now();
        let pages: Vec<CalibPage> = (0..2)
            .map(|i| {
                let rm = exercised(&fixtures::pen_page(seed + i, tool, 24, 60));
                CalibPage {
                    device: device(&rm, &truth),
                    rm,
                }
            })
            .collect();
        let (fitted, report) = fit_pen(RMC_TOML, tool, &pages, 120).unwrap();
        println!(
            "tool {tool}: before {:.5}, best grid point {:.5}, after {:.5}, held-out {:.5} \
             (threshold {}), {} evaluations, passed {}, {:.1} s",
            report.before,
            report.grid,
            report.after,
            report.held_out,
            report.threshold,
            report.evaluations,
            report.passed,
            started.elapsed().as_secs_f64(),
        );
        for &(table, key) in recovered {
            let (got, want) = (value(&fitted, table, key), value(&truth, table, key));
            println!("tool {tool}: {table}.{key} fitted {got}, truth {want}");
            assert!(
                (got - want).abs() <= 0.05 * want.abs(),
                "tool {tool}: {table}.{key} recovered within 5 % ({got} for {want})"
            );
        }
        assert!(
            report.after > report.before,
            "tool {tool}: the fit improved the match ({} → {})",
            report.before,
            report.after
        );
        assert!(
            report.after > report.grid,
            "tool {tool}: Nelder–Mead refined the best grid point ({} → {})",
            report.grid,
            report.after
        );
        assert!(
            report.held_out >= report.threshold && report.passed,
            "tool {tool}: held-out score {} (threshold {})",
            report.held_out,
            report.threshold
        );
        assert_eq!(
            PenRegistry::from_toml(&fitted).unwrap().version(),
            2,
            "CA49"
        );
    }
}

/// The chunk types of a PNG, in order.
fn chunk_types(png: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 8;
    while at + 8 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        out.push(String::from_utf8_lossy(&png[at + 4..at + 8]).into_owned());
        at += 12 + len;
    }
    out
}

/// A 4 × 2 RGB PNG carrying every ancillary chunk the scrubber must drop.
fn png_with_metadata() -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, 4, 2);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_pixel_dims(Some(png::PixelDimensions {
            xppu: 8898,
            yppu: 8898,
            unit: png::Unit::Meter,
        }));
        enc.add_text_chunk("Author".to_owned(), "synthetic name".to_owned())
            .unwrap();
        enc.add_ztxt_chunk("Comment".to_owned(), "synthetic comment".to_owned())
            .unwrap();
        enc.add_itxt_chunk("Title".to_owned(), "synthetic title".to_owned())
            .unwrap();
        let mut w = enc.write_header().unwrap();
        w.write_chunk(png::chunk::ChunkType(*b"tIME"), &[7, 234, 12, 6, 1, 2, 3])
            .unwrap();
        w.write_chunk(png::chunk::ChunkType(*b"eXIf"), b"MM\0*\0\0\0\x08\0\0")
            .unwrap();
        w.write_image_data(&[
            10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, //
            130, 140, 150, 160, 170, 180, 190, 200, 210, 220, 230, 240,
        ])
        .unwrap();
    }
    bytes
}

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(dir.join(name), bytes).unwrap();
}

#[test]
fn the_scrubber_rewrites_pairs_and_nothing_else() {
    let foreign = uuid::Uuid::from_u128(0x0123_4567_89ab_4cde_8f01_2345_6789_abcd);
    let rm = with_author(&fixtures::pen_page(9, 15, 3, 10), foreign);
    let png = png_with_metadata();
    for chunk in ["tEXt", "zTXt", "iTXt", "tIME", "eXIf", "pHYs"] {
        assert!(
            chunk_types(&png).iter().any(|c| c == chunk),
            "the input has {chunk}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "ballpoint-1.rm", &rm);
    write(dir.path(), "ballpoint-1.png", &png);
    assert_eq!(calib_tools::scrub_dir(dir.path()), Ok(1));
    let clean_rm = std::fs::read(dir.path().join("ballpoint-1.rm")).unwrap();
    assert_eq!(clean_rm, scrub_rm(&rm).unwrap());
    let clean_png = std::fs::read(dir.path().join("ballpoint-1.png")).unwrap();
    assert_eq!(chunk_types(&clean_png), ["IHDR", "IDAT", "IEND"]);
    assert_eq!(
        calib_tools::decode_rgba(&clean_png).unwrap(),
        calib_tools::decode_rgba(&png).unwrap(),
        "the pixels are kept"
    );
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 2, "no temporary file left: {names:?}");
    // Scrubbing again changes nothing.
    assert_eq!(calib_tools::scrub_dir(dir.path()), Ok(1));
    assert_eq!(
        std::fs::read(dir.path().join("ballpoint-1.png")).unwrap(),
        clean_png
    );
}

#[test]
fn the_scrubber_refuses_a_directory_with_anything_but_pairs_and_changes_nothing() {
    let rm = with_author(
        &fixtures::pen_page(9, 15, 3, 10),
        uuid::Uuid::from_u128(0x99),
    );
    let png = png_with_metadata();
    let refused = |extra: &dyn Fn(&Path), expect: &str| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a.rm", &rm);
        write(dir.path(), "a.png", &png);
        extra(dir.path());
        let err = calib_tools::scrub_dir(dir.path()).unwrap_err();
        assert!(err.contains(expect), "{err}");
        assert_eq!(
            std::fs::read(dir.path().join("a.rm")).unwrap(),
            rm,
            "{expect}: unchanged"
        );
        assert_eq!(
            std::fs::read(dir.path().join("a.png")).unwrap(),
            png,
            "{expect}: unchanged"
        );
    };
    refused(
        &|d| write(d, "notes.txt", b"x"),
        "notes.txt: not a calibration pair",
    );
    refused(&|d| write(d, "b.rm", &rm), "b.rm: not a calibration pair");
    refused(
        &|d| write(d, "c.png", &png),
        "c.png: not a calibration pair",
    );
    refused(
        &|d| write(d, ".directory", b"x"),
        ".directory: not a calibration pair",
    );
    // Review minor 5: names are 1-48 of a-z, 0-9 and -, never a tablet page id or a notebook name.
    for stem in [
        "Ballpoint",
        "my notes",
        "0123abcd-4567-4890-abcd-0123456789ab",
        "0123abcd45674890abcd0123456789ab",
        &"a".repeat(49),
    ] {
        refused(
            &|d| {
                write(d, &format!("{stem}.rm"), &rm);
                write(d, &format!("{stem}.png"), &png);
            },
            &format!("{stem}.png: not a calibration pair"),
        );
    }
    refused(
        &|d| std::fs::create_dir(d.join("sub.rm")).unwrap(),
        "sub.rm: not a calibration pair",
    );
    refused(
        &|d| {
            write(d, "t.png", &png);
            std::os::unix::fs::symlink(d.join("a.rm"), d.join("t.rm")).unwrap();
        },
        "t.rm: not a calibration pair",
    );
    refused(
        &|d| {
            write(d, "typed.rm", &fixtures::typed_text_page(1));
            write(d, "typed.png", &png);
        },
        "typed.rm: ",
    );
    refused(
        &|d| {
            write(d, "broken.rm", &rm);
            write(d, "broken.png", b"not a png");
        },
        "broken.png: ",
    );
    let missing = calib_tools::scrub_dir(Path::new("/nonexistent-c11b-calib-dir")).unwrap_err();
    assert!(missing.contains("/nonexistent-c11b-calib-dir"), "{missing}");
}

#[test]
fn device_pngs_load_as_opaque_rasters_over_white_paper() {
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, 2, 1);
        enc.set_color(png::ColorType::GrayscaleAlpha);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[0, 255, 0, 0])
            .unwrap();
    }
    let img = calib_tools::decode_rgba(&bytes).unwrap();
    assert_eq!(
        img.data,
        [0, 0, 0, 255, 255, 255, 255, 255],
        "transparent is paper"
    );
    assert!(!img.approximated);
    // A header that declares 40,000 × 40,000 pixels is refused before anything is allocated.
    let mut huge = bytes.clone();
    huge[16..24].copy_from_slice(&[0, 0, 0x9c, 0x40, 0, 0, 0x9c, 0x40]);
    let crc = crc32(&huge[12..29]);
    huge[29..33].copy_from_slice(&crc.to_be_bytes());
    let err = calib_tools::decode_rgba(&huge).unwrap_err();
    assert!(err.contains("too large"), "{err}");
}

/// The CRC-32 of a PNG chunk (ISO 3309, as the PNG specification defines it).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode fit: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn a_directory_fit_writes_one_new_version_only_when_every_pen_passes() {
    let truth = RMC_TOML.replace("k = 1.8", "k = 2.1");
    let dir = tempfile::tempdir().unwrap();
    for i in 0..2_u64 {
        let rm = fixtures::pen_page(30 + i, 17, 4, 30);
        let img = device(&rm, &truth);
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, img.width, img.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&img.data)
                .unwrap();
        }
        write(dir.path(), &format!("fineliner-{i}.rm"), &rm);
        write(dir.path(), &format!("fineliner-{i}.png"), &png_bytes);
    }
    let pages = calib_tools::load_pages(dir.path()).unwrap();
    assert_eq!(pages.len(), 2);
    let fit = calib_tools::fit_dir(&pages, RMC_TOML, 20).unwrap();
    assert_eq!(fit.rows.len(), 1, "one pen present");
    let row = fit.rows[0].1.as_ref().unwrap();
    assert_eq!(fit.rows[0].0, 17);
    assert!(row.passed && row.after > row.before, "{row:?}");
    let toml = fit.toml.expect("every pen passed");
    assert_eq!(
        PenRegistry::from_toml(&toml).unwrap().version(),
        2,
        "version + 1, once"
    );
    let k = |t: &str| t.lines().find(|l| l.starts_with("k = ")).map(str::to_owned);
    assert_ne!(k(&toml), k(RMC_TOML), "the fineliner's k moved");
    // A device raster that matches nothing fails, and no file is offered.
    let black = |p: &CalibPage| CalibPage {
        rm: p.rm.clone(),
        device: RgbaImage {
            data: [0, 0, 0, 255].repeat((1404 * 1872) as usize),
            ..p.device.clone()
        },
    };
    let failing: Vec<CalibPage> = pages.iter().map(black).collect();
    let fit = calib_tools::fit_dir(&failing, RMC_TOML, 2).unwrap();
    assert!(!fit.rows[0].1.as_ref().unwrap().passed);
    assert!(fit.toml.is_none());
}

#[test]
fn the_checklist_has_a_line_per_box_in_the_guides_order() {
    let lines = calib_tools::checklist();
    let boxes = guide_layout();
    let per_box: Vec<&String> = lines.iter().filter(|l| l.contains(", row ")).collect();
    assert_eq!(per_box.len(), boxes.len(), "one line per box");
    assert_eq!(
        per_box[0],
        "Page 1, row 1 (preset 1), column 1: slow lines: slow straight lines, left to right"
    );
    for expected in [
        "Page 1: Ballpoint (tool 15)",
        "Page 1, row 1 (preset 1), column 2: fast lines: fast straight lines",
        "Page 1, row 2 (preset 2), column 3: pressure ramp: a pressure ramp, light to heavy",
        "Page 1, row 2 (preset 2), column 4: circles: three circles",
        "Page 4: Pencil (tool 14)",
        "Page 4, row 3 (preset 3), column 4: tilt sweep: a tilt sweep, upright to flat",
        "Page 4, row 3 (preset 3), column 5: circles: three circles",
        "Page 8, row 2 (preset 2), column 5: overlap: two overlapping passes",
        "Page 10, row 1 (preset 1), column 1: erase: erase across the strokes",
        "Page 11, row 3 (no preset), column 1: erase: erase across the strokes",
    ] {
        assert!(
            lines.iter().any(|l| l == expected),
            "missing: {expected}\n{lines:#?}"
        );
    }
    let eraser = lines.iter().find(|l| l.starts_with("Page 10: ")).unwrap();
    assert!(
        eraser.contains("Eraser (tool 6)") && eraser.contains("ballpoint"),
        "{eraser}"
    );
    let area = lines.iter().find(|l| l.starts_with("Page 11: ")).unwrap();
    assert!(
        area.contains("Erase area (tool 8)") && area.contains("ballpoint"),
        "{area}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("Never erase on a pen page")),
        "the checklist warns against erasing on pen pages"
    );
    let ramp = lines
        .iter()
        .find(|l| l.starts_with("Draw every pressure ramp"))
        .expect("the checklist explains the pressure ramps");
    assert!(
        ramp.contains("ballpoint") && ramp.contains("gross-error check") && ramp.contains("F5"),
        "{ramp}"
    );
    // Box lines come in the guide's order.
    for (line, b) in per_box.iter().zip(&boxes) {
        assert!(
            line.starts_with(&format!("Page {}, row {} ", b.page + 1, b.preset)),
            "{line} {b:?}"
        );
    }
}

#[test]
fn the_fit_table_has_a_row_per_tool() {
    let report = |tool, held_out: f64| pl_render::golden::calib::FitReport {
        tool,
        before: 0.91234,
        grid: 0.95,
        after: 0.98765,
        held_out,
        threshold: 0.93,
        evaluations: 201,
        passed: held_out >= 0.93,
        gross: Vec::new(),
        gross_errors: Vec::new(),
    };
    let mut gross = report(13, 0.97);
    gross.passed = false;
    gross.gross_errors =
        vec!["mechanical_pencil.grain ×2 scores +0.0290 better than the file's value".to_owned()];
    let rows = vec![
        (15, Ok(report(15, 0.97))),
        (18, Ok(report(18, 0.9))),
        (13, Ok(gross)),
        (9, Err("pen-models file: tool 9 has no pen".to_owned())),
    ];
    assert_eq!(
        calib_tools::table(&rows),
        [
            "| tool | before | grid | after | held-out | threshold | evaluations | pass |",
            "|---|---|---|---|---|---|---|---|",
            "| 15 | 0.9123 | 0.9500 | 0.9877 | 0.9700 | 0.93 | 201 | yes |",
            "| 18 | 0.9123 | 0.9500 | 0.9877 | 0.9000 | 0.93 | 201 | no |",
            "| 13 | 0.9123 | 0.9500 | 0.9877 | 0.9700 | 0.93 | 201 | no (gross: \
             mechanical_pencil.grain ×2 scores +0.0290 better than the file's value) |",
            "| 9 | error: pen-models file: tool 9 has no pen | | | | | | no |",
        ]
    );
}

/// `rm` with stroke k (file order) given tool `tools(k)` (`None` keeps it).
fn retooled(rm: &[u8], tools: impl Fn(usize) -> Option<u32>) -> Vec<u8> {
    let mut k = 0;
    rewrite(rm, |v| match v {
        BlockView::Line(item) => {
            let line = item.line.as_mut().unwrap();
            if let Some(t) = tools(k) {
                line.tool = t;
            }
            k += 1;
            true
        }
        _ => false,
    })
}

#[test]
fn each_pen_is_fitted_once_and_the_erasers_after_the_drawing_pens() {
    // Review fix 4: tools 2 and 15 are both the ballpoint; the erasers' crops show the drawing
    // pens' strokes, so they come last; a tool without a pen comes at the very end (it fails).
    let rm = retooled(&fixtures::pen_page(3, 15, 12, 10), |k| match k % 6 {
        0 => Some(8),
        1 => Some(2),
        2 => Some(6),
        3 => Some(18),
        4 => Some(9),
        _ => None,
    });
    let page = CalibPage {
        rm,
        device: white(0, 0),
    };
    assert_eq!(
        pl_render::golden::calib::fit_order(RMC_TOML, std::slice::from_ref(&page)).unwrap(),
        [2, 18, 6, 8, 9]
    );
    assert!(matches!(
        pl_render::golden::calib::fit_order("not toml [", &[page]),
        Err(RenderError::BadPenFile(_))
    ));
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode fit: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn the_eraser_fits_its_own_width_after_a_mismatched_ballpoint() {
    // Review fix 4: the device's ballpoint is 20 % wider than the starting file's and its eraser
    // is the starting one. The ballpoint is fitted first (its crops on the eraser pages are left
    // out: they hold eraser strokes); the eraser then fits over the fitted ballpoint and keeps its
    // true width, instead of absorbing the ballpoint's error.
    let truth = set(RMC_TOML, "ballpoint", "w_width", 1.2);
    let mut pages = calib_pages(15, 90, &truth);
    pages.extend(calib_pages(6, 92, &truth));
    let fit = calib_tools::fit_dir(&pages, RMC_TOML, 40).unwrap();
    let tools: Vec<u32> = fit.rows.iter().map(|(t, _)| *t).collect();
    assert_eq!(tools, [15, 6], "the ballpoint first");
    for (tool, row) in &fit.rows {
        let row = row.as_ref().unwrap();
        println!("tool {tool}: {row:?}");
        assert!(row.passed, "tool {tool}: {row:?}");
    }
    let toml = fit.toml.expect("both pens passed");
    let k = value(&toml, "eraser", "k");
    println!(
        "ballpoint w_width {}, eraser k {k}",
        value(&toml, "ballpoint", "w_width")
    );
    assert!((k - 2.0).abs() <= 0.1, "the eraser kept its width: k = {k}");
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release-mode fit: cargo nextest run --release -p pl-render --test calib --run-ignored all"
)]
fn one_erase_area_crop_is_measured_and_the_file_is_written() {
    // Review fix 5: the guide's erase-area page has three boxes with no preset, so one
    // width group and one crop; a pen without parameters is measured on it, not refused. The
    // erase area here runs over ballpoint strokes of its own (the first six strokes stay
    // ballpoint, the rest erase along them at one width).
    let rm = |seed: u64| {
        let base = calib_rm(8, seed);
        let mut k = 0;
        rewrite(&base, |v| match v {
            BlockView::Line(item) => {
                let line = item.line.as_mut().unwrap();
                if line.tool == 8 {
                    line.thickness_scale = 2.0;
                }
                k += 1;
                true
            }
            _ => false,
        })
    };
    let mut pages = calib_pages(15, 95, RMC_TOML);
    let eraser_page = rm(97);
    pages.push(CalibPage {
        device: device(&eraser_page, RMC_TOML),
        rm: eraser_page,
    });
    let fit = calib_tools::fit_dir(&pages, RMC_TOML, 10).unwrap();
    let rows: Vec<(u32, bool)> = fit
        .rows
        .iter()
        .map(|(t, r)| (*t, r.as_ref().is_ok_and(|r| r.passed)))
        .collect();
    assert_eq!(rows, [(15, true), (8, true)], "{:?}", fit.rows);
    let area = fit.rows[1].1.as_ref().unwrap();
    assert_eq!((area.evaluations, area.held_out), (0, 1.0), "{area:?}");
    assert!(
        fit.toml.is_some(),
        "every pen passed, so the file is written"
    );
}
