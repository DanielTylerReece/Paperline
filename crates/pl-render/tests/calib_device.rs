// SPDX-License-Identifier: AGPL-3.0-or-later
//! Device calibration goldens (spec §8.5 step 6, §15.6; Task F5a, filled by F5b): every
//! `page-NN.rm` + `page-NN.png` pair in `tests/calibration/` is scrubbed (the `.rm` is what
//! `scrub_rm` makes of it, so its authors are the synthetic identities; the PNG has no ancillary
//! chunk and is 1404 × 1872, one pixel per page unit), and every pen drawn on the pages passes
//! C11b's calibration rule with the committed `pen-models.toml`: `score_pen` (index CA61), so the
//! held-out crops, the per-pen thresholds of spike #6 (which replace the single 0.95) and the
//! gross-error check of the frozen parameters are exactly the fit's. Held-out crops follow C11b's
//! rule: the pen's crops that no other pen's strokes reach, ordered by (page, y, x), every fourth
//! one (index % 4 == 3) held out, the last one when there are fewer than four.
//!
//! With no pairs yet it passes with a message. After the per-pen lines it prints
//! `calib_device: drawing pens with device goldens: <n> of 9` and, when any pen of the file is
//! drawn on no page, `calib_device: no device goldens for <pens>`; the M1 exit check (F7c) requires
//! 9 of 9. The erasers are scored when the pages hold their lines (the tablet may remove erased
//! strokes instead, F5b's finding). The scoring test renders every page per pen, so it runs in
//! release builds only (the nightly `calib` job; F5b and F7c run it with `--release`); the scrub
//! check, the privacy guard, runs in every build.
//! The listing takes `.gitkeep` and `page-NN` pairs only (NN two or three digits, as
//! `calib_collect` names them): any other entry, a lone half of a pair, a link or a folder fails
//! it, so no tablet id or notebook name is ever committed as a file name.

#[path = "support/calib_tools.rs"]
mod calib_tools;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use pl_format::fixtures;
use pl_render::export::{RgbaImage, render_page_cpu};
use pl_render::golden::calib::{CalibPage, fit_order, note_page, score_pen, scrub_rm};
use pl_render::pens::PenRegistry;
use pl_render::vector::FontSet;

const PENS_TOML: &str = include_str!("../pen-models.toml");

/// The calibration page: one pixel per page unit of a note page.
const PAGE: (u32, u32) = (1404, 1872);

/// One committed calibration pair.
struct Pair {
    /// `page-NN`.
    stem: String,
    /// The `.rm` bytes.
    rm: Vec<u8>,
    /// The `.png` bytes, the tablet's rendering of the page.
    png: Vec<u8>,
}

/// What the pen check found.
struct PenCheck {
    /// One `calib_device: <pen>: …` line per pen drawn, in fit order.
    lines: Vec<String>,
    /// One `<pen>: …` entry per pen that failed or could not be scored.
    failures: Vec<String>,
    /// The pens of the pen file drawn on no page.
    missing: Vec<String>,
}

/// `page-` and two or three digits.
fn page_stem(stem: &str) -> bool {
    stem.strip_prefix("page-")
        .is_some_and(|d| (2..=3).contains(&d.len()) && d.bytes().all(|c| c.is_ascii_digit()))
}

