// SPDX-License-Identifier: AGPL-3.0-or-later
//! PDF export (spec §8.10; EXP-01, EXP-03, EXP-04): original PDF pages grafted as vector, note
//! pages as new pages, and on each page Paperline's overlay written as a content stream with real
//! text, transparency groups and soft masks. Task C10b.
//!
//! - **Pages.** A page whose vector page draws its PDF page is grafted from the source
//!   (`PdfDocument::insert_pdf`, one page per call in `job.pages` order), so its content, fonts and
//!   resources stay vector and byte-faithful; its old content is wrapped in `q … Q`. Any other page
//!   (a note page, or a PDF page whose scene hides the document background) is a new page of the
//!   vector page's displayed size.
//! - **Links and annotations.** MuPDF's graft copies only the page's content, resources and boxes
//!   (`pdf_graft_mapped_page` has no `/Annots` in its copy list, whatever the mupdf-rs options
//!   say), so they are carried over after all pages exist: links through mupdf-rs's link API, an
//!   internal link pointing at the first output page grafted from its target (named destinations
//!   resolved), dropped when its target is not exported (as are links whose action that API does
//!   not read, such as JavaScript); every other annotation except popups is grafted without its
//!   back-references (`/P`, `/Popup`, `/IRT`, `/Parent`: a form widget keeps its appearance, not
//!   its field), and left out (debug log) when it still reaches a page object, which would drag
//!   the source's page tree along.
//! - **Overlay.** The page's vector page minus `Paper` and `PdfPage` (see [`Overlay`]), in page
//!   units: `q <inverse page transform> cm <page units → points> cm … Q`, appended after the
//!   (wrapped) original content. Resource names start with a prefix the page does not use yet
//!   (`Pl` normally), and they are added to a copy of the page's resources, so a grafted page's
//!   own resources are never changed in place.
//! - **Saving.** Garbage collection level 3 (deduplicates what each graft copied), compressed
//!   streams and fonts; with `keep_password` and a session password for an encrypted source,
//!   AES-256 with the session password as user and owner password and the source's permissions.
//!   Written to `<dest>.part`, renamed when complete; on any error or cancel the `.part` file is
//!   removed and an earlier file at `dest` stays as it was.
//!
//! Everything here runs on the caller's thread with MuPDF's shared context: never on the GUI
//! thread.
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

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mupdf::pdf::{
    Encryption, InsertPdfOptions, InsertPosition, LinkAction, PageSelection, PdfAction,
    PdfDestination, PdfDocument, PdfGraftMap, PdfLink, PdfObject, PdfPage, PdfWriteOptions,
    Permission,
};
use mupdf::{Buffer, Image, Matrix};

use crate::error::RenderError;
use crate::export::pdf_ops::{Group, Gs, Ops};
use crate::export::{ExportJob, ExportedFile};
use crate::ink::{Blend, HighlightRect};
use crate::pens::PenRegistry;
use crate::pens::models::StrokeGeom;
use crate::vector::device::{GRAIN_IMAGE_PX, MASK_WORK_BUDGET, MAX_IMAGE_PX, mask_areas};
use crate::vector::layers::{MAX_MASKS, Op};
use crate::vector::text::{Fonts, MAX_SIZE};
use crate::vector::{
    CLIP_MARGIN, COORD_LIMIT, ClipBox, FontFace, LayerItem, LayerItems, PathSink, TextLine, VItem,
    VectorPage, build, docs, emit_eraser, emit_run, grain, highlight_outline, prim_shape,
    run_ranges, stroke_bounds, union,
};

/// The largest password MuPDF's writer stores: `pdf_write_options` keeps passwords in 128-byte
/// NUL-terminated buffers.
const MAX_PASSWORD_BYTES: usize = 127;

/// How deep eraser masks nest in a PDF: half of [`MAX_MASKS`], the depth SVG uses. Each level is a
/// soft-masked transparency group, and MuPDF's PDF interpreter runs out of its 256-entry exception
/// stack near 64 of them: measured on a 1,000-run layer, 60 levels render with plain fineliner
/// dots inside (64 fail with "exception stack overflow") and 52 with grained pencil strokes, whose
/// own soft mask adds levels (60 fail). 32 leaves that room twice over, for viewers'
/// own nesting too; deeper layers are planned in chunks, still exactly, up to the work budget.
const PDF_MASK_DEPTH: usize = MAX_MASKS / 2;

/// Objects visited, at most, when checking whether an annotation reaches a page object; one that
/// needs more is treated as reaching one (left out).
const REACH_BUDGET: u32 = 20_000;

