// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask render-demo [dir]` (Task C11a): exports every synthetic render fixture as PDF,
//! PNG (113 dpi) and SVG, plus a two-page notebook as `.rmdoc`, into `dir`, then checks what it
//! wrote: every PDF re-opens in MuPDF with its page count (the encrypted one with its password,
//! the linked one with its links) and every font, graphics state and form its pages name
//! resolving to a real object, every PNG decodes at its page's size, every SVG holds an
//! `<svg` element and the bundle reads back byte for byte. It prints
//! `render-demo: <n> files, 0 errors, in <dir>`; a failure prints `render-demo: <file>: <reason>`
//! and the run exits 1.
//!
//! A developer tool that never ships: it panics with a message on a broken setup. Every input is
//! synthetic (pl-format fixtures, pl-testkit PDFs, a generated checkerboard).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mupdf::Document;
use mupdf::pdf::PdfDocument;
use pl_format::fixtures;
use pl_format::ids::{Hash, PageId};
use pl_render::export::{ExportFormat, ExportJob, ExportPage, ExportedFile, export, export_rmdoc};
use pl_render::geom::{
    Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PdfPageBox,
};
use pl_render::pens::PenRegistry;
use pl_render::template_draw::builtin_template;
use pl_render::vector::{FontFace, FontSet, TextLine};
use pl_testkit::pdf;
use zeroize::Zeroizing;

/// The encrypted fixture's synthetic password.
const PASSWORD: &str = "synthetic-pass";
/// PNG resolution: a note page (1404 units at 226 dpi) comes out 702 px wide, as its golden.
const PNG_DPI: u32 = 113;

/// One fixture: its pages and, for PDF-backed pages, the source PDF.
struct Fixture {
    name: &'static str,
    source: Option<Vec<u8>>,
    password: Option<&'static str>,
    pages: Vec<ExportPage>,
    /// The exported PDF's first page must carry the source's URI link and internal link.
    links: bool,
}

fn base(geometry: PageGeometry, background: Background, rm: Option<Vec<u8>>) -> ExportPage {
    ExportPage {
        desc: PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::nil()),
            number: 1,
            geometry,
            rm: None,
            template: None,
            background,
        },
        rm_bytes: rm.map(Arc::from),
        template: None,
        text: Vec::new(),
        hide_template: false,
        anchors: Vec::new(),
        images: Vec::new(),
    }
}

fn note(rm: Option<Vec<u8>>) -> ExportPage {
    base(PageGeometry::note(NOTE_W, NOTE_H), Background::None, rm)
}

/// The `.rm` of page 0 of A9's annotated PDF shell: a highlighter stroke, a glyph highlight and
/// a ballpoint stroke.
fn annotated_rm() -> Vec<u8> {
    fixtures::pdf_shell(3, b"%PDF placeholder".to_vec(), 1, &[0])
        .files
        .into_iter()
        .find(|(n, _)| n.ends_with(".rm"))
        .expect("render-demo: the annotated PDF shell has a .rm")
        .1
}

/// Page `n` of a PDF whose box is `b`, with the annotated `.rm` on it.
fn pdf_page(n: u32, b: PdfPageBox) -> ExportPage {
    base(
        PageGeometry::pdf_backed(n, &b),
        Background::Pdf {
            source: Hash::EMPTY_SHA256,
            page: n,
        },
        Some(annotated_rm()),
    )
}

fn letter(n: u32) -> ExportPage {
    pdf_page(
        n,
        PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        },
    )
}

fn typed_lines() -> Vec<TextLine> {
    let line = |x, baseline_y, size_px, font, text: &str, strike| TextLine {
        x,
        baseline_y,
        size_px,
        font,
        text: text.to_owned(),
        strike,
    };
    vec![
        line(
            -600.0,
            200.0,
            64.0,
            FontFace::SerifRegular,
            "Placeholder title",
            false,
        ),
        line(
            -600.0,
            300.0,
            46.0,
            FontFace::SerifBold,
            "Placeholder heading",
            false,
        ),
        line(
            -600.0,
            380.0,
            32.0,
            FontFace::PlexRegular,
            "Body text in the sans face.",
            false,
        ),
        line(
            -552.0,
            450.0,
            32.0,
            FontFace::PlexItalic,
            "A checked item",
            true,
        ),
    ]
}