/// The pairs in `dir`, sorted by stem. A regular file `.gitkeep` is skipped; every other entry
/// must be a regular file `page-NN.rm` or `page-NN.png` with its partner, else the first
/// offending entry is named.
fn committed(dir: &Path) -> Result<Vec<Pair>, String> {
    let mut names = std::fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|e| e.map(|e| e.file_name()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    names.sort();
    let (mut rms, mut pngs) = (BTreeSet::new(), BTreeSet::new());
    for name in &names {
        let shown = Path::new(name).display().to_string();
        let regular = std::fs::symlink_metadata(dir.join(name))
            .map_err(|e| format!("{shown}: {e}"))?
            .file_type()
            .is_file();
        if regular && name == ".gitkeep" {
            continue;
        }
        let parsed = name.to_str().and_then(|n| {
            n.strip_suffix(".rm")
                .map(|s| (s, true))
                .or_else(|| n.strip_suffix(".png").map(|s| (s, false)))
        });
        match parsed {
            Some((stem, true)) if regular && page_stem(stem) => rms.insert(stem.to_owned()),
            Some((stem, false)) if regular && page_stem(stem) => pngs.insert(stem.to_owned()),
            _ => return Err(format!("{shown}: not a calibration page")),
        };
    }
    if let Some(lone) = rms.symmetric_difference(&pngs).next() {
        return Err(if rms.contains(lone) {
            format!("{lone}.rm: no {lone}.png partner")
        } else {
            format!("{lone}.png: no {lone}.rm partner")
        });
    }
    rms.into_iter()
        .map(|stem| {
            let read = |ext: &str| {
                std::fs::read(dir.join(format!("{stem}.{ext}")))
                    .map_err(|e| format!("{stem}.{ext}: {e}"))
            };
            Ok(Pair {
                rm: read("rm")?,
                png: read("png")?,
                stem,
            })
        })
        .collect()
}

/// The chunk types of `png` in order, or `None` when it is not a well-formed PNG (signature,
/// chunk lengths, IEND last with nothing after it).
fn chunk_types(png: &[u8]) -> Option<Vec<[u8; 4]>> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if png.get(..8)? != SIGNATURE {
        return None;
    }
    let (mut at, mut out) = (8_usize, Vec::new());
    loop {
        let len = u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?) as usize;
        let kind: [u8; 4] = png.get(at + 4..at + 8)?.try_into().ok()?;
        at = at.checked_add(12)?.checked_add(len)?;
        if at > png.len() {
            return None;
        }
        out.push(kind);
        if kind == *b"IEND" {
            return (at == png.len()).then_some(out);
        }
    }
}

/// What keeps each pair of `pairs` from being a committable calibration golden, `.rm` before
/// `.png`: an `.rm` that does not scrub or that scrubbing would change; a `.png` that is not a
/// well-formed PNG, holds a chunk other than IHDR, IDAT and IEND (the first such is named), does
/// not decode, or is not 1404 × 1872.
fn scrub_problems(pairs: &[Pair]) -> Vec<String> {
    let mut out = Vec::new();
    for p in pairs {
        match scrub_rm(&p.rm) {
            Ok(clean) if clean == p.rm => {}
            Ok(_) => out.push(format!(
                "{}.rm: not scrubbed (run cargo xtask calib-scrub on the pairs)",
                p.stem
            )),
            Err(e) => out.push(format!("{}.rm: {e}", p.stem)),
        }
        let Some(chunks) = chunk_types(&p.png) else {
            out.push(format!("{}.png: not a PNG", p.stem));
            continue;
        };
        if let Some(extra) = chunks
            .iter()
            .find(|c| !matches!(*c, b"IHDR" | b"IDAT" | b"IEND"))
        {
            out.push(format!(
                "{}.png: chunk {} (run cargo xtask calib-scrub on the pairs)",
                p.stem,
                String::from_utf8_lossy(extra)
            ));
            continue;
        }
        match calib_tools::decode_rgba(&p.png) {
            Ok(img) if (img.width, img.height) == PAGE => {}
            Ok(img) => out.push(format!(
                "{}.png: {} x {}, not 1404 x 1872 (one pixel per page unit)",
                p.stem, img.width, img.height
            )),
            Err(e) => out.push(format!("{}.png: {e}", p.stem)),
        }
    }
    out
}

/// The pens of a pen file in file order: each table with a `tools` list, its name with spaces
/// for underscores, and its tool ids.
fn pen_tables(toml: &str) -> Vec<(String, Vec<u32>)> {
    let Ok(file) = toml::from_str::<toml::Table>(toml) else {
        return Vec::new();
    };
    let mut pens: Vec<(usize, String, Vec<u32>)> = file
        .iter()
        .filter_map(|(key, value)| {
            let tools = value
                .get("tools")?
                .as_array()?
                .iter()
                .map(|t| t.as_integer().and_then(|i| u32::try_from(i).ok()))
                .collect::<Option<Vec<u32>>>()?;
            let at = toml.find(&format!("\n[{key}]")).unwrap_or(usize::MAX);
            Some((at, key.replace('_', " "), tools))
        })
        .collect();
    pens.sort();
    pens.into_iter()
        .map(|(_, name, tools)| (name, tools))
        .collect()
}