/// Writes `job` as one PDF at `job.dest` (see the module documentation). `progress(done, total)`
/// follows each page; `cancel` is checked before each page and once more before saving.
///
/// # Errors
///
/// [`RenderError::Cancelled`] when cancelled; `Password` for an encrypted source without its
/// password (also when only note pages are exported but `keep_password` asks to keep its
/// protection); `MuPdf` for a destination without a file name, a password MuPDF cannot store
/// (over 127 bytes), a source page that does not exist or is not a PDF page, a missing source,
/// or a MuPDF failure (whose text may contain the source's path: log errors by kind only); `Io`
/// and `Format` as `build`.
pub(crate) fn write(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
) -> Result<ExportedFile, RenderError> {
    let part = part_path(&job.dest)?;
    let written = write_part(job, pens, progress, cancel, &part)
        .and_then(|approximated| Ok((std::fs::rename(&part, &job.dest)?, approximated)));
    match written {
        Ok(((), approximated)) => Ok(ExportedFile {
            path: job.dest.clone(),
            approximated,
        }),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

/// `<dest>.part`; an error when `dest` has no file name.
fn part_path(dest: &Path) -> Result<PathBuf, RenderError> {
    if dest.file_name().is_none() {
        return Err(RenderError::MuPdf(
            "the export destination has no file name".into(),
        ));
    }
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    Ok(PathBuf::from(part))
}

/// The session password to keep: `None` without `keep_password` or without a password; an error
/// for one MuPDF cannot store whole (the error never contains it).
fn kept_password(job: &ExportJob) -> Result<Option<&str>, RenderError> {
    let Some(password) = job.password.as_deref().filter(|_| job.keep_password) else {
        return Ok(None);
    };
    if password.len() > MAX_PASSWORD_BYTES || password.contains('\0') {
        return Err(RenderError::MuPdf(format!(
            "this password cannot be kept on export: MuPDF stores at most {MAX_PASSWORD_BYTES} bytes"
        )));
    }
    Ok(Some(password.as_str()))
}

/// The source document, opened once with the session password.
struct Source {
    doc: PdfDocument,
}

impl Source {
    fn open(job: &ExportJob) -> Result<Source, RenderError> {
        let path = job
            .source_pdf
            .as_deref()
            .ok_or_else(|| RenderError::MuPdf("source PDF missing".into()))?;
        let password = job.password.as_ref().map(|p| p.as_str());
        let doc = PdfDocument::try_from(docs::open(path, password)?)
            .map_err(|_| RenderError::MuPdf("not a PDF".into()))?;
        Ok(Source { doc })
    }

    /// True when the source is encrypted (its trailer has `/Encrypt`). Read from the trailer, not
    /// `needs_password`, which re-authenticates with an empty password and so drops the session's
    /// authentication.
    fn encrypted(&self) -> Result<bool, RenderError> {
        Ok(self.doc.trailer()?.get_dict("Encrypt")?.is_some())
    }
}

/// Builds the whole document and writes it to `part`; true when any page is approximated.
fn write_part(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
    part: &Path,
) -> Result<bool, RenderError> {
    let kept = kept_password(job)?;
    let mut source: Option<Source> = None;
    // Keeping the protection needs the source's state and permissions even when no page of it is
    // exported; without the password this is a `Password` error.
    if job.keep_password && job.source_pdf.is_some() {
        source = Some(Source::open(job)?);
    }
    let mut out = PdfDocument::new();
    let mut fonts = Fonts::new(&job.fonts);
    let mut font_objs: HashMap<FontFace, PdfObject> = HashMap::new();
    let mut approximated = false;
    // (output page, source page) of every grafted page.
    let mut grafted: Vec<(u32, u32)> = Vec::new();
    let total = u32::try_from(job.pages.len()).unwrap_or(u32::MAX);
    for (i, page) in job.pages.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(RenderError::Cancelled);
        }
        let index = u32::try_from(i).map_err(|_| RenderError::MuPdf("page count".into()))?;
        let at = i32::try_from(i).map_err(|_| RenderError::MuPdf("page count".into()))?;
        let vp = build(page, pens)?;
        let drawn = vp.items.iter().find_map(|item| match item {
            VItem::PdfPage { page } => Some(*page),
            _ => None,
        });
        let mut pg = match drawn {
            Some(n) => {
                if source.is_none() {
                    source = Some(Source::open(job)?);
                }
                let src = source
                    .as_ref()
                    .ok_or_else(|| RenderError::MuPdf("source PDF missing".into()))?;
                graft(&mut out, &src.doc, n)?;
                let mut pg = out.load_pdf_page(at)?;
                pg.wrap_contents(&mut out)?;
                grafted.push((index, n));
                pg
            }
            None => out.new_page((vp.size_pt.0, vp.size_pt.1))?,
        };
        let mut overlay = Overlay::new(&vp, &pg)?;
        overlay.draw(&mut out, &mut fonts, &vp)?;
        approximated |= vp.truncated || overlay.approximated();
        overlay.attach(&mut out, &mut pg, &mut fonts, &mut font_objs)?;
        progress(index + 1, total);
    }
    if let Some(src) = &source
        && !grafted.is_empty()
    {
        carry_annotations(&mut out, &src.doc, &grafted)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(RenderError::Cancelled);
    }
    let mut options = PdfWriteOptions::default();
    options
        .set_garbage_level(3)
        .set_compress(true)
        .set_compress_fonts(true);
    let encrypt = match (&source, kept) {
        (Some(src), Some(password)) if src.encrypted()? => Some((password, src.doc.permissions())),
        _ => None,
    };
    if let Some((password, permissions)) = &encrypt {
        encrypt_with(&mut options, password, permissions);
    }
    let mut file = std::fs::File::create(part)?;
    let result = out.write_to_with_options(&mut file, options);
    if let Some((password, _)) = &encrypt {
        // Best effort: overwrite this copy of the password (MuPDF's own copies are freed, not
        // cleared; a documented residual).
        let blank = " ".repeat(password.len());
        options.set_user_password(&blank).set_owner_password(&blank);
    }
    result?;
    file.flush()?;
    file.sync_all()?;
    Ok(approximated)
}

/// AES-256 with `password` as user and owner password (Paperline never learns the original owner
/// password) and `permissions`.
fn encrypt_with(options: &mut PdfWriteOptions, password: &str, permissions: &Permission) {
    options
        .set_encryption(Encryption::Aes256)
        .set_user_password(password)
        .set_owner_password(password)
        .set_permissions(Permission::from_bits_truncate(permissions.bits()));
}

/// Appends source page `n` to `out` as vector (`insert_pdf`).
fn graft(out: &mut PdfDocument, src: &PdfDocument, n: u32) -> Result<(), RenderError> {
    let page = usize::try_from(n).map_err(|_| RenderError::MuPdf("page index".into()))?;
    out.insert_pdf(
        src,
        InsertPdfOptions {
            source_pages: PageSelection::Pages(vec![page]),
            target: InsertPosition::Append,
            rotate: None,
            copy_links: true,
            copy_annotations: true,
            copy_widgets: true,
        },
    )?;
    Ok(())
}

/// One page's overlay: its operators and resources, written in page units.
struct Overlay {
    ops: Ops,
    /// Resource names start with this (one the page's own resources do not use).
    prefix: String,
    /// fz page space → PDF user space: the inverse of the page's transform.
    inverse: Matrix,
    /// Image XObjects already added to the output, by their page index (`<prefix>Im<n>`).
    images: Vec<PdfObject>,
    /// Typed-text faces, by their page index (`<prefix>F<n>`).
    faces: Vec<FontFace>,
    /// The page in page units, and the clip box around it.
    page_units: ClipBox,
    clip: ClipBox,
    size_units: (f32, f32),
    /// The page's grain image per strength (bits): its index in `images` and its box.
    grain: HashMap<u32, (u32, [f32; 4])>,
    /// For each grain strength drawn, the union of its strokes' areas on the page.
    grain_areas: HashMap<u32, [f64; 4]>,
    mask_work_left: u64,
    merged_layers: usize,
    oversized_images: usize,
}