/// A 64 × 64 blue-and-white checkerboard PNG (8-pixel squares): the synthetic image asset.
fn checkerboard_png() -> Vec<u8> {
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = (0..64 * 64)
            .flat_map(|i| {
                if (i % 64 / 8 + i / 64 / 8) % 2 == 0 {
                    [40, 90, 200, 255]
                } else {
                    [255, 255, 255, 255]
                }
            })
            .collect();
        enc.write_header()
            .and_then(|mut w| w.write_image_data(&data))
            .expect("render-demo: encode the checkerboard");
    }
    png_bytes
}

fn image_page() -> ExportPage {
    let rm = fixtures::image_page(5);
    let file = pl_format::rm::file::RmFile::parse(&rm).expect("render-demo: image page parses");
    let scene = file.scene().expect("render-demo: image page scene");
    let ink = pl_render::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0);
    let asset = ink
        .images
        .first()
        .expect("render-demo: the image page places an image")
        .asset;
    let mut page = note(Some(rm.clone()));
    page.images = vec![(asset, Arc::from(checkerboard_png()))];
    page
}

fn fixtures() -> Vec<Fixture> {
    let notes = |name, pages| Fixture {
        name,
        source: None,
        password: None,
        pages,
        links: false,
    };
    let templates = ["P Lines medium", "P Grid margin med", "P Dots M"]
        .into_iter()
        .map(|name| {
            let mut page = note(None);
            page.template = Some(builtin_template(name, NOTE_W, NOTE_H));
            page
        })
        .collect();
    let mut typed = note(None);
    typed.text = typed_lines();
    let rotated = [0_u16, 90, 180, 270]
        .into_iter()
        .enumerate()
        .map(|(i, rotate)| {
            pdf_page(
                i as u32,
                PdfPageBox {
                    crop_w_pt: 540.0,
                    crop_h_pt: 696.0,
                    rotate,
                },
            )
        })
        .collect();
    vec![
        notes("pen_matrix", vec![note(Some(fixtures::pen_matrix_page(1)))]),
        notes(
            "dense_20000",
            vec![note(Some(fixtures::dense_page(1, 20_000)))],
        ),
        notes("typed_lines", vec![typed]),
        notes("templates", templates),
        Fixture {
            name: "pdf_text_annotated",
            source: Some(pdf::text_pdf(1, 612.0, 792.0, 1)),
            password: None,
            pages: vec![letter(0)],
            links: false,
        },
        Fixture {
            name: "pdf_rotated_cropped",
            source: Some(pdf::rotated_cropped_pdf(1)),
            password: None,
            pages: rotated,
            links: false,
        },
        Fixture {
            name: "epub_style_annotated",
            source: Some(pdf::epub_style_pdf(1, 1)),
            password: None,
            pages: vec![pdf_page(
                0,
                PdfPageBox {
                    crop_w_pt: 445.0,
                    crop_h_pt: 594.0,
                    rotate: 0,
                },
            )],
            links: false,
        },
        Fixture {
            name: "linked",
            source: Some(pdf::linked_pdf(1)),
            password: None,
            pages: (0..3).map(letter).collect(),
            links: true,
        },
        Fixture {
            name: "encrypted",
            source: Some(pdf::encrypted_pdf(PASSWORD, 1)),
            password: Some(PASSWORD),
            pages: (0..2).map(letter).collect(),
            links: false,
        },
        notes("image_page", vec![image_page()]),
    ]
}

/// What one written file must satisfy.
enum Expect {
    /// A PDF of this many pages, opened with the password if one is given.
    Pdf {
        pages: i32,
        password: Option<&'static str>,
        links: bool,
    },
    /// A PNG of this many pixels.
    Png { width: u32, height: u32 },
    /// An SVG.
    Svg,
    /// A `.rmdoc` holding exactly these files.
    Rmdoc(Vec<(String, Vec<u8>)>),
}