/// Scores every pen drawn on `pairs` against its device renderings with the pen file `toml`
/// (`score_pen`, one pen at a time in `fit_order`), as the committed-golden check does.
fn pen_check(pairs: &[Pair], toml: &str) -> Result<PenCheck, String> {
    let pages = pairs
        .iter()
        .map(|p| {
            Ok(CalibPage {
                rm: p.rm.clone(),
                device: calib_tools::decode_rgba(&p.png)
                    .map_err(|e| format!("{}.png: {e}", p.stem))?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let tables = pen_tables(toml);
    let order = fit_order(toml, &pages).map_err(|e| e.to_string())?;
    let mut check = PenCheck {
        lines: Vec::new(),
        failures: Vec::new(),
        missing: tables
            .iter()
            .filter(|(_, tools)| !tools.iter().any(|t| order.contains(t)))
            .map(|(name, _)| name.clone())
            .collect(),
    };
    for tool in order {
        let pen = tables
            .iter()
            .find(|(_, tools)| tools.contains(&tool))
            .map_or_else(|| format!("tool {tool}"), |(name, _)| name.clone());
        match score_pen(toml, tool, &pages) {
            Ok(r) => {
                let gross = if r.gross_errors.is_empty() {
                    String::new()
                } else {
                    format!(" (gross: {})", r.gross_errors.join("; "))
                };
                let verdict = if r.passed { "pass" } else { "FAIL" };
                check.lines.push(format!(
                    "calib_device: {pen}: held-out {:.4}, threshold {:.2}, {verdict}{gross}",
                    r.held_out, r.threshold
                ));
                if !r.passed {
                    check.failures.push(format!(
                        "{pen}: held-out {:.4} against threshold {:.2}{gross}",
                        r.held_out, r.threshold
                    ));
                }
            }
            Err(e) => {
                check
                    .lines
                    .push(format!("calib_device: {pen}: not scored: {e}"));
                check.failures.push(format!("{pen}: {e}"));
            }
        }
    }
    Ok(check)
}

/// The pens that draw ink: every table of the pen file but the two erasers.
fn drawing_pens(toml: &str) -> Vec<String> {
    pen_tables(toml)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name != "eraser" && name != "erase area")
        .collect()
}

/// The machine-checkable summary of a pen check (F7c's exit check reads the first line):
/// `calib_device: drawing pens with device goldens: <n> of <m>`, then, when any pen of the file
/// is drawn on no page, `calib_device: no device goldens for <pens>` (the erasers included: the
/// tablet may store no lines for them).
fn summary_lines(check: &PenCheck, toml: &str) -> Vec<String> {
    let drawing = drawing_pens(toml);
    let present = drawing
        .iter()
        .filter(|p| !check.missing.contains(p))
        .count();
    let mut out = vec![format!(
        "calib_device: drawing pens with device goldens: {present} of {}",
        drawing.len()
    )];
    if !check.missing.is_empty() {
        out.push(format!(
            "calib_device: no device goldens for {}",
            check.missing.join(", ")
        ));
    }
    out
}

fn calibration_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/calibration")
}

#[test]
fn committed_calibration_pages_are_scrubbed() {
    let pairs = committed(&calibration_dir()).unwrap();
    let problems = scrub_problems(&pairs);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "release only (renders every page per pen): the nightly calib job runs it; locally cargo nextest run --locked --release -p pl-render --test calib_device --no-capture"
)]
fn every_pen_present_meets_the_calibration_threshold() {
    let pairs = committed(&calibration_dir()).unwrap();
    if pairs.is_empty() {
        println!("calib_device: no device goldens yet (Task F5b)");
        return;
    }
    let check = pen_check(&pairs, PENS_TOML).unwrap();
    for line in &check.lines {
        println!("{line}");
    }
    for line in summary_lines(&check, PENS_TOML) {
        println!("{line}");
    }
    assert!(check.failures.is_empty(), "{:#?}", check.failures);
}

// --- The checks themselves, on synthetic pairs (spec §15.2: synthetic data only) -----------------

/// `png` bytes of `img` as an 8-bit greyscale PNG of its darkest channel: what `calib_fb` makes
/// of a grey framebuffer, the tablet's own rendering of a page.
fn grey_png(img: &RgbaImage) -> Vec<u8> {
    let grey: Vec<u8> = img
        .data
        .chunks(4)
        .map(|p| p[0].min(p[1]).min(p[2]))
        .collect();
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.width, img.height);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&grey).unwrap();
    }
    out
}

/// A white page as a greyscale PNG of `w` × `h`.
fn white_png(w: u32, h: u32) -> Vec<u8> {
    grey_png(&RgbaImage {
        width: w,
        height: h,
        data: vec![255; w as usize * h as usize * 4],
        approximated: false,
    })
}