impl Overlay {
    /// An empty overlay for `vp` on `pg`: a resource prefix the page does not use yet, and the
    /// page's inverse transform.
    fn new(vp: &VectorPage, pg: &PdfPage) -> Result<Overlay, RenderError> {
        let resources = match pg.object().get_dict_inheritable("Resources")? {
            Some(r) if r.is_dict()? => Some(r),
            _ => None,
        };
        let prefix = free_prefix(resources.as_ref())?;
        let inverse = pg
            .ctm()?
            .invert()
            .ok_or_else(|| RenderError::MuPdf("the page transform has no inverse".into()))?;
        let page_units = vp.clip_units().grown(-CLIP_MARGIN);
        let mut grain_areas: HashMap<u32, [f64; 4]> = HashMap::new();
        for item in &vp.items {
            let VItem::Layer(layer) = item else { continue };
            for li in &layer.items {
                if let LayerItem::Stroke { geom, offset } = li
                    && geom.grain > 0.0
                    && let Some(area) =
                        stroke_bounds(geom, *offset).and_then(|b| page_units.intersect(b))
                {
                    grain_areas
                        .entry(geom.grain.to_bits())
                        .and_modify(|u| *u = union(*u, area))
                        .or_insert(area);
                }
            }
        }
        Ok(Overlay {
            ops: Ops::with_prefix(&prefix),
            prefix,
            inverse,
            images: Vec::new(),
            faces: Vec::new(),
            page_units,
            clip: vp.clip_units(),
            size_units: vp.size_units,
            grain: HashMap::new(),
            grain_areas,
            mask_work_left: MASK_WORK_BUDGET,
            merged_layers: 0,
            oversized_images: 0,
        })
    }

    fn approximated(&self) -> bool {
        self.merged_layers > 0 || self.oversized_images > 0
    }

    /// Writes every item of `vp` but `Paper` and `PdfPage`, in composition order, inside
    /// `q <inverse page transform> cm <page units → points> cm … Q`. When nothing is drawn the
    /// overlay stays empty, so the page keeps its content and resources untouched.
    fn draw(
        &mut self,
        out: &mut PdfDocument,
        fonts: &mut Fonts<'_>,
        vp: &VectorPage,
    ) -> Result<(), RenderError> {
        let m = &self.inverse;
        let inverse = [m.a, m.b, m.c, m.d, m.e, m.f];
        self.ops.raw("q\n");
        self.ops.concat(inverse);
        self.ops.concat(vp.to_pt);
        for item in &vp.items {
            match item {
                VItem::Paper | VItem::PdfPage { .. } => {}
                VItem::Prims(prims) => self.prims(prims),
                VItem::Highlights(rects) => self.highlights(rects),
                VItem::Text(lines) => self.text(lines, fonts)?,
                VItem::Layer(layer) => self.layer(out, layer)?,
            }
        }
        self.ops.raw("Q\n");
        if self.ops.paints() == 0 {
            self.ops = Ops::with_prefix(&self.prefix);
        }
        Ok(())
    }

    /// The template, in template space: fills, then strokes with round caps and joins for lines,
    /// butt caps and miter joins otherwise.
    fn prims(&mut self, prims: &[pl_format::template::TemplatePrim]) {
        let (w, h) = (f64::from(self.size_units.0), f64::from(self.size_units.1));
        let clip = ClipBox::around(0.0, 0.0, w, h, CLIP_MARGIN);
        self.ops.raw("q\n");
        self.ops
            .concat([1.0, 0.0, 0.0, 1.0, -self.size_units.0 / 2.0, 0.0]);
        let mut skipped = 0_u32;
        for prim in prims {
            let Some(shape) = prim_shape(prim, &clip) else {
                skipped += 1;
                continue;
            };
            if let Some(fill) = shape.fill {
                self.ops.set_gs(Gs::alpha(alpha(fill)));
                self.ops.fill_rgb(fill);
                self.outline(&shape.outline);
                self.ops.fill();
            }
            if let Some((width, rgba)) = shape.stroke {
                self.ops.set_gs(Gs::alpha(alpha(rgba)));
                self.ops.stroke_rgb(rgba);
                self.ops.op(&[width], "w");
                self.ops.raw(if shape.round {
                    "1 J 1 j\n"
                } else {
                    "0 J 0 j 10 M\n"
                });
                self.outline(&shape.outline);
                self.ops.stroke();
            }
        }
        self.ops.raw("Q\n");
        if skipped > 0 {
            tracing::debug!(
                skipped,
                "template text and primitives outside the drawable range left out"
            );
        }
    }

    /// Streams `o` into the operators.
    fn outline(&mut self, o: &crate::vector::Outline) {
        for &c in &o.cmds {
            self.ops.push(c);
        }
    }

    /// The highlights: one non-isolated group over their bounds painted with multiply, each
    /// rectangle filled in its colour inside it (as the device path draws them).
    fn highlights(&mut self, rects: &[HighlightRect]) {
        let shapes: Vec<(crate::vector::Outline, [f64; 4], u32)> = rects
            .iter()
            .filter_map(|h| {
                let o = highlight_outline(h, &self.clip)?;
                let (x, y) = (f64::from(h.rect.x), f64::from(h.rect.y));
                let b = [x, y, x + f64::from(h.rect.w), y + f64::from(h.rect.h)];
                Some((o, b, h.rgba))
            })
            .collect();
        let Some(area) = shapes
            .iter()
            .map(|s| s.1)
            .reduce(union)
            .and_then(|b| self.page_units.intersect(b))
        else {
            return;
        };
        self.ops.begin_form();
        for (o, _, rgba) in &shapes {
            self.ops.set_gs(Gs::alpha(alpha(*rgba)));
            self.ops.fill_rgb(*rgba);
            self.outline(o);
            self.ops.fill();
        }
        let form = self.ops.end_form(
            bbox(area),
            Group {
                isolated: false,
                knockout: false,
            },
        );
        self.paint(
            form,
            Gs {
                alpha: 255,
                multiply: true,
                smask: None,
            },
        );
    }

    /// `q <gs> gs /<form> Do Q`.
    fn paint(&mut self, form: u32, gs: Gs) {
        self.ops.raw("q\n");
        self.ops.set_gs(gs);
        self.ops.paint_form(form);
        self.ops.raw("Q\n");
    }