/// Every `/Font`, `/ExtGState` and `/XObject` resource of page `n` names a real object (a
/// dictionary, a stream for an XObject), never `null`. MuPDF draws a page whose font went missing
/// with a stand-in, so only this check sees such a file lose its text in other viewers.
fn resources_resolve(pdf: &PdfDocument, n: i32) -> Result<(), String> {
    let e = |e: mupdf::Error| e.to_string();
    let Some(res) = pdf
        .find_page(n)
        .map_err(e)?
        .get_dict_inheritable("Resources")
        .map_err(e)?
    else {
        return Ok(());
    };
    for kind in ["Font", "ExtGState", "XObject"] {
        let Some(sub) = res.get_dict(kind).map_err(e)? else {
            continue;
        };
        for i in 0..sub.dict_len().map_err(e)? {
            let i = i32::try_from(i).map_err(|_| "too many resources".to_owned())?;
            let name = sub
                .get_dict_key(i)
                .map_err(e)?
                .and_then(|k| k.as_name().ok())
                .map(|k| String::from_utf8_lossy(&k).into_owned())
                .unwrap_or_default();
            let ok = match sub.get_dict_val(i).map_err(e)? {
                Some(v) if kind == "XObject" => v.is_stream().map_err(e)?,
                Some(v) => v.is_dict().map_err(e)?,
                None => false,
            };
            if !ok {
                return Err(format!("page {}: /{kind} /{name} names no object", n + 1));
            }
        }
    }
    Ok(())
}

/// Checks one file; the reason it fails.
fn verify(path: &Path, expect: &Expect) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("unreadable: {e}"))?;
    match expect {
        Expect::Pdf {
            pages,
            password,
            links,
        } => {
            let mut doc = Document::open(path).map_err(|e| format!("MuPDF cannot open it: {e}"))?;
            let locked = doc.needs_password().map_err(|e| e.to_string())?;
            match (locked, password) {
                (true, Some(p)) => {
                    if !doc.authenticate(p).map_err(|e| e.to_string())? {
                        return Err("the session password does not open it".to_owned());
                    }
                }
                (true, None) => return Err("encrypted, but its source was not".to_owned()),
                (false, Some(_)) => return Err("open, but keep_password was asked".to_owned()),
                (false, None) => {}
            }
            let count = doc.page_count().map_err(|e| e.to_string())?;
            if count != *pages {
                return Err(format!("{count} pages, expected {pages}"));
            }
            for n in 0..count {
                doc.load_page(n)
                    .and_then(|p| p.bounds())
                    .map_err(|e| format!("page {n}: {e}"))?;
            }
            if *links {
                let found: Vec<_> = doc
                    .load_page(0)
                    .and_then(|p| p.links().map(Iterator::collect::<Vec<_>>))
                    .map_err(|e| format!("links: {e}"))?;
                let uri = found.iter().any(|l| l.uri == pdf::LINK_URI);
                let internal = found
                    .iter()
                    .any(|l| l.dest.is_some_and(|d| d.loc.page_number == 2));
                if !(uri && internal) {
                    return Err(format!(
                        "links lost (URI {uri}, internal to page 3 {internal})"
                    ));
                }
            }
            let pdf = PdfDocument::try_from(doc).map_err(|e| format!("not a PDF: {e}"))?;
            for n in 0..count {
                resources_resolve(&pdf, n)?;
            }
            Ok(())
        }
        Expect::Png { width, height } => {
            if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err("no PNG signature".to_owned());
            }
            let info = png::Decoder::new(std::io::Cursor::new(&bytes))
                .read_info()
                .map_err(|e| format!("does not decode: {e}"))?
                .info()
                .size();
            if info != (*width, *height) {
                return Err(format!(
                    "{}x{} pixels, expected {width}x{height}",
                    info.0, info.1
                ));
            }
            Ok(())
        }
        Expect::Svg => {
            if String::from_utf8_lossy(&bytes).contains("<svg") {
                Ok(())
            } else {
                Err("no <svg element".to_owned())
            }
        }
        Expect::Rmdoc(files) => {
            let back = pl_format::rmdoc::read_rmdoc(&bytes)
                .map_err(|e| format!("does not read back: {e}"))?;
            if &back == files {
                Ok(())
            } else {
                Err("its files differ from the notebook's".to_owned())
            }
        }
    }
}