/// A scrubbed synthetic page of `tool` (`strokes` strokes of 40 points) and Paperline's own
/// rendering of it with the bundled pen file.
fn page(seed: u64, tool: u32, strokes: u32) -> (Vec<u8>, RgbaImage) {
    let rm = scrub_rm(&fixtures::pen_page(seed, tool, strokes, 40)).unwrap();
    let pens = PenRegistry::from_toml(PENS_TOML).unwrap();
    let device = render_page_cpu(&note_page(&rm), &pens, &FontSet::default(), None, 1404).unwrap();
    (rm, device)
}

fn write(dir: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(dir.join(name), bytes).unwrap();
}

#[test]
fn the_pen_file_names_the_nine_pens_and_both_erasers() {
    let tables = pen_tables(PENS_TOML);
    let want: [(&str, &[u32]); 11] = [
        ("ballpoint", &[2, 15]),
        ("fineliner", &[4, 17]),
        ("marker", &[3, 16]),
        ("pencil", &[1, 14]),
        ("mechanical pencil", &[7, 13]),
        ("paintbrush", &[0, 12]),
        ("calligraphy", &[21]),
        ("highlighter", &[5, 18]),
        ("shader", &[23]),
        ("eraser", &[6]),
        ("erase area", &[8]),
    ];
    let got: Vec<(&str, &[u32])> = tables
        .iter()
        .map(|(n, t)| (n.as_str(), t.as_slice()))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn the_listing_takes_page_pairs_and_the_gitkeep_only() {
    let png = white_png(4, 2);
    let rm = scrub_rm(&fixtures::pen_page(1, 17, 2, 10)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), ".gitkeep", b"");
    assert_eq!(
        committed(dir.path()).unwrap().len(),
        0,
        "the empty directory"
    );
    write(dir.path(), "page-02.rm", &rm);
    write(dir.path(), "page-02.png", &png);
    write(dir.path(), "page-01.rm", &rm);
    write(dir.path(), "page-01.png", &png);
    let pairs = committed(dir.path()).unwrap();
    let stems: Vec<&str> = pairs.iter().map(|p| p.stem.as_str()).collect();
    assert_eq!(stems, ["page-01", "page-02"]);
    assert_eq!(
        (pairs[0].rm.as_slice(), pairs[0].png.as_slice()),
        (rm.as_slice(), png.as_slice())
    );
    let refused = |extra: &dyn Fn(&Path), expect: &str| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitkeep", b"");
        write(dir.path(), "page-01.rm", &rm);
        write(dir.path(), "page-01.png", &png);
        extra(dir.path());
        match committed(dir.path()) {
            Ok(_) => panic!("{expect}: accepted"),
            Err(e) => assert_eq!(e, expect),
        }
    };
    refused(
        &|d| write(d, "page-03.rm", &rm),
        "page-03.rm: no page-03.png partner",
    );
    refused(
        &|d| write(d, "page-04.png", &png),
        "page-04.png: no page-04.rm partner",
    );
    refused(
        &|d| write(d, "notes.txt", b"x"),
        "notes.txt: not a calibration page",
    );
    refused(
        &|d| write(d, ".directory", b"x"),
        ".directory: not a calibration page",
    );
    for stem in [
        "ballpoint-1",
        "page-1",
        "page-0001",
        "Page-05",
        "0123abcd-4567-4890-abcd-0123456789ab",
    ] {
        refused(
            &|d| {
                write(d, &format!("{stem}.rm"), &rm);
                write(d, &format!("{stem}.png"), &png);
            },
            &format!("{stem}.png: not a calibration page"),
        );
    }
    refused(
        &|d| {
            write(d, "page-05.png", &png);
            std::os::unix::fs::symlink(d.join("page-01.rm"), d.join("page-05.rm")).unwrap();
        },
        "page-05.rm: not a calibration page",
    );
    refused(
        &|d| std::fs::create_dir(d.join("page-06.rm")).unwrap(),
        "page-06.rm: not a calibration page",
    );
}