    /// Typed text as real text: each line one `TJ` in its face (embedded when attached), every
    /// glyph advancing by the font's own advance × size exactly as the device path lays it out
    /// (a `TJ` adjustment makes up the difference to the PDF's widths, which MuPDF truncates to
    /// thousandths of an em); a struck line gets the device path's bar. Lines whose start,
    /// baseline or size is out of range are left out, as there.
    fn text(&mut self, lines: &[TextLine], fonts: &mut Fonts<'_>) -> Result<(), RenderError> {
        self.ops.raw("q\n");
        self.ops.fill_rgb(0x0000_00FF);
        let mut skipped = 0_u32;
        for line in lines {
            let near = |v: f32| v.is_finite() && f64::from(v.abs()) <= COORD_LIMIT;
            let size = line.size_px;
            if !(near(line.x) && near(line.baseline_y) && size > 0.0 && size <= MAX_SIZE) {
                skipped += 1;
                continue;
            }
            let font = fonts.get(line.font)?;
            let mut run: Vec<(u16, f32)> = Vec::with_capacity(line.text.len());
            let mut pen_x = line.x;
            for c in line.text.chars() {
                let gid = font.encode_character(c as i32)?;
                let advance = font.advance_glyph(gid)?;
                // MuPDF writes the glyph's `/W` as `(int)(advance × 1000)` (truncated, in
                // pdf_add_cid_font_widths); the adjustment gives back what that dropped. A font
                // reporting a non-finite advance gets none (the device path does not move on).
                let adjust = if advance.is_finite() {
                    pen_x += advance * size;
                    (advance * 1000.0) as i32 as f32 - advance * 1000.0
                } else {
                    0.0
                };
                run.push((u16::try_from(gid).unwrap_or(0), adjust));
            }
            if !run.is_empty() {
                let n = match self.faces.iter().position(|f| *f == line.font) {
                    Some(n) => n,
                    None => {
                        self.faces.push(line.font);
                        self.faces.len() - 1
                    }
                };
                let n = u32::try_from(n).unwrap_or(u32::MAX);
                self.ops.glyphs(n, size, line.x, line.baseline_y, &run);
            }
            if line.strike && pen_x > line.x {
                let (mid, half) = (line.baseline_y - 0.3 * size, 0.025 * size);
                self.ops.rect([
                    f64::from(line.x),
                    f64::from(mid - half),
                    f64::from(pen_x),
                    f64::from(mid + half),
                ]);
                self.ops.fill();
            }
        }
        self.ops.raw("Q\n");
        if skipped > 0 {
            tracing::debug!(
                skipped,
                "typed-text lines outside the drawable range left out"
            );
        }
        Ok(())
    }

    /// One layer by its plan: eraser masks at most [`PDF_MASK_DEPTH`] deep, within the device
    /// path's mask work budget ([`MASK_WORK_BUDGET`], which here bounds the eraser fills written
    /// into the file; past it masks merge and the file is `approximated`, as for PNG and SVG).
    /// Each `BeginMask … Pop` span becomes a non-isolated
    /// transparency group painted under a luminosity soft mask (white over the span's area, the
    /// erasers black), nested as the plan nests them: a soft mask set by `gs` replaces the current
    /// one, so nesting the forms is what intersects the masks.
    fn layer(&mut self, out: &mut PdfDocument, layer: &LayerItems) -> Result<(), RenderError> {
        let plan = layer.plan(PDF_MASK_DEPTH, self.mask_work_left);
        if !plan.exact {
            self.merged_layers += 1;
            tracing::warn!(
                layer = layer.index,
                blocks = plan.blocks,
                fills = plan.exact_cost,
                budget = self.mask_work_left,
                "eraser masks over their work budget; merged (later ink may be over-erased)"
            );
        }
        self.mask_work_left = self.mask_work_left.saturating_sub(plan.cost);
        let areas = mask_areas(layer, &plan.ops);
        // Each open span: its soft mask's graphics state and its area.
        let mut open: Vec<(Gs, [f32; 4])> = Vec::new();
        for (op, area) in plan.ops.iter().zip(&areas) {
            match op {
                Op::BeginMask(ids) => {
                    let area = area
                        .and_then(|b| self.page_units.intersect(b))
                        .map_or([0.0; 4], bbox);
                    self.ops.begin_form();
                    self.ops.fill_rgb(0xFFFF_FFFF);
                    self.ops.rect(area.map(f64::from));
                    self.ops.fill();
                    self.ops.fill_rgb(0x0000_00FF);
                    for item in ids.iter().filter_map(|&i| layer.items.get(i)) {
                        if let LayerItem::Eraser { geom, offset } = item {
                            emit_eraser(&mut self.ops, geom, *offset, &self.clip);
                            self.ops.fill();
                        }
                    }
                    let mask = self.ops.end_form(
                        area,
                        Group {
                            isolated: true,
                            knockout: false,
                        },
                    );
                    open.push((
                        Gs {
                            alpha: 255,
                            multiply: false,
                            smask: Some(mask),
                        },
                        area,
                    ));
                    self.ops.begin_form();
                }
                Op::Draw(i) => match layer.items.get(*i) {
                    Some(LayerItem::Stroke { geom, offset }) => self.stroke(out, geom, *offset)?,
                    Some(LayerItem::Image { quad, png }) => self.image(out, quad, png)?,
                    Some(LayerItem::Eraser { .. }) | None => {}
                },
                Op::Pop => self.close_span(&mut open),
            }
        }
        // A plan is balanced; close anything left open the same way all the same.
        while !open.is_empty() {
            self.close_span(&mut open);
        }
        Ok(())
    }

    /// Closes the innermost mask span and paints it under its soft mask.
    fn close_span(&mut self, open: &mut Vec<(Gs, [f32; 4])>) {
        let Some((gs, area)) = open.pop() else {
            return;
        };
        let form = self.ops.end_form(
            area,
            Group {
                isolated: false,
                knockout: false,
            },
        );
        self.paint(form, gs);
    }

