// SPDX-License-Identifier: AGPL-3.0-or-later
//! Calibration tools (Task C11b), shared by `examples/calib_guide.rs`, `examples/calib_scrub.rs`,
//! `examples/calib_fit.rs` and `tests/calib.rs`, which include this file with `#[path]` (as the
//! render demo and the goldens share `golden_pages.rs`). A calibration directory holds pairs only:
//! `<name>.rm`, a page drawn on the tablet, and `<name>.png`, the tablet's own rendering of it at
//! 226 dpi. Errors are messages for the command line, naming the file. Also the on-screen
//! checklist `calib_guide` prints. Developer-tool support: every input is a directory the
//! developer names or synthetic test data.
// Each including target uses a different part of this module.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use pl_render::export::RgbaImage;
use pl_render::golden::calib::{
    CalibPage, FitReport, GuideBox, Pass, fit_order, fit_pen, guide_layout, guide_pages, scrub_rm,
};
use pl_render::pens::PenRegistry;

/// One calibration pair.
pub struct Pair {
    /// The common file stem.
    pub stem: String,
    /// `<stem>.rm`.
    pub rm: PathBuf,
    /// `<stem>.png`.
    pub png: PathBuf,
}

/// A stem a committed calibration pair may have: 1 to 48 of `a-z`, `0-9` and `-`, and not shaped
/// like a UUID (32 hex digits, with or without the four dashes), so a tablet page id or a
/// notebook's name is never committed as a file name.
fn safe_stem(stem: &str) -> bool {
    let allowed = (1..=48).contains(&stem.len())
        && stem
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
    let hex: String = stem.chars().filter(|c| *c != '-').collect();
    let uuid_like = hex.len() == 32 && hex.bytes().all(|c| c.is_ascii_hexdigit());
    allowed && !uuid_like
}

/// The pairs in `dir`, sorted by stem. Every entry must be a regular file (not a directory or a
/// symbolic link) named `<stem>.rm` or `<stem>.png` with a [`safe_stem`], and have its partner;
/// anything else is refused, naming the first such entry ("<name>: not a calibration pair").
pub fn pairs(dir: &Path) -> Result<Vec<Pair>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut rms = std::collections::BTreeSet::new();
    let mut pngs = std::collections::BTreeSet::new();
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        names.push(entry.file_name());
    }
    names.sort();
    let not_a_pair =
        |name: &std::ffi::OsStr| format!("{}: not a calibration pair", Path::new(name).display());
    for name in &names {
        let regular = std::fs::symlink_metadata(dir.join(name))
            .map_err(|e| format!("{}: {e}", Path::new(name).display()))?
            .file_type()
            .is_file();
        let parsed = name.to_str().and_then(|n| {
            n.strip_suffix(".rm")
                .map(|s| (s, true))
                .or_else(|| n.strip_suffix(".png").map(|s| (s, false)))
        });
        match parsed {
            Some((stem, is_rm)) if regular && safe_stem(stem) => {
                if is_rm {
                    rms.insert(stem.to_owned());
                } else {
                    pngs.insert(stem.to_owned());
                }
            }
            _ => return Err(not_a_pair(name)),
        }
    }
    if let Some(lone) = rms.symmetric_difference(&pngs).next() {
        let ext = if rms.contains(lone) { "rm" } else { "png" };
        return Err(format!("{lone}.{ext}: not a calibration pair"));
    }
    Ok(rms
        .into_iter()
        .map(|stem| Pair {
            rm: dir.join(format!("{stem}.rm")),
            png: dir.join(format!("{stem}.png")),
            stem,
        })
        .collect())
}

/// The largest decoded PNG accepted: 64 Mi pixels of RGBA, far above a 1404 × 1872 page (a PNG
/// header can declare any size; the buffer is allocated before decoding).
const MAX_PNG_BYTES: usize = 256 << 20;

/// Decodes a PNG to 8-bit samples: `(width, height, colour type, samples)`, palettes expanded,
/// 16-bit samples cut to 8. Only the first image of an animated PNG is read.
fn decode(bytes: &[u8]) -> Result<(u32, u32, png::ColorType, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .filter(|&s| s <= MAX_PNG_BYTES)
        .ok_or("the image is too large")?;
    let mut data = vec![0; size];
    let info = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
    data.truncate(info.buffer_size());
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!("unexpected bit depth {:?}", info.bit_depth));
    }
    Ok((info.width, info.height, info.color_type, data))
}