#[test]
fn the_scrub_check_names_every_unscrubbed_file() {
    let page_png = white_png(1404, 1872);
    let rm = scrub_rm(&fixtures::pen_page(2, 17, 2, 10)).unwrap();
    let clean = Pair {
        stem: "page-01".into(),
        rm: rm.clone(),
        png: page_png.clone(),
    };
    assert_eq!(scrub_problems(&[clean]), Vec::<String>::new());
    // A foreign author id: the scrubber would rewrite the page.
    let foreign = {
        let mut r = fixtures::pen_page(2, 17, 2, 10);
        let author = 0x5a5a5a5a_0000_4000_8000_00000000000a_u128.to_be_bytes();
        let at = r
            .windows(16)
            .position(|w| w == author)
            .expect("the fixture names author A");
        r[at] ^= 0xff;
        r
    };
    // A text chunk, as a screenshot tool writes.
    let texted = {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 1404, 1872);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.add_text_chunk("Software".to_owned(), "synthetic".to_owned())
            .unwrap();
        enc.write_header()
            .unwrap()
            .write_image_data(&vec![255; 1404 * 1872])
            .unwrap();
        out
    };
    let pairs = [
        Pair {
            stem: "page-01".into(),
            rm: foreign,
            png: page_png.clone(),
        },
        Pair {
            stem: "page-02".into(),
            rm: rm.clone(),
            png: texted,
        },
        Pair {
            stem: "page-03".into(),
            rm: rm.clone(),
            png: white_png(1872, 1404),
        },
        Pair {
            stem: "page-04".into(),
            rm: b"not a page".to_vec(),
            png: b"not a png".to_vec(),
        },
        Pair {
            stem: "page-05".into(),
            rm: fixtures::typed_text_page(1),
            png: page_png[..page_png.len() - 20].to_vec(),
        },
    ];
    let problems = scrub_problems(&pairs);
    let want_prefixes = [
        "page-01.rm: not scrubbed",
        "page-02.png: chunk tEXt",
        "page-03.png: 1872 x 1404",
        "page-04.rm: ",
        "page-04.png: not a PNG",
        "page-05.rm: ",
        "page-05.png: not a PNG",
    ];
    assert_eq!(problems.len(), want_prefixes.len(), "{problems:#?}");
    for (p, want) in problems.iter().zip(want_prefixes) {
        assert!(p.starts_with(want), "{p} (want {want}…)");
    }
}

#[test]
fn the_pen_check_passes_a_true_device_and_fails_a_blank_one() {
    // Two fineliner pages whose "device" is Paperline's own rendering through a grey framebuffer.
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), ".gitkeep", b"");
    for (i, seed) in [(1, 61), (2, 62)] {
        let (rm, device) = page(seed, 17, 12);
        write(dir.path(), &format!("page-0{i}.rm"), &rm);
        write(dir.path(), &format!("page-0{i}.png"), &grey_png(&device));
    }
    let pairs = committed(dir.path()).unwrap();
    assert_eq!(scrub_problems(&pairs), Vec::<String>::new());
    let check = pen_check(&pairs, PENS_TOML).unwrap();
    assert_eq!(check.lines.len(), 1, "{:?}", check.lines);
    assert!(
        check.lines[0].starts_with("calib_device: fineliner: held-out 1.0000, threshold "),
        "{}",
        check.lines[0]
    );
    assert!(check.failures.is_empty(), "{:?}", check.failures);
    assert_eq!(check.missing.len(), 10, "{:?}", check.missing);
    assert!(!check.missing.iter().any(|m| m == "fineliner"));
    // The summary F7c's exit check reads: drawing pens only, the erasers listed when absent.
    assert_eq!(
        summary_lines(&check, PENS_TOML),
        [
            "calib_device: drawing pens with device goldens: 1 of 9",
            "calib_device: no device goldens for ballpoint, marker, pencil, mechanical pencil, \
             paintbrush, calligraphy, highlighter, shader, eraser, erase area",
        ]
    );

    // The same pages against a blank device fail.
    let blank: Vec<Pair> = pairs
        .iter()
        .map(|p| Pair {
            stem: p.stem.clone(),
            rm: p.rm.clone(),
            png: white_png(1404, 1872),
        })
        .collect();
    let check = pen_check(&blank, PENS_TOML).unwrap();
    assert!(
        check.lines[0].starts_with("calib_device: fineliner: held-out 0.0000"),
        "{}",
        check.lines[0]
    );
    assert_eq!(check.failures.len(), 1, "{:?}", check.failures);
    assert!(
        check.failures[0].starts_with("fineliner: "),
        "{}",
        check.failures[0]
    );
}

#[test]
fn a_pen_the_check_cannot_score_fails_with_the_reason() {
    // One stroke of one pen on one page: one crop, and a pen with parameters needs two.
    let (rm, device) = page(71, 15, 1);
    let pairs = [Pair {
        stem: "page-01".into(),
        rm,
        png: grey_png(&device),
    }];
    let check = pen_check(&pairs, PENS_TOML).unwrap();
    assert_eq!(check.failures.len(), 1, "{:?}", check.failures);
    assert!(
        check.failures[0].starts_with("ballpoint: ") && check.failures[0].contains("needed"),
        "{}",
        check.failures[0]
    );
}