    /// One stroke, as the device path draws it: opaque, normal, grainless strokes are nonzero
    /// fills of their runs straight into the content; any other stroke is composited with
    /// multiply (highlighter, shader) or normal and its alpha, under a luminosity soft mask of
    /// the page's grain image when the pen is grained, and never darkens itself (spec §8.4):
    /// - one run is one nonzero fill of the union of its capsules, so it is filled directly with
    ///   that graphics state (the same pixels as a group holding the one fill, without one);
    /// - several runs (colour or alpha changing along the stroke) are one isolated knockout group,
    ///   each run filled with its alpha inside, the group painted with the blend and the mask.
    fn stroke(
        &mut self,
        out: &mut PdfDocument,
        g: &StrokeGeom,
        offset: [f32; 2],
    ) -> Result<(), RenderError> {
        let Some(area) = stroke_bounds(g, offset).and_then(|b| self.page_units.intersect(b)) else {
            return Ok(()); // wholly off the page
        };
        let runs = run_ranges(g);
        let multiply = g.blend == Blend::Multiply;
        let grained = g.grain > 0.0;
        let plain = !multiply && !grained && runs.iter().all(|(rgba, _)| rgba & 0xFF == 0xFF);
        if plain {
            for (rgba, range) in runs {
                self.ops.fill_rgb(rgba);
                emit_run(&mut self.ops, g, offset, &self.clip, range);
                self.ops.fill();
            }
            return Ok(());
        }
        if let [(rgba, range)] = runs.as_slice() {
            let mut shape = crate::vector::Outline::default();
            emit_run(&mut shape, g, offset, &self.clip, range.clone());
            if shape.is_empty() {
                return Ok(());
            }
            let smask = if grained {
                Some(self.grain_mask(out, g.grain, area)?)
            } else {
                None
            };
            self.ops.raw("q\n");
            self.ops.set_gs(Gs {
                alpha: alpha(*rgba),
                multiply,
                smask,
            });
            self.ops.fill_rgb(*rgba);
            self.outline(&shape);
            self.ops.fill();
            self.ops.raw("Q\n");
            return Ok(());
        }
        let before = self.ops.paints();
        self.ops.begin_form();
        for (rgba, range) in runs {
            self.ops.set_gs(Gs::alpha(alpha(rgba)));
            self.ops.fill_rgb(rgba);
            emit_run(&mut self.ops, g, offset, &self.clip, range);
            self.ops.fill();
        }
        if self.ops.paints() == before {
            self.ops.discard_form();
            return Ok(());
        }
        let form = self.ops.end_form(
            bbox(area),
            Group {
                isolated: true,
                knockout: true,
            },
        );
        let smask = if grained {
            Some(self.grain_mask(out, g.grain, area)?)
        } else {
            None
        };
        self.paint(
            form,
            Gs {
                alpha: 255,
                multiply,
                smask,
            },
        );
        Ok(())
    }

    /// The soft-mask form over `area` holding the page's grain image for `strength`: white under
    /// it (as the device path's mask backdrop), the image drawn on the grid the device path uses.
    fn grain_mask(
        &mut self,
        out: &mut PdfDocument,
        strength: f32,
        area: [f64; 4],
    ) -> Result<u32, RenderError> {
        let (image, placed) = self.grain_image(out, strength, area)?;
        let area = bbox(area);
        self.ops.begin_form();
        self.ops.fill_rgb(0xFFFF_FFFF);
        self.ops.rect(area.map(f64::from));
        self.ops.fill();
        let [x0, y0, x1, y1] = placed;
        self.ops.raw("q\n");
        // The image's top row (unit y = 1) at y0: this space is y down.
        self.ops.concat([x1 - x0, 0.0, 0.0, -(y1 - y0), x0, y1]);
        self.ops.paint_image(image);
        self.ops.raw("Q\n");
        Ok(self.ops.end_form(
            area,
            Group {
                isolated: true,
                knockout: false,
            },
        ))
    }

    /// The page's grain image for `strength` (made on first use) and its box in page units: the
    /// pixels of the device path's whole-page grain image (one pixel per page unit, coarser past
    /// [`GRAIN_IMAGE_PX`]) that cover every stroke of that strength on the page, plus one pixel
    /// all round so interpolation inside the strokes sees the same neighbours. A DeviceGray
    /// image XObject with `/Interpolate true`, as the device path draws it.
    fn grain_image(
        &mut self,
        out: &mut PdfDocument,
        strength: f32,
        area: [f64; 4],
    ) -> Result<(u32, [f32; 4]), RenderError> {
        let key = strength.to_bits();
        if let Some(&(index, placed)) = self.grain.get(&key) {
            return Ok((index, placed));
        }
        let p = &self.page_units;
        let (w, h) = (p.x1 - p.x0, p.y1 - p.y0);
        let upp = (w * h / GRAIN_IMAGE_PX).sqrt().max(1.0);
        let (pw, ph) = ((w / upp).ceil().max(1.0), (h / upp).ceil().max(1.0));
        let cover = self.grain_areas.get(&key).copied().unwrap_or(area);
        let cell = |v: f64, origin: f64, max: f64, down: bool| {
            let c = (v - origin) / upp;
            let c = if down {
                c.floor() - 1.0
            } else {
                c.ceil() + 1.0
            };
            c.clamp(0.0, max)
        };
        let (i0, i1) = (
            cell(cover[0], p.x0, pw, true),
            cell(cover[2], p.x0, pw, false),
        );
        let (j0, j1) = (
            cell(cover[1], p.y0, ph, true),
            cell(cover[3], p.y0, ph, false),
        );
        let (cols, rows) = ((i1 - i0).max(1.0) as u32, (j1 - j0).max(1.0) as u32);
        let (ox, oy) = (p.x0 + i0 * upp, p.y0 + j0 * upp);
        let grey = grain::mask_pixels(ox as f32, oy as f32, cols, rows, upp as f32, strength);
        let dict = out.new_object_from_str(&format!(
            "<< /Type /XObject /Subtype /Image /Width {cols} /Height {rows} /ColorSpace /DeviceGray /BitsPerComponent 8 /Interpolate true >>"
        ))?;
        let image = out.add_stream(&Buffer::from_copied_bytes(&grey)?, Some(&dict), false)?;
        let index = u32::try_from(self.images.len()).unwrap_or(u32::MAX);
        self.images.push(image);
        let placed = [
            ox as f32,
            oy as f32,
            (ox + f64::from(cols) * upp) as f32,
            (oy + f64::from(rows) * upp) as f32,
        ];
        self.grain.insert(key, (index, placed));
        Ok((index, placed))
    }