/// `bytes` re-encoded with no ancillary chunk (spec §15.2: no `tEXt`, `iTXt`, `zTXt`, `tIME`,
/// `eXIf`, `pHYs`, nor any other): IHDR, IDAT and IEND only, in the decoded colour type at 8 bits
/// (a palette becomes RGB or RGBA). The pixels are unchanged except 16-bit samples, which are cut
/// to 8 bits.
pub fn scrub_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let (width, height, colour, data) = decode(bytes)?;
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(colour);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&data).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// A device PNG as an opaque RGBA raster: grey and RGB expanded, and any transparency
/// composited over white paper (the tablet's page), so luminance SSIM sees what the page shows.
pub fn decode_rgba(bytes: &[u8]) -> Result<RgbaImage, String> {
    let (width, height, colour, data) = decode(bytes)?;
    let over_white = |c: u8, a: u8| {
        let (c, a) = (u32::from(c), u32::from(a));
        ((c * a + 255 * (255 - a) + 127) / 255) as u8
    };
    let rgba: Vec<u8> = match colour {
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[g, a]| {
                let g = over_white(g, a);
                [g, g, g, 255]
            })
            .collect(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::Rgba => data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, a]| [over_white(r, a), over_white(g, a), over_white(b, a), 255])
            .collect(),
        other => return Err(format!("unexpected colour type {other:?}")),
    };
    Ok(RgbaImage {
        width,
        height,
        data: rgba,
        approximated: false,
    })
}

/// Scrubs every pair in `dir` (Task C11b, before calibration goldens are committed): each `.rm`
/// through [`scrub_rm`], each `.png` through [`scrub_png`]. All or nothing: the directory is
/// checked ([`pairs`]) and every file scrubbed in memory before anything is written, so a refusal
/// changes no file; each file is then replaced through `<name>.part` and a rename. Returns the
/// number of pairs.
pub fn scrub_dir(dir: &Path) -> Result<usize, String> {
    let pairs = pairs(dir)?;
    let mut out: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(pairs.len() * 2);
    let name = |p: &Path| {
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    for pair in &pairs {
        let rm = std::fs::read(&pair.rm).map_err(|e| format!("{}: {e}", name(&pair.rm)))?;
        let rm = scrub_rm(&rm).map_err(|e| format!("{}: {e}", name(&pair.rm)))?;
        let png = std::fs::read(&pair.png).map_err(|e| format!("{}: {e}", name(&pair.png)))?;
        let png = scrub_png(&png).map_err(|e| format!("{}: {e}", name(&pair.png)))?;
        out.push((pair.rm.clone(), rm));
        out.push((pair.png.clone(), png));
    }
    for (path, bytes) in out {
        let mut part = path.clone().into_os_string();
        part.push(".part");
        std::fs::write(&part, bytes).map_err(|e| format!("{}: {e}", name(&path)))?;
        std::fs::rename(&part, &path).map_err(|e| format!("{}: {e}", name(&path)))?;
    }
    Ok(pairs.len())
}

/// The calibration pages of `dir`: its pairs ([`pairs`]), each device PNG decoded with
/// [`decode_rgba`].
pub fn load_pages(dir: &Path) -> Result<Vec<CalibPage>, String> {
    pairs(dir)?
        .into_iter()
        .map(|pair| {
            let rm = std::fs::read(&pair.rm).map_err(|e| format!("{}.rm: {e}", pair.stem))?;
            let png = std::fs::read(&pair.png).map_err(|e| format!("{}.png: {e}", pair.stem))?;
            let device = decode_rgba(&png).map_err(|e| format!("{}.png: {e}", pair.stem))?;
            Ok(CalibPage { rm, device })
        })
        .collect()
}

/// What a fit of a directory found.
pub struct DirFit {
    /// One row per tool drawn in the pages, in tool order: the fit's report or why it failed.
    pub rows: Vec<(u32, Result<FitReport, String>)>,
    /// The new `pen-models.toml`, only when every row passed: the fitted values with the starting
    /// file's `version` + 1 (once, however many pens were fitted).
    pub toml: Option<String>,
}

/// Fits every pen drawn on `pages` with [`fit_pen`] (`max_evals` each) in [`fit_order`] (each pen
/// once, the erasers after the drawing pens whose strokes they show on), threading the file
/// through the fits, so each pen starts from the values the fits before it found.
pub fn fit_dir(pages: &[CalibPage], toml: &str, max_evals: u32) -> Result<DirFit, String> {
    let start = PenRegistry::from_toml(toml).map_err(|e| e.to_string())?;
    let version = start
        .version()
        .checked_add(1)
        .ok_or("version cannot be raised")?;
    let mut current = toml.to_owned();
    let mut rows = Vec::new();
    for tool in fit_order(toml, pages).map_err(|e| e.to_string())? {
        match fit_pen(&current, tool, pages, max_evals) {
            Ok((fitted, report)) => {
                current = fitted;
                rows.push((tool, Ok(report)));
            }
            Err(e) => rows.push((tool, Err(e.to_string()))),
        }
    }
    let passed = !rows.is_empty() && rows.iter().all(|(_, r)| r.as_ref().is_ok_and(|r| r.passed));
    let toml = if passed {
        Some(with_version(&current, version)?)
    } else {
        None
    };
    Ok(DirFit { rows, toml })
}

/// `toml` (a file [`fit_pen`] wrote) with its `version` line set to `version`, checked by parsing
/// the result.
fn with_version(toml: &str, version: u32) -> Result<String, String> {
    let mut seen = 0;
    let text: String = toml
        .split_inclusive('\n')
        .map(|line| {
            if line.starts_with("version = ") {
                seen += 1;
                format!("version = {version}\n")
            } else {
                line.to_owned()
            }
        })
        .collect();
    let parsed = PenRegistry::from_toml(&text).map_err(|e| e.to_string())?;
    if seen != 1 || parsed.version() != version {
        return Err("the fitted file's version line was not found".to_owned());
    }
    Ok(text)
}

/// What to draw for `pass` (the checklist's instruction).
fn instruction(pass: Pass) -> &'static str {
    match pass {
        Pass::SlowLines => "slow straight lines, left to right",
        Pass::FastLines => "fast straight lines",
        Pass::PressureRamp => "a pressure ramp, light to heavy",
        Pass::TiltSweep => "a tilt sweep, upright to flat",
        Pass::Circles => "three circles",
        Pass::Overlap => "two overlapping passes",
        Pass::Erase => "erase across the strokes",
    }
}