/// The pixel size a page exports to at [`PNG_DPI`], rounded as the PNG writer rounds it.
fn png_size(page: &ExportPage) -> (u32, u32) {
    let scale = f64::from(PNG_DPI as f32 / 72.0);
    let edge = |pt: f32| (f64::from(pt) * scale).round().max(1.0) as u32;
    let g = &page.desc.geometry;
    (edge(g.width_pt), edge(g.height_pt))
}

fn main() -> ExitCode {
    let Some(out) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: render_demo <out_dir>");
        return ExitCode::from(2);
    };
    std::fs::create_dir_all(&out).expect("render-demo: create the output directory");
    let sources = tempfile::tempdir().expect("render-demo: temporary directory");
    let pens = PenRegistry::builtin();
    let cancel = AtomicBool::new(false);
    let mut written: Vec<(PathBuf, Expect)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for f in fixtures() {
        let source_pdf = f.source.as_ref().map(|bytes| {
            let p = sources.path().join(format!("{}.pdf", f.name));
            std::fs::write(&p, bytes).expect("render-demo: write a source PDF");
            p
        });
        let sizes: Vec<(u32, u32)> = f.pages.iter().map(png_size).collect();
        for format in [
            ExportFormat::Pdf,
            ExportFormat::Png { dpi: PNG_DPI },
            ExportFormat::Svg,
        ] {
            let ext = match format {
                ExportFormat::Pdf => "pdf",
                ExportFormat::Png { .. } => "png",
                ExportFormat::Svg => "svg",
            };
            let dest = out.join(format!("{}.{ext}", f.name));
            let job = ExportJob {
                source_pdf: source_pdf.clone(),
                password: f.password.map(|p| Zeroizing::new(p.to_owned())),
                keep_password: f.password.is_some(),
                pages: f.pages.clone(),
                fonts: FontSet::default(),
                format,
                dest: dest.clone(),
            };
            let files = match export(&job, &pens, &|_, _| {}, &cancel) {
                Ok(files) => files,
                Err(e) => {
                    errors.push(format!(
                        "render-demo: {}: export failed: {e}",
                        dest.display()
                    ));
                    continue;
                }
            };
            let expected = if format == ExportFormat::Pdf {
                1
            } else {
                f.pages.len()
            };
            if files.len() != expected {
                errors.push(format!(
                    "render-demo: {}: {} files written, expected {expected}",
                    dest.display(),
                    files.len()
                ));
            }
            for (i, ExportedFile { path, approximated }) in files.into_iter().enumerate() {
                if approximated {
                    errors.push(format!(
                        "render-demo: {}: drawn approximately",
                        path.display()
                    ));
                }
                let expect = match format {
                    ExportFormat::Pdf => Expect::Pdf {
                        pages: f.pages.len() as i32,
                        password: f.password,
                        links: f.links,
                    },
                    ExportFormat::Png { .. } => {
                        let (width, height) = sizes.get(i).copied().unwrap_or_default();
                        Expect::Png { width, height }
                    }
                    ExportFormat::Svg => Expect::Svg,
                };
                written.push((path, expect));
            }
        }
    }

    let notebook = fixtures::notebook(
        7,
        2,
        &fixtures::PageSpec {
            strokes: 3,
            points_per_stroke: 5,
            layers: 1,
            text: false,
            template: "Blank",
        },
    );
    let mut files = Vec::new();
    for (i, (name, bytes)) in notebook.files.iter().enumerate() {
        let p = sources.path().join(format!("blob{i}"));
        std::fs::write(&p, bytes).expect("render-demo: write a notebook file");
        files.push((name.clone(), p));
    }
    let bundle = out.join("notebook.rmdoc");
    match export_rmdoc(&files, &bundle) {
        Ok(()) => written.push((bundle, Expect::Rmdoc(notebook.files))),
        Err(e) => errors.push(format!(
            "render-demo: {}: export failed: {e}",
            bundle.display()
        )),
    }

    for (path, expect) in &written {
        if let Err(reason) = verify(path, expect) {
            errors.push(format!("render-demo: {}: {reason}", path.display()));
        }
    }
    for e in &errors {
        eprintln!("{e}");
    }
    println!(
        "render-demo: {} files, {} errors, in {}",
        written.len(),
        errors.len(),
        out.display()
    );
    if errors.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