    /// An image asset on the parallelogram of its quad's first three corners, as the device path
    /// draws it. One that does not decode, or has a corner beyond [`COORD_LIMIT`], is left out
    /// (debug log); one over [`MAX_IMAGE_PX`] is left out, counted and logged with its size only.
    fn image(
        &mut self,
        out: &mut PdfDocument,
        quad: &[[f32; 2]; 4],
        png: &[u8],
    ) -> Result<(), RenderError> {
        let near = |v: f32| f64::from(v.abs()) <= COORD_LIMIT;
        if !quad.iter().flatten().all(|&v| near(v)) {
            tracing::debug!("image placement outside the drawable range; not drawn");
            return Ok(());
        }
        let Ok(image) = Image::from_bytes(png) else {
            tracing::debug!("image asset does not decode; not drawn");
            return Ok(());
        };
        if u64::from(image.width()) * u64::from(image.height()) > MAX_IMAGE_PX {
            self.oversized_images += 1;
            tracing::warn!(
                width = image.width(),
                height = image.height(),
                limit = MAX_IMAGE_PX,
                "image asset over its pixel limit; not drawn"
            );
            return Ok(());
        }
        // MuPDF deduplicates identical images within the document (pdf_add_image).
        let obj = out.add_image(&image)?;
        drop(image);
        let index = u32::try_from(self.images.len()).unwrap_or(u32::MAX);
        self.images.push(obj);
        let [c0, c1, c2, _] = *quad;
        // The unit square's top-left (0, 1), top-right (1, 1) and bottom-right (1, 0) go to
        // corners 0, 1 and 2 (PDF image space has its first row at y = 1).
        let m = [
            c1[0] - c0[0],
            c1[1] - c0[1],
            c1[0] - c2[0],
            c1[1] - c2[1],
            c0[0] + c2[0] - c1[0],
            c0[1] + c2[1] - c1[1],
        ];
        self.ops.raw("q\n");
        self.ops.concat(m);
        self.ops.paint_image(index);
        self.ops.raw("Q\n");
        Ok(())
    }

    /// Adds what was drawn to `pg`: a copy of its resources (the page's own entries kept, so
    /// resources shared with other pages or inherited are never changed in place) with
    /// Paperline's ExtGStates, forms, images and fonts under the overlay's prefix, and the content
    /// stream appended as an overlay. A page with nothing drawn is left untouched.
    fn attach(
        self,
        out: &mut PdfDocument,
        pg: &mut PdfPage,
        fonts: &mut Fonts<'_>,
        font_objs: &mut HashMap<FontFace, PdfObject>,
    ) -> Result<(), RenderError> {
        if self.ops.is_empty() {
            return Ok(());
        }
        let prefix = self.prefix;
        let (content, gss, forms) = self.ops.finish();
        let mut page_obj = pg.object();
        let resources = match page_obj.get_dict_inheritable("Resources")? {
            Some(r) if r.is_dict()? => r.copy_dict()?,
            _ => out.new_dict()?,
        };
        // An indirect object, which the page and every form share.
        let mut resources = out.add_object(&resources)?;
        page_obj.dict_put("Resources", resources.clone())?;

        let mut form_refs: Vec<PdfObject> = Vec::with_capacity(forms.len());
        for form in &forms {
            let mut dict = out.new_object_from_str(&format!(
                "<< /Type /XObject /Subtype /Form /BBox [{}] >>",
                numbers(&form.bbox)
            ))?;
            dict.dict_put("Resources", resources.clone())?;
            let Group { isolated, knockout } = form.group;
            dict.dict_put(
                "Group",
                out.new_object_from_str(&format!(
                    "<< /S /Transparency /CS /DeviceRGB /I {isolated} /K {knockout} >>"
                ))?,
            )?;
            let buffer = Buffer::from_copied_bytes(&form.content)?;
            form_refs.push(out.add_stream(&buffer, Some(&dict), false)?);
        }
        let mut entries: Vec<(&str, String, PdfObject)> = Vec::new();
        for (n, gs) in gss.iter().enumerate() {
            let a = f64::from(gs.alpha) / 255.0;
            let mut dict = out.new_object_from_str(&format!(
                "<< /Type /ExtGState /ca {a:.6} /CA {a:.6} /BM /{} >>",
                if gs.multiply { "Multiply" } else { "Normal" }
            ))?;
            if let Some(mask) = gs.smask {
                let g = usize::try_from(mask)
                    .ok()
                    .and_then(|m| form_refs.get(m))
                    .ok_or_else(|| RenderError::MuPdf("soft mask form".into()))?;
                let mut smask = out.new_object_from_str("<< /Type /Mask /S /Luminosity >>")?;
                smask.dict_put("G", g.clone())?;
                dict.dict_put("SMask", smask)?;
            }
            entries.push(("ExtGState", format!("{prefix}GS{n}"), dict));
        }
        for (n, form) in form_refs.into_iter().enumerate() {
            entries.push(("XObject", format!("{prefix}X{n}"), form));
        }
        for (n, image) in self.images.into_iter().enumerate() {
            entries.push(("XObject", format!("{prefix}Im{n}"), image));
        }
        for (n, face) in self.faces.iter().enumerate() {
            let obj = match font_objs.get(face) {
                Some(obj) => obj.clone(),
                None => {
                    // MuPDF writes a Type0/Identity-H font with widths and a ToUnicode CMap.
                    let obj = out.add_font(fonts.get(*face)?)?;
                    font_objs.insert(*face, obj.clone());
                    obj
                }
            };
            entries.push(("Font", format!("{prefix}F{n}"), obj));
        }
        for kind in ["ExtGState", "XObject", "Font"] {
            let mut mine = entries.iter().filter(|e| e.0 == kind).peekable();
            if mine.peek().is_none() {
                continue;
            }
            let mut sub = match resources.get_dict(kind)? {
                Some(d) if d.is_dict()? => d.copy_dict()?,
                _ => out.new_dict()?,
            };
            for (_, name, obj) in mine {
                sub.dict_put(name.as_str(), obj.clone())?;
            }
            resources.dict_put(kind, sub)?;
        }
        pg.insert_contents(out, &content, true)?;
        Ok(())
    }
}

/// The first of `Pl`, `Pl1`, `Pl2`, … that no name in the page's `/ExtGState`, `/XObject` or
/// `/Font` resources starts with, so no name Paperline adds can replace one of the page's own.
fn free_prefix(resources: Option<&PdfObject>) -> Result<String, RenderError> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    if let Some(res) = resources {
        for kind in ["ExtGState", "XObject", "Font"] {
            let Some(sub) = res.get_dict(kind)? else {
                continue;
            };
            if !sub.is_dict()? {
                continue;
            }
            for i in 0..sub.dict_len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("resources".into()))?;
                if let Some(key) = sub.get_dict_key(i)?
                    && key.is_name()?
                {
                    names.push(key.as_name()?);
                }
            }
        }
    }
    Ok(prefix_avoiding(&names))
}

/// The first of `Pl`, `Pl1`, `Pl2`, … that none of `names` starts with.
fn prefix_avoiding(names: &[Vec<u8>]) -> String {
    let free = |p: &str| !names.iter().any(|n| n.starts_with(p.as_bytes()));
    if free("Pl") {
        return "Pl".to_owned();
    }
    // Each name rules out at most one candidate, so one of the first `names.len() + 1` is free.
    (1..=names.len() + 1)
        .map(|k| format!("Pl{k}x"))
        .find(|p| free(p))
        .unwrap_or_else(|| "Plx".to_owned())
}