/// The on-screen checklist of the calibration passes (open decision 3 (b) of the M1 list: the
/// passes drawn freely in a notebook, one page per pen, rows as the box guide lays them out): an
/// introduction, then per guide page a heading and one line per box,
/// "Page p, row r (preset n), column c: <pass>: <instruction>" (1-based; the erase area's rows
/// say "no preset").
pub fn checklist() -> Vec<String> {
    let boxes = guide_layout();
    let pages = guide_pages();
    let mut out = vec![
        "Paperline pen calibration checklist (spec §8.5)".to_owned(),
        "In a new notebook on the tablet, draw one page per pen as listed: rows are the pen's \
         width presets, columns the passes, as in the box guide. Keep typed text, highlights, \
         images and renamed layers off these pages: the scrubber refuses them."
            .to_owned(),
        "Never erase on a pen page: if one goes wrong, draw it again on a new page. Erase only \
         on the two eraser pages, each on its own page (a crop that another pen's strokes reach \
         is left out of the fit)."
            .to_owned(),
        "Draw every pressure ramp in full, light to heavy, the ballpoint's too: the ramps feed \
         the gross-error check of the frozen pressure parameters and F5's re-derivation of what \
         the fit can identify."
            .to_owned(),
    ];
    for (p, page) in (0_u32..).zip(&pages) {
        let mine: Vec<&GuideBox> = boxes.iter().filter(|b| b.page == p).collect();
        let name = page
            .text
            .first()
            .and_then(|t| t.text.strip_prefix("Paperline pen calibration · "))
            .unwrap_or("");
        let mut tools: Vec<u32> = mine.iter().map(|b| b.tool).collect();
        tools.sort_unstable();
        tools.dedup();
        out.push(match tools.as_slice() {
            [6] => format!(
                "Page {}: {name} (tool 6): first draw three ballpoint strokes across each box, \
                 then erase across them",
                p + 1
            ),
            [8] => format!(
                "Page {}: {name} (tool 8): first draw three ballpoint strokes across each box, \
                 then select an area across them with the erase-area tool",
                p + 1
            ),
            _ => format!(
                "Page {}: {name} (tool {})",
                p + 1,
                tools.first().unwrap_or(&0)
            ),
        });
        for b in mine {
            let column = column_of(&boxes, b);
            let preset = if b.tool == 8 {
                "no preset".to_owned()
            } else {
                format!("preset {}", b.preset)
            };
            out.push(format!(
                "Page {}, row {} ({preset}), column {column}: {}: {}",
                p + 1,
                b.preset,
                b.pass,
                instruction(b.pass)
            ));
        }
    }
    out
}

/// `b`'s 1-based column: the boxes of its page and row to its left, plus one.
fn column_of(boxes: &[GuideBox], b: &GuideBox) -> usize {
    1 + boxes
        .iter()
        .filter(|o| o.page == b.page && o.preset == b.preset && o.rect.x < b.rect.x)
        .count()
}

/// The fit's result as a Markdown table, one row per tool:
/// `| tool | before | grid | after | held-out | threshold | evaluations | pass |` (scores to four
/// decimals; `grid` is the best grid point, before Nelder–Mead).
pub fn table(rows: &[(u32, Result<FitReport, String>)]) -> Vec<String> {
    let mut out = vec![
        "| tool | before | grid | after | held-out | threshold | evaluations | pass |".to_owned(),
        "|---|---|---|---|---|---|---|---|".to_owned(),
    ];
    for (tool, row) in rows {
        out.push(match row {
            Ok(r) => format!(
                "| {tool} | {:.4} | {:.4} | {:.4} | {:.4} | {} | {} | {} |",
                r.before,
                r.grid,
                r.after,
                r.held_out,
                r.threshold,
                r.evaluations,
                match (r.passed, r.gross_errors.is_empty()) {
                    (true, _) => "yes".to_owned(),
                    (false, true) => "no".to_owned(),
                    (false, false) => format!("no (gross: {})", r.gross_errors.join("; ")),
                }
            ),
            Err(e) => format!("| {tool} | error: {e} | | | | | | no |"),
        });
    }
    out
}