/// Space-separated numbers (3 decimals) for a PDF array.
fn numbers(values: &[f32]) -> String {
    let mut ops = Ops::new();
    ops.op(values, "");
    let (bytes, _, _) = ops.finish();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// A box in page units as `f32`.
fn bbox(b: [f64; 4]) -> [f32; 4] {
    b.map(|v| v as f32)
}

/// The straight alpha byte of `rgba` (`0xRRGGBBAA`).
fn alpha(rgba: u32) -> u8 {
    (rgba & 0xFF) as u8
}

/// Carries the links and other annotations of each grafted source page to its output page
/// (module documentation).
fn carry_annotations(
    out: &mut PdfDocument,
    src: &PdfDocument,
    grafted: &[(u32, u32)],
) -> Result<(), RenderError> {
    let mut first: HashMap<u32, u32> = HashMap::new();
    for &(o, s) in grafted {
        first.entry(s).or_insert(o);
    }
    let mut map = out.new_graft_map()?;
    let (mut dropped_links, mut skipped) = (0_u32, 0_u32);
    for &(o, s) in grafted {
        let (o, s) = (
            i32::try_from(o).map_err(|_| RenderError::MuPdf("page index".into()))?,
            i32::try_from(s).map_err(|_| RenderError::MuPdf("page index".into()))?,
        );
        let spage = src.load_pdf_page(s)?;
        let mut dpage = out.load_pdf_page(o)?;
        let mut links = Vec::new();
        for link in spage.links_from_annotations_lossy()? {
            match remap(link, src, &first) {
                Some(link) => links.push(link),
                None => dropped_links += 1,
            }
        }
        if !links.is_empty() {
            dpage.add_links(out, &links)?;
        }
        skipped += copy_annotations(out, &mut map, &spage, &dpage)?;
    }
    if dropped_links + skipped > 0 {
        tracing::debug!(
            dropped_links,
            skipped,
            "links to pages not exported and annotations reaching other pages left out"
        );
    }
    Ok(())
}

/// `link` with an internal destination moved to the output page grafted first from its target;
/// `None` when that page is not exported (or a named destination does not resolve).
fn remap(link: PdfLink, src: &PdfDocument, first: &HashMap<u32, u32>) -> Option<PdfLink> {
    let action = match link.action {
        LinkAction::Dest(d) => LinkAction::Dest(remap_dest(d, src, first)?),
        LinkAction::Action(PdfAction::GoTo(d)) => {
            LinkAction::Action(PdfAction::GoTo(remap_dest(d, src, first)?))
        }
        other => other,
    };
    Some(PdfLink {
        bounds: link.bounds,
        action,
    })
}

fn remap_dest(
    d: PdfDestination,
    src: &PdfDocument,
    first: &HashMap<u32, u32>,
) -> Option<PdfDestination> {
    match d {
        PdfDestination::Page { page, kind } => Some(PdfDestination::Page {
            page: *first.get(&page)?,
            kind,
        }),
        named @ PdfDestination::Named(_) => {
            let dest = src.resolve_link(&LinkAction::Dest(named).to_uri()).ok()??;
            Some(PdfDestination::Page {
                page: *first.get(&dest.loc.page_number)?,
                kind: dest.kind,
            })
        }
    }
}

/// Grafts the annotations of `spage` other than links and popups onto `dpage`, each without its
/// back-references; returns how many were left out because they still reach a page object.
fn copy_annotations(
    out: &mut PdfDocument,
    map: &mut PdfGraftMap,
    spage: &PdfPage,
    dpage: &PdfPage,
) -> Result<u32, RenderError> {
    let Some(annots) = spage.object().get_dict("Annots")? else {
        return Ok(0);
    };
    if !annots.is_array()? {
        return Ok(0);
    }
    let mut dpage_obj = dpage.object();
    let mut copies: Vec<PdfObject> = Vec::new();
    let mut skipped = 0_u32;
    for i in 0..annots.len()? {
        let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("annotations".into()))?;
        let Some(annot) = annots
            .get_array(i)?
            .map(|a| a.resolve())
            .transpose()?
            .flatten()
        else {
            continue;
        };
        if !annot.is_dict()? {
            continue;
        }
        let subtype = match annot.get_dict("Subtype")? {
            Some(s) if s.is_name()? => s.as_name()?,
            _ => Vec::new(),
        };
        if matches!(subtype.as_slice(), b"Link" | b"Popup") {
            continue;
        }
        let mut copy = annot.copy_dict()?;
        for key in ["P", "Popup", "IRT", "Parent"] {
            copy.dict_delete(key)?;
        }
        if reaches_page(&copy)? {
            skipped += 1;
            continue;
        }
        let mut grafted = map.graft_object(&copy)?;
        grafted.dict_put("P", dpage_obj.clone())?;
        copies.push(out.add_object(&grafted)?);
    }
    if copies.is_empty() {
        return Ok(skipped);
    }
    let mut list = match dpage_obj.get_dict("Annots")? {
        Some(a) if a.is_array()? => {
            if a.is_indirect()? {
                a.copy_array()?
            } else {
                a
            }
        }
        _ => out.new_array()?,
    };
    for c in copies {
        list.array_push(c)?;
    }
    dpage_obj.dict_put("Annots", list)?;
    Ok(skipped)
}

/// True when `root` reaches a page or page-tree object (`/Type /Page` or `/Pages`, or a `/Kids`
/// array) through its values, or when that cannot be ruled out within [`REACH_BUDGET`] objects.
fn reaches_page(root: &PdfObject) -> Result<bool, RenderError> {
    let mut stack = vec![root.clone()];
    let mut seen: HashSet<i32> = HashSet::new();
    let mut budget = REACH_BUDGET;
    while let Some(obj) = stack.pop() {
        if budget == 0 {
            return Ok(true);
        }
        budget -= 1;
        let obj = if obj.is_indirect()? {
            if !seen.insert(obj.as_indirect()?) {
                continue;
            }
            match obj.resolve()? {
                Some(r) => r,
                None => continue,
            }
        } else {
            obj
        };
        if obj.is_dict()? {
            if obj.get_dict("Kids")?.is_some() {
                return Ok(true);
            }
            if let Some(t) = obj.get_dict("Type")?
                && t.is_name()?
                && matches!(t.as_name()?.as_slice(), b"Page" | b"Pages")
            {
                return Ok(true);
            }
            for i in 0..obj.dict_len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("object".into()))?;
                if let Some(v) = obj.get_dict_val(i)?
                    && (v.is_indirect()? || v.is_dict()? || v.is_array()?)
                {
                    stack.push(v);
                }
            }
        } else if obj.is_array()? {
            for i in 0..obj.len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("object".into()))?;
                if let Some(v) = obj.get_array(i)?
                    && (v.is_indirect()? || v.is_dict()? || v.is_array()?)
                {
                    stack.push(v);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_avoids_every_name_the_page_already_uses() {
        assert_eq!(prefix_avoiding(&[]), "Pl");
        assert_eq!(prefix_avoiding(&[b"GS0".to_vec(), b"F1".to_vec()]), "Pl");
        assert_eq!(prefix_avoiding(&[b"PlGS0".to_vec()]), "Pl1x");
        assert_eq!(
            prefix_avoiding(&[b"Plum".to_vec(), b"Pl1xGS0".to_vec()]),
            "Pl2x"
        );
    }

    #[test]
    fn a_page_using_pl_names_gets_another_prefix_and_keeps_its_own_resources() {
        // A page whose resources already hold /PlGS0, with an overlay drawn on it.
        let mut out = PdfDocument::new();
        let mut pg = out.new_page((200.0, 200.0)).unwrap();
        let theirs = out
            .new_object_from_str(
                "<< /ExtGState << /PlGS0 << /Type /ExtGState /ca 0.5 >> >> /XObject << >> >>",
            )
            .unwrap();
        let theirs = out.add_object(&theirs).unwrap();
        pg.object().dict_put("Resources", theirs.clone()).unwrap();
        let vp = VectorPage {
            size_pt: (200.0, 200.0),
            size_units: (200.0, 200.0),
            to_pt: [1.0, 0.0, 0.0, 1.0, 100.0, 0.0],
            items: vec![VItem::Highlights(vec![HighlightRect {
                rect: crate::geom::Rect {
                    x: -50.0,
                    y: 50.0,
                    w: 100.0,
                    h: 20.0,
                },
                rgba: 0xFF00_0080,
                layer: 0,
            }])],
            truncated: false,
        };
        let mut overlay = Overlay::new(&vp, &pg).unwrap();
        assert_eq!(overlay.prefix, "Pl1x");
        let set = crate::vector::FontSet::default();
        let mut fonts = Fonts::new(&set);
        overlay.draw(&mut out, &mut fonts, &vp).unwrap();
        overlay
            .attach(&mut out, &mut pg, &mut fonts, &mut HashMap::new())
            .unwrap();
        let res = pg.object().get_dict("Resources").unwrap().unwrap();
        let gs = res.get_dict("ExtGState").unwrap().unwrap();
        assert!(gs.get_dict("PlGS0").unwrap().is_some(), "theirs kept");
        assert!(gs.get_dict("Pl1xGS0").unwrap().is_some(), "ours added");
        let theirs_gs = theirs.get_dict("ExtGState").unwrap().unwrap();
        assert!(
            theirs_gs.get_dict("Pl1xGS0").unwrap().is_none(),
            "their resource object itself is unchanged"
        );
        let contents = pg.object().get_dict("Contents").unwrap().unwrap();
        let last = contents
            .get_array(contents.len().unwrap() as i32 - 1)
            .unwrap()
            .unwrap();
        let text = String::from_utf8(last.read_stream().unwrap()).unwrap();
        assert!(
            text.starts_with("q\n1 0 0 -1 0 200 cm\n1 0 0 1 100 0 cm\n"),
            "the inverse page transform, then page units: {text}"
        );
        assert!(text.contains("/Pl1xX0 Do"), "{text}");
        assert_eq!(
            numbers(&[-702.0, 0.25, 702.0, 1872.0]),
            "-702 0.25 702 1872"
        );
    }

    #[test]
    fn only_storable_passwords_are_kept() {
        let job = |password: &str, keep: bool| ExportJob {
            source_pdf: None,
            password: Some(zeroize::Zeroizing::new(password.to_owned())),
            keep_password: keep,
            pages: Vec::new(),
            fonts: crate::vector::FontSet::default(),
            format: crate::export::ExportFormat::Pdf,
            dest: PathBuf::from("out.pdf"),
        };
        assert_eq!(
            kept_password(&job("synthetic-pass", true)).unwrap(),
            Some("synthetic-pass")
        );
        assert_eq!(kept_password(&job("synthetic-pass", false)).unwrap(), None);
        let long = "p".repeat(MAX_PASSWORD_BYTES);
        assert!(kept_password(&job(&long, true)).is_ok(), "127 bytes fit");
        let longer = "p".repeat(MAX_PASSWORD_BYTES + 1);
        let err = kept_password(&job(&longer, true)).unwrap_err();
        assert!(!err.to_string().contains(&longer), "never in the message");
        assert!(kept_password(&job("bad\0pass", true)).is_err());
    }

    #[test]
    fn a_dict_reaching_a_page_is_detected_and_a_self_contained_one_is_not() {
        let mut doc = PdfDocument::new();
        let page = doc.new_page((100.0, 100.0)).unwrap();
        let mut annot = doc
            .new_object_from_str("<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] >>")
            .unwrap();
        let ap = doc
            .new_object_from_str("<< /N << /Type /XObject /Subtype /Form /BBox [0 0 10 10] >> >>")
            .unwrap();
        annot.dict_put("AP", ap).unwrap();
        assert!(!reaches_page(&annot).unwrap());
        let mut action = doc.new_object_from_str("<< /S /GoTo >>").unwrap();
        let mut dest = doc.new_array().unwrap();
        dest.array_push(page.object()).unwrap();
        action.dict_put("D", dest).unwrap();
        annot.dict_put("A", action).unwrap();
        assert!(reaches_page(&annot).unwrap(), "through /A /D [page …]");
        // A cycle that never reaches a page terminates.
        let mut a = doc.add_object(&doc.new_dict().unwrap()).unwrap();
        let b = doc.add_object(&doc.new_dict().unwrap()).unwrap();
        a.dict_put("Next", b.clone()).unwrap();
        b.clone().dict_put("Next", a.clone()).unwrap();
        assert!(!reaches_page(&a).unwrap());
    }

    #[test]
    fn a_destination_without_a_file_name_is_refused() {
        assert!(part_path(Path::new("/")).is_err());
        assert_eq!(
            part_path(Path::new("dir/out.pdf")).unwrap(),
            PathBuf::from("dir/out.pdf.part")
        );
    }
}
