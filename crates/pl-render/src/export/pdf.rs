// SPDX-License-Identifier: AGPL-3.0-or-later
//! PDF export (spec §8.10; EXP-01, EXP-03, EXP-04): original PDF pages grafted as vector, note
//! pages as new pages, and on each page Paperline's overlay written as a content stream with real
//! text, transparency groups and soft masks. Task C10b.
//!
//! - **Pages.** A page whose vector page draws its PDF page is grafted from the source in
//!   `job.pages` order through one graft map per export (`pdf_content::graft_page`), so its
//!   content, fonts and resources stay vector and byte-faithful, and its original content is
//!   padded so that it starts and ends at the page's default graphics state however unbalanced its
//!   `q`/`Q` are (`pdf_content::isolate_original`). Any other page (a note page, or a PDF page
//!   whose scene hides the document background) is a new page of the vector page's displayed
//!   size.
//! - **Links, annotations and optional content** are carried over after all pages exist
//!   (`pdf_annots`).
//! - **Overlay.** The page's vector page minus `Paper` and `PdfPage` (see [`Overlay`]), in page
//!   units: `q <inverse page transform> cm <page units → points> cm … Q`, appended after the
//!   original content. Resource names start with a prefix the page does not use yet (`Pl`
//!   normally), and they are added to a copy of the page's resources, so a grafted page's own
//!   resources are never changed in place.
//! - **Saving.** Garbage collection level 3, compressed streams and fonts. With `keep_password` and
//!   an encrypted source, AES-256 with the source's permission flags (its `/Encrypt /P`): a source
//!   that needs a password to open gets the session password as user and owner password (the
//!   original owner password is unknown); a source that opens without one (owner password only)
//!   keeps an empty user password and gets a fresh random owner password, made per export and never
//!   stored, logged or returned (controller decision, 2026-12-05). Written to a new `.part` file
//!   and named when complete (`place`): over the file at `dest` only when it is still the one
//!   `job.replace` names, else under the next free name; on any error or cancel the `.part` file is
//!   removed and an earlier file stays as it was. An export of no pages writes nothing, as PNG and
//!   SVG.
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
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use mupdf::pdf::{
    Encryption, PdfDocument, PdfGraftMap, PdfObject, PdfPage, PdfWriteOptions, Permission,
};
use mupdf::{Buffer, Image, Matrix};

use zeroize::Zeroizing;

use crate::error::RenderError;
use crate::export::asset;
use crate::export::pdf_annots::{self, REACH_BUDGET, Reach};
use crate::export::pdf_content;
use crate::export::pdf_ops::{Group, Gs, Ops, byte_fraction};
use crate::export::place::{Output, Part};
use crate::export::{ExportJob, ExportedFile, Flaws, ImageCheck};
use crate::ink::{Blend, HighlightRect};
use crate::pens::PenRegistry;
use crate::pens::models::StrokeGeom;
use crate::vector::device::{MASK_WORK_BUDGET, MAX_IMAGE_PX, ReplayStats, mask_areas};
use crate::vector::layers::{MAX_MASKS, Op};
use crate::vector::text::{self, Fonts};
use crate::vector::{
    CLIP_MARGIN, COORD_LIMIT, ClipBox, FontFace, LayerItem, LayerItems, PathSink, TextLine, VItem,
    VectorPage, build, docs, emit_eraser, emit_run, grain, highlight_outline, prim_shape,
    run_ranges, stroke_bounds, union,
};

/// The largest password MuPDF's writer stores: `pdf_write_options` keeps passwords in 128-byte
/// NUL-terminated buffers.
const MAX_PASSWORD_BYTES: usize = 127;

/// The start of the error message for a session password that cannot be kept (the UI tells it
/// from other `RenderError::MuPdf` errors by this text).
const UNKEEPABLE_PASSWORD: &str = "this password cannot be kept on export";

/// How deep eraser masks nest in a PDF: half of [`MAX_MASKS`], the depth SVG uses. Each level is a
/// soft-masked transparency group, and MuPDF's PDF interpreter runs out of its 256-entry exception
/// stack near 64 of them: measured on a 1,000-run layer, 60 levels render with plain fineliner
/// dots inside (64 fail with "exception stack overflow") and 52 with grained pencil strokes, whose
/// own soft mask adds levels (60 fail). 32 leaves that room twice over, for viewers'
/// own nesting too; deeper layers are planned in chunks, still exactly, up to the work budget.
const PDF_MASK_DEPTH: usize = MAX_MASKS / 2;

/// Page units added around a group's or soft mask's `/BBox`. A form's bounding box clips, with
/// anti-aliasing, so a box touching what it holds (a stroke's bounds touch the stroke) thinned
/// that edge by a fraction of a pixel; this keeps the clip a pixel or more away at 57 dpi and up.
const BBOX_PAD: f64 = 4.0;

/// Writes `job` as one PDF at `job.dest` (see the module documentation) and returns it; `None`,
/// writing nothing, for a job with no pages. `progress(done, total)` follows each page; `cancel`
/// is checked before each page, through the annotation phase and once more before saving.
///
/// # Errors
///
/// [`RenderError::Cancelled`] when cancelled; `Password` for an encrypted source without its
/// password (also when only note pages are exported but `keep_password` asks to keep its
/// protection); `MuPdf` for a destination without a file name, a password MuPDF cannot store
/// (over 127 bytes: the message starts with [`UNKEEPABLE_PASSWORD`]), a source page that does not
/// exist or is not a PDF page, a missing source, or a MuPDF failure (whose text may contain the
/// source's path: log errors by kind only); `Io` and `Format` as `build` (`Io` also when no
/// random bytes can be read for a kept owner-only protection).
pub(crate) fn write(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
) -> Result<Option<ExportedFile>, RenderError> {
    if job.pages.is_empty() {
        return Ok(None);
    }
    // Removed again if anything below fails.
    let (part, mut file) = Part::create(&job.dest)?;
    let written = write_part(job, pens, progress, cancel, &mut file);
    let flaws = file.checked(written)?;
    let path = part.complete(file)?.finish(&job.dest, job.replace)?;
    Ok(Some(flaws.file(path)))
}

/// The session password to keep: `None` without `keep_password` or without a password; an error
/// for one MuPDF cannot store whole (the error never contains it).
fn kept_password(job: &ExportJob) -> Result<Option<&str>, RenderError> {
    let Some(password) = job.password.as_deref().filter(|_| job.keep_password) else {
        return Ok(None);
    };
    if password.len() > MAX_PASSWORD_BYTES || password.contains('\0') {
        return Err(RenderError::MuPdf(format!(
            "{UNKEEPABLE_PASSWORD}: MuPDF stores at most {MAX_PASSWORD_BYTES} bytes"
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

    /// The source's permission flags as its `/Encrypt /P` states them: what it allows a user who
    /// opened it without the owner password (`permissions()` reports everything allowed once the
    /// session's password happens to be the owner's).
    fn flags(&self) -> Result<Permission, RenderError> {
        let p = self
            .doc
            .trailer()?
            .get_dict("Encrypt")?
            .map(|e| e.get_dict("P"))
            .transpose()?
            .flatten();
        Ok(match p {
            Some(p) if p.is_int()? => Permission::from_bits_truncate(p.as_int()? as u32),
            _ => self.doc.permissions(),
        })
    }
}

/// How an export is encrypted (EXP-03). Not `Debug`: it holds passwords.
struct Protection {
    user: Zeroizing<String>,
    owner: Zeroizing<String>,
    flags: Permission,
}

/// What `keep_password` keeps of `src` (see the module documentation): nothing without
/// `keep_password` or for an open source; for a source that opens without a password (owner
/// password only), its flags under an empty user password and a fresh random owner password; else
/// its flags under the session password as user and owner password.
///
/// # Errors
///
/// `MuPdf` for a session password MuPDF cannot store or a MuPDF failure; `Io` when the source
/// cannot be opened again or no random bytes can be read.
fn protection(job: &ExportJob, src: &Source) -> Result<Option<Protection>, RenderError> {
    if !job.keep_password || !src.encrypted()? {
        return Ok(None);
    }
    let flags = src.flags()?;
    // A fresh handle, so the session's authenticated one is not re-authenticated with "".
    let path = job
        .source_pdf
        .as_deref()
        .ok_or_else(|| RenderError::MuPdf("source PDF missing".into()))?;
    if !mupdf::Document::open(path)?.needs_password()? {
        return Ok(Some(Protection {
            user: Zeroizing::new(String::new()),
            owner: fresh_owner_password()?,
            flags,
        }));
    }
    Ok(kept_password(job)?.map(|password| Protection {
        user: Zeroizing::new(password.to_owned()),
        owner: Zeroizing::new(password.to_owned()),
        flags,
    }))
}

/// A random owner password for one export: 32 bytes from the operating system's random source
/// (`/dev/urandom`) as 64 hex digits. Never stored, logged or returned.
fn fresh_owner_password() -> Result<Zeroizing<String>, RenderError> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes[..])?;
    let mut password = Zeroizing::new(String::with_capacity(64));
    for b in bytes.iter() {
        for nibble in [b >> 4, b & 0xF] {
            password.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
        }
    }
    Ok(password)
}

/// Builds the whole document and writes it to `file`; what is wrong with any of its pages.
fn write_part(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
    file: &mut Output,
) -> Result<Flaws, RenderError> {
    let mut source: Option<Source> = None;
    let mut protection_kept: Option<Protection> = None;
    // Keeping the protection needs the source's state and permissions even when no page of it is
    // exported; without the password this is a `Password` error.
    if job.keep_password && job.source_pdf.is_some() {
        let src = Source::open(job)?;
        protection_kept = protection(job, &src)?;
        source = Some(src);
    }
    let mut out = PdfDocument::new();
    // One graft map for the whole export (declared after `out`, so dropped before it).
    let mut map: Option<PdfGraftMap> = None;
    let mut fonts = Fonts::new(&job.fonts);
    let mut font_objs: HashMap<FontFace, PdfObject> = HashMap::new();
    // Page resources copied for this export ([`ResourceCopies`]).
    let mut copies = ResourceCopies::new(COPY_BUDGET);
    let mut flaws = Flaws::default();
    let mut images = ImageCheck::default();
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
                if map.is_none() {
                    map = Some(out.new_graft_map()?);
                }
                let (Some(src), Some(map)) = (source.as_ref(), map.as_mut()) else {
                    return Err(RenderError::MuPdf("source PDF missing".into()));
                };
                pdf_content::graft_page(&mut out, map, &src.doc, n)?;
                let mut pg = out.load_pdf_page(at)?;
                pdf_content::isolate_original(&mut out, &mut pg)?;
                grafted.push((index, n));
                pg
            }
            None => out.new_page((vp.size_pt.0, vp.size_pt.1))?,
        };
        let mut overlay = Overlay::new(&vp, &pg, &mut copies)?;
        overlay.draw(&mut out, &mut fonts, &vp)?;
        flaws = flaws.and(Flaws::of(&vp, &overlay.stats, &mut images));
        overlay.attach(&mut out, &mut pg, &mut fonts, &mut font_objs, &mut copies)?;
        progress(index + 1, total);
    }
    if let (Some(src), Some(map)) = (source.as_ref(), map.as_mut()) {
        let mut reach = Reach::new(REACH_BUDGET);
        pdf_annots::carry(&mut out, map, &src.doc, &grafted, &mut reach, cancel)?;
        pdf_annots::copy_optional_content(&mut out, map, &src.doc, &mut reach)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(RenderError::Cancelled);
    }
    let mut options = PdfWriteOptions::default();
    options
        .set_garbage_level(3)
        .set_compress(true)
        .set_compress_fonts(true);
    // The options keep a copy of the passwords (and MuPDF more while writing), freed but not
    // cleared: a documented residual. `PdfWriteOptions` is `Copy`, so blanking it afterwards
    // would reach none of the copies.
    if let Some(p) = &protection_kept {
        options
            .set_encryption(Encryption::Aes256)
            .set_user_password(&p.user)
            .set_owner_password(&p.owner)
            .set_permissions(Permission::from_bits_truncate(p.flags.bits()));
    }
    out.write_to_with_options(file, options)?;
    Ok(flaws)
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
    /// What was merged or left out to stay within a budget, kept as the device path keeps it.
    stats: ReplayStats,
}

impl Overlay {
    /// An empty overlay for `vp` on `pg`: a resource prefix the page does not use yet, and the
    /// page's inverse transform.
    fn new(
        vp: &VectorPage,
        pg: &PdfPage,
        copies: &mut ResourceCopies,
    ) -> Result<Overlay, RenderError> {
        let resources = match pg.object().get_dict_inheritable("Resources")? {
            Some(r) if r.is_dict()? => Some(r),
            _ => None,
        };
        let prefix = copies.prefix(resources.as_ref())?;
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
            stats: ReplayStats::default(),
        })
    }

    /// The `/BBox` of a group or soft mask holding what lies in `area` (page units, on the page):
    /// `area` grown by [`BBOX_PAD`], within the page grown by as much.
    fn group_box(&self, area: [f64; 4]) -> [f32; 4] {
        let padded = ClipBox::around(area[0], area[1], area[2], area[3], BBOX_PAD);
        self.page_units
            .grown(BBOX_PAD)
            .intersect([padded.x0, padded.y0, padded.x1, padded.y1])
            .map_or([0.0; 4], bbox)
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
            self.group_box(area),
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

    /// Typed text as real text: each line laid out by `text::layout` (the device path's own
    /// layout) and written as one `TJ` in its face (embedded when attached), every glyph
    /// advancing by the font's own advance × size: a `TJ` adjustment gives back what the PDF's
    /// widths drop (MuPDF writes `/W` as `(int)(advance × 1000)`, truncated, in
    /// `pdf_add_cid_font_widths`); a glyph whose advance is not finite gets none (the pen does
    /// not move on). The strike bar is the layout's. Lines that are not `text::drawable` are left
    /// out, as there.
    fn text(&mut self, lines: &[TextLine], fonts: &mut Fonts<'_>) -> Result<(), RenderError> {
        self.ops.raw("q\n");
        self.ops.fill_rgb(0x0000_00FF);
        let mut skipped = 0_u32;
        for line in lines {
            if !text::drawable(line) {
                skipped += 1;
                continue;
            }
            let laid = text::layout(fonts.get(line.font)?, line)?;
            let run: Vec<(u16, f32)> = laid
                .glyphs
                .iter()
                .map(|g| {
                    let adjust = g
                        .advance
                        .map_or(0.0, |em| (em * 1000.0) as i32 as f32 - em * 1000.0);
                    (u16::try_from(g.gid).unwrap_or(0), adjust)
                })
                .collect();
            if !run.is_empty() {
                let n = match self.faces.iter().position(|f| *f == line.font) {
                    Some(n) => n,
                    None => {
                        self.faces.push(line.font);
                        self.faces.len() - 1
                    }
                };
                let n = u32::try_from(n).unwrap_or(u32::MAX);
                self.ops
                    .glyphs(n, line.size_px, line.x, line.baseline_y, &run);
            }
            if let Some(bar) = laid.strike {
                self.ops.rect(bar.map(f64::from));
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
            self.stats.merged_layers += 1;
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
                        .map_or([0.0; 4], |b| self.group_box(b));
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
            self.group_box(area),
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
        let area = self.group_box(area);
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
    /// pixels of the device path's whole-page grain image (`grain::grid`: one pixel per page unit,
    /// coarser past `grain::IMAGE_PX`) that cover every stroke of that strength on the page, plus
    /// one pixel all round so interpolation inside the strokes sees the same neighbours. A
    /// DeviceGray image XObject with `/Interpolate true`, as the device path draws it.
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
        let (upp, pw, ph) = grain::grid(w, h);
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
    /// draws it. Only a PNG or JPEG is decoded: an asset that does not begin with the PNG signature
    /// or the JPEG start is refused by its first bytes and never reaches MuPDF (G52). One refused so
    /// or that does not decode is left out and counted in `undecodable_images` (debug log); one with
    /// a corner beyond [`COORD_LIMIT`] is left out (debug log); one over [`MAX_IMAGE_PX`] is left
    /// out, counted and logged with its size only.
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
        if !asset::is_png_or_jpeg(png) {
            self.stats.undecodable_images += 1;
            tracing::debug!("image asset is neither PNG nor JPEG; not decoded or drawn");
            return Ok(());
        }
        let Ok(image) = Image::from_bytes(png) else {
            self.stats.undecodable_images += 1;
            tracing::debug!("image asset does not decode; not drawn");
            return Ok(());
        };
        if u64::from(image.width()) * u64::from(image.height()) > MAX_IMAGE_PX {
            self.stats.oversized_images += 1;
            tracing::warn!(
                width = image.width(),
                height = image.height(),
                limit = MAX_IMAGE_PX,
                "image asset over its pixel limit; not drawn"
            );
            return Ok(());
        }
        // MuPDF deduplicates identical images within the document (pdf_add_image).
        let obj = match out.add_image(&image) {
            Ok(obj) => obj,
            Err(_) if asset::damaged(png) => {
                self.stats.undecodable_images += 1;
                tracing::debug!("image asset does not decode; not drawn");
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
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

    /// Adds what was drawn to `pg`: its own copy of its resources (see [`ResourceCopies`]: the
    /// page's entries kept, resources shared with other pages or inherited never changed in
    /// meaning) with Paperline's ExtGStates, forms, images and fonts under the overlay's prefix,
    /// and the content stream appended as an overlay. A page with nothing drawn is left untouched.
    fn attach(
        self,
        out: &mut PdfDocument,
        pg: &mut PdfPage,
        fonts: &mut Fonts<'_>,
        font_objs: &mut HashMap<FontFace, PdfObject>,
        copies: &mut ResourceCopies,
    ) -> Result<(), RenderError> {
        if self.ops.is_empty() {
            return Ok(());
        }
        let prefix = self.prefix;
        let (content, gss, forms) = self.ops.finish();
        let mut page_obj = pg.object();
        let resources = match page_obj.get_dict_inheritable("Resources")? {
            Some(r) if r.is_dict()? => copies.page_copy(out, &r)?,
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
            let a = byte_fraction(gs.alpha);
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
            let mut sub = copies.kind_copy(out, resources.get_dict(kind)?)?;
            for (_, name, obj) in mine {
                sub.dict_put(name.as_str(), obj.clone())?;
            }
            resources.dict_put(kind, sub)?;
        }
        pg.insert_contents(out, &content, true)?;
        Ok(())
    }
}

/// Entries one export may copy or rewrite while giving inked pages their own resources (see
/// [`ResourceCopies`]): a backstop against hostile files only. A page costs the entries of its
/// resources dictionary plus those of each `/ExtGState`, `/XObject` or `/Font` dictionary it adds
/// to, all shallow copies; a shared resources object is rewritten once per export. 6,000,000
/// entries are about 150 MB at the measured ~25 bytes an entry, the scale of `MASK_BUDGET`. The
/// worst legitimate shape under the scale assumptions (2,400 pages), every page inked and adding
/// to a shared `/XObject` that lists 2,400 images, needs about 5,800,000; 500 such pages sharing
/// 2,000 images need about 1,000,000.
const COPY_BUDGET: u64 = 6_000_000;

/// The error an export over [`COPY_BUDGET`] fails with (the UI shows it).
const COPY_BUDGET_ERROR: &str = "the source's page resources are too large to copy: over 6,000,000 dictionary entries in one export";

/// The kinds of resources [`Overlay::attach`] adds entries to.
const EDITED_KINDS: [&str; 3] = ["ExtGState", "XObject", "Font"];

/// Copying of page resources for one export.
///
/// Each inked page gets its own resources dictionary (resources shared with other pages, forms
/// or inherited are never changed in meaning), holding the page's entries and Paperline's. The
/// copy is shallow, so it must hold no direct dictionary or array: when MuPDF renumbers objects on
/// save it rewrites the references inside each live object in place, once per object holding
/// them, so a direct container held by two objects (two pages' copies of one shared
/// `/Resources`, or a copy and its original still used by a form) is rewritten twice and its
/// references end as `null` or point at the wrong object; the pages' `/Font` entries became
/// `null` and lost their text in other viewers (found by Task C11a). So before a resources
/// dictionary is first copied, it is normalised in place: every direct dictionary or array it
/// holds, and every one held by its `/ExtGState`, `/XObject` and `/Font` dictionaries, becomes an
/// indirect object holding the same container (the same meaning; renumbering visits an indirect
/// object once). That happens once per resources object and export, so the work is the size of
/// the resources plus a shallow copy per page, never the size times the pages; nested containers
/// are never walked.
struct ResourceCopies {
    /// Entries left of [`COPY_BUDGET`].
    left: u64,
    /// Indirect objects (output numbers) already normalised, with the role they were met in:
    /// `true` as a page's resources (its own entries and its three kinds), `false` as one of
    /// the kinds (its own entries only). An object met in both roles is done for both.
    normalised: HashSet<(i32, bool)>,
    /// Paperline's name prefix for each shared resources object (output number).
    prefixes: HashMap<i32, String>,
}

impl ResourceCopies {
    fn new(budget: u64) -> ResourceCopies {
        ResourceCopies {
            left: budget,
            normalised: HashSet::new(),
            prefixes: HashMap::new(),
        }
    }

    /// Takes `n` entries from the budget, or fails without taking any.
    fn spend(&mut self, n: usize) -> Result<(), RenderError> {
        let n = u64::try_from(n).unwrap_or(u64::MAX);
        self.left = self
            .left
            .checked_sub(n)
            .ok_or_else(|| RenderError::MuPdf(COPY_BUDGET_ERROR.into()))?;
        Ok(())
    }

    /// Makes the dictionary `obj` (resolved when it is a reference) hold no direct dictionary or
    /// array, each becoming an indirect object; then does the same to its `/ExtGState`,
    /// `/XObject` and `/Font` dictionaries when `top`. Once per indirect object and role (a
    /// resources pass covers the kind role too); a direct `obj` is private to one page and done
    /// each time.
    fn normalise(
        &mut self,
        out: &mut PdfDocument,
        obj: &PdfObject,
        top: bool,
    ) -> Result<(), RenderError> {
        if obj.is_indirect()? {
            let num = obj.as_indirect()?;
            if !self.normalised.insert((num, top)) {
                return Ok(());
            }
            if top {
                self.normalised.insert((num, false));
            }
        }
        let Some(mut dict) = obj.resolve()? else {
            return Ok(());
        };
        if !dict.is_dict()? {
            return Ok(());
        }
        let n = dict.dict_len()?;
        self.spend(n)?;
        // Collect first, write after: MuPDF sorts an unsorted dictionary of more than 100 entries
        // on its first write, which would move entries under a walk by index and skip some.
        let mut lift = Vec::new();
        for i in 0..n {
            let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("resources".into()))?;
            // The key is read only for a container that moves (most entries are references).
            if let Some(val) = dict.get_dict_val(i)?
                && !val.is_indirect()?
                && (val.is_dict()? || val.is_array()?)
                && let Some(key) = dict.get_dict_key(i)?
            {
                lift.push((key, val));
            }
        }
        for (key, val) in lift {
            let held = out.add_object(&val)?;
            dict.dict_put(key, held)?;
        }
        if top {
            for kind in EDITED_KINDS {
                if let Some(sub) = dict.get_dict(kind)? {
                    self.normalise(out, &sub, false)?;
                }
            }
        }
        Ok(())
    }

    /// The page's own copy of its resources `r`: normalised first, then copied shallowly.
    fn page_copy(
        &mut self,
        out: &mut PdfDocument,
        r: &PdfObject,
    ) -> Result<PdfObject, RenderError> {
        self.normalise(out, r, true)?;
        self.spend(r.dict_len()?.saturating_add(1))?;
        Ok(r.copy_dict()?)
    }

    /// A shallow copy of `sub`, one of a page copy's `/ExtGState`, `/XObject` or `/Font`
    /// dictionaries (normalised with it), for Paperline's entries; a new dictionary when the page
    /// has none.
    fn kind_copy(
        &mut self,
        out: &mut PdfDocument,
        sub: Option<PdfObject>,
    ) -> Result<PdfObject, RenderError> {
        match sub {
            Some(d) if d.is_dict()? => {
                self.spend(d.dict_len()?.saturating_add(1))?;
                Ok(d.copy_dict()?)
            }
            _ => Ok(out.new_dict()?),
        }
    }

    /// Paperline's name prefix for a page with resources `resources` ([`free_prefix`]), worked
    /// out once per shared resources object.
    fn prefix(&mut self, resources: Option<&PdfObject>) -> Result<String, RenderError> {
        let Some(r) = resources else {
            return free_prefix(None);
        };
        if !r.is_indirect()? {
            return free_prefix(Some(r));
        }
        let num = r.as_indirect()?;
        if let Some(p) = self.prefixes.get(&num) {
            return Ok(p.clone());
        }
        let p = free_prefix(Some(r))?;
        self.prefixes.insert(num, p.clone());
        Ok(p)
    }
}

/// The first of `Pl`, `Pl1x`, `Pl2x`, … that no name in the page's `/ExtGState`, `/XObject` or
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

/// The first of `Pl`, `Pl1x`, `Pl2x`, … that none of `names` starts with, in one pass: `Pl` when
/// no name starts with it, else the smallest `k` no name starts `Pl<k>x` with. Each candidate is a
/// prefix of a name only when that name spells it exactly (candidates end in `x`), so parsing
/// each name's digits finds every taken `k` (a hostile `Pl`, `Pl1x` … `PlNx` costs N, not N²).
fn prefix_avoiding(names: &[Vec<u8>]) -> String {
    let mut taken: HashSet<u64> = HashSet::new();
    let mut any = false;
    for name in names {
        let Some(rest) = name.strip_prefix(b"Pl") else {
            continue;
        };
        any = true;
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || rest.first() == Some(&b'0') || rest.get(digits) != Some(&b'x') {
            continue;
        }
        if let Some(k) = rest
            .get(..digits)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| d.parse::<u64>().ok())
        {
            taken.insert(k);
        }
    }
    if !any {
        return "Pl".to_owned();
    }
    let k = (1_u64..).find(|k| !taken.contains(k)).unwrap_or(1);
    format!("Pl{k}x")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn resources_are_normalised_once_and_each_page_copy_shares_no_direct_container() {
        let mut doc = PdfDocument::new();
        let font = doc
            .add_object(&doc.new_object_from_str("<< /Type /Font >>").unwrap())
            .unwrap();
        let direct = doc
            .new_object_from_str(
                "<< /Font << >> /ProcSet [/PDF [/Text]] /ExtGState << /G << /ca 0.5 >> >> \
                 /ColorSpace << /CS0 [/Indexed /DeviceRGB 1 <000000FFFFFF>] >> >>",
            )
            .unwrap();
        direct
            .get_dict("Font")
            .unwrap()
            .unwrap()
            .dict_put("F1", font.clone())
            .unwrap();
        // What every container that will be lifted holds, printed before it moves.
        let printed = |res: &PdfObject, key: &str| {
            let v = res.get_dict(key).unwrap().unwrap();
            v.resolve().unwrap().unwrap().to_string()
        };
        let before: Vec<(&str, String)> = ["Font", "ProcSet", "ColorSpace"]
            .into_iter()
            .map(|k| (k, printed(&direct, k)))
            .collect();
        let before_g = printed(&direct.get_dict("ExtGState").unwrap().unwrap(), "G");
        assert_eq!(before_g, "<</ca .5>>");
        let shared = doc.add_object(&direct).unwrap();
        let mut copies = ResourceCopies::new(COPY_BUDGET);
        let a = copies.page_copy(&mut doc, &shared).unwrap();
        let left = copies.left;
        let b = copies.page_copy(&mut doc, &shared).unwrap();
        // The second page only copies: 4 entries + 1, no second normalisation.
        assert_eq!(left - copies.left, 5);
        for (what, res) in [
            ("shared", shared.resolve().unwrap().unwrap()),
            ("a", a.clone()),
            ("b", b.clone()),
        ] {
            for key in ["Font", "ProcSet", "ExtGState", "ColorSpace"] {
                let v = res.get_dict(key).unwrap().unwrap();
                assert!(v.is_indirect().unwrap(), "{what} /{key} is a reference");
            }
            let gs = res.get_dict("ExtGState").unwrap().unwrap();
            assert!(
                gs.get_dict("G").unwrap().unwrap().is_indirect().unwrap(),
                "{what} /G"
            );
            // Every lifted object holds exactly what the container held.
            for (key, text) in &before {
                assert_eq!(&printed(&res, key), text, "{what} /{key}");
            }
            let gs = gs.resolve().unwrap().unwrap();
            assert_eq!(printed(&gs, "G"), before_g, "{what} /G");
        }
        // The reference to the font is the same object.
        let f1 = a
            .get_dict("Font")
            .unwrap()
            .unwrap()
            .get_dict("F1")
            .unwrap()
            .unwrap();
        assert_eq!(f1.as_indirect().unwrap(), font.as_indirect().unwrap());
        // A page's edited kind is its own copy: the other page and the original do not see it.
        let mut gs = copies
            .kind_copy(&mut doc, a.get_dict("ExtGState").unwrap())
            .unwrap();
        gs.dict_put("PlGS0", PdfObject::new_int(1).unwrap())
            .unwrap();
        let mut a = a;
        a.dict_put("ExtGState", gs).unwrap();
        for res in [b, shared.resolve().unwrap().unwrap()] {
            let gs = res.get_dict("ExtGState").unwrap().unwrap();
            assert!(gs.get_dict("PlGS0").unwrap().is_none());
        }
        // A missing kind gets a new dictionary.
        assert_eq!(
            copies
                .kind_copy(&mut doc, None)
                .unwrap()
                .dict_len()
                .unwrap(),
            0
        );
    }

    #[test]
    fn a_dictionary_met_as_a_kind_is_normalised_again_as_resources() {
        let mut doc = PdfDocument::new();
        let d = doc
            .add_object(
                &doc.new_object_from_str("<< /ExtGState << /GA << /ca 0.5 >> >> >>")
                    .unwrap(),
            )
            .unwrap();
        let r1 = doc
            .add_object(
                &doc.new_object_from_str(&format!(
                    "<< /XObject {} 0 R >>",
                    d.as_indirect().unwrap()
                ))
                .unwrap(),
            )
            .unwrap();
        let mut copies = ResourceCopies::new(COPY_BUDGET);
        // Met as r1's /XObject: only d's own entries are lifted.
        copies.page_copy(&mut doc, &r1).unwrap();
        let ext = d
            .resolve()
            .unwrap()
            .unwrap()
            .get_dict("ExtGState")
            .unwrap()
            .unwrap();
        assert!(ext.is_indirect().unwrap());
        let ga = |ext: &PdfObject| {
            ext.resolve()
                .unwrap()
                .unwrap()
                .get_dict("GA")
                .unwrap()
                .unwrap()
        };
        assert!(
            !ga(&ext).is_indirect().unwrap(),
            "a kind's own entries are not walked"
        );
        // Met as a page's resources: its /ExtGState is normalised too.
        copies.page_copy(&mut doc, &d).unwrap();
        assert!(
            ga(&ext).is_indirect().unwrap(),
            "d as resources normalises its kinds"
        );
        assert!(
            copies
                .normalised
                .contains(&(d.as_indirect().unwrap(), true))
        );
        assert!(
            copies
                .normalised
                .contains(&(d.as_indirect().unwrap(), false))
        );
    }
    #[test]
    fn the_resource_budget_counts_entries_and_fails_without_taking_any() {
        let mut doc = PdfDocument::new();
        let shared = doc
            .add_object(
                &doc.new_object_from_str("<< /A [1 2 3] /B 4 /XObject << /X 5 >> >>")
                    .unwrap(),
            )
            .unwrap();
        // Normalising: 3 top-level entries + 1 in /XObject; the copy: 3 + 1.
        let mut exact = ResourceCopies::new(8);
        exact.page_copy(&mut doc, &shared).unwrap();
        assert_eq!(exact.left, 0);
        // Already normalised: a copy costs 4.
        let mut short = ResourceCopies::new(3);
        short.normalised.extend(exact.normalised.iter().copied());
        match short.page_copy(&mut doc, &shared) {
            Err(RenderError::MuPdf(m)) => assert_eq!(m, COPY_BUDGET_ERROR),
            other => panic!("{:?}", other.err()),
        }
        assert_eq!(short.left, 3, "nothing taken");
    }

    #[test]
    fn the_prefix_of_a_shared_resources_object_is_worked_out_once() {
        let mut doc = PdfDocument::new();
        let shared = doc
            .add_object(
                &doc.new_object_from_str("<< /XObject << /PlX0 1 >> >>")
                    .unwrap(),
            )
            .unwrap();
        let mut copies = ResourceCopies::new(COPY_BUDGET);
        assert_eq!(copies.prefix(Some(&shared)).unwrap(), "Pl1x");
        // A changed object keeps its first answer: the prefix is read once per export.
        shared
            .resolve()
            .unwrap()
            .unwrap()
            .get_dict("XObject")
            .unwrap()
            .unwrap()
            .dict_put("Pl1xX0", PdfObject::new_int(1).unwrap())
            .unwrap();
        assert_eq!(copies.prefix(Some(&shared)).unwrap(), "Pl1x");
        assert_eq!(copies.prefixes.len(), 1);
        assert_eq!(copies.prefix(None).unwrap(), "Pl");
    }

    #[test]
    fn the_prefix_avoids_every_name_the_page_already_uses() {
        assert_eq!(prefix_avoiding(&[]), "Pl");
        assert_eq!(prefix_avoiding(&[b"GS0".to_vec(), b"F1".to_vec()]), "Pl");
        assert_eq!(prefix_avoiding(&[b"PlGS0".to_vec()]), "Pl1x");
        assert_eq!(
            prefix_avoiding(&[b"Plum".to_vec(), b"Pl1xGS0".to_vec()]),
            "Pl2x"
        );
        assert_eq!(
            prefix_avoiding(&[b"Pl".to_vec(), b"Pl01xA".to_vec(), b"Pl2x".to_vec()]),
            "Pl1x",
            "Pl01x does not take Pl1x"
        );
        // A hostile page naming every candidate up to 20,000: still one pass.
        let mut many: Vec<Vec<u8>> = (1..=20_000)
            .map(|k| format!("Pl{k}xF").into_bytes())
            .collect();
        many.push(b"Pl".to_vec());
        let start = std::time::Instant::now();
        assert_eq!(prefix_avoiding(&many), "Pl20001x");
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
        // Whatever it returns, no name starts with it.
        for names in [vec![b"Pl3x".to_vec(), b"Pl".to_vec()], many] {
            let p = prefix_avoiding(&names);
            assert!(names.iter().all(|n| !n.starts_with(p.as_bytes())), "{p}");
        }
    }

    #[test]
    fn group_boxes_keep_a_margin_around_what_they_hold_within_the_page() {
        let vp = VectorPage {
            size_pt: (200.0, 200.0),
            size_units: (200.0, 200.0),
            to_pt: [1.0, 0.0, 0.0, 1.0, 100.0, 0.0],
            items: Vec::new(),
            truncated: false,
        };
        let mut out = PdfDocument::new();
        let pg = out.new_page((200.0, 200.0)).unwrap();
        let overlay = Overlay::new(&vp, &pg, &mut ResourceCopies::new(COPY_BUDGET)).unwrap();
        assert_eq!(
            overlay.group_box([-10.0, 20.0, 10.0, 30.0]),
            [-14.0, 16.0, 14.0, 34.0]
        );
        assert_eq!(
            overlay.group_box([-100.0, 0.0, 100.0, 200.0]),
            [-104.0, -4.0, 104.0, 204.0],
            "at most the page grown by the margin"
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
        let mut overlay = Overlay::new(&vp, &pg, &mut ResourceCopies::new(COPY_BUDGET)).unwrap();
        assert_eq!(overlay.prefix, "Pl1x");
        let set = crate::vector::FontSet::default();
        let mut fonts = Fonts::new(&set);
        overlay.draw(&mut out, &mut fonts, &vp).unwrap();
        overlay
            .attach(
                &mut out,
                &mut pg,
                &mut fonts,
                &mut HashMap::new(),
                &mut ResourceCopies::new(COPY_BUDGET),
            )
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
            replace: None,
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
    fn fresh_owner_passwords_are_64_random_hex_digits() {
        let a = fresh_owner_password().unwrap();
        let b = fresh_owner_password().unwrap();
        for p in [&a, &b] {
            assert_eq!(p.len(), 64);
            assert!(p.chars().all(|c| c.is_ascii_hexdigit()), "hex");
            assert!(p.len() <= MAX_PASSWORD_BYTES, "MuPDF stores it whole");
        }
        assert_ne!(*a, *b, "fresh every time");
    }

    #[test]
    fn an_image_neither_png_nor_jpeg_is_left_out_and_counted() {
        // A 2 × 2 binary PPM (P6), which MuPDF reads, and the same pixels as a PNG.
        let pixels = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let mut ppm = b"P6\n2 2\n255\n".to_vec();
        ppm.extend(pixels);
        let image = Image::from_bytes(&ppm).unwrap();
        assert_eq!((image.width(), image.height()), (2, 2), "MuPDF reads it");
        let png = {
            let rgb = mupdf::Colorspace::device_rgb();
            let mut pix = mupdf::Pixmap::new_with_w_h(&rgb, 2, 2, false).unwrap();
            let stride = usize::try_from(pix.stride()).unwrap();
            for (y, row) in pixels.chunks(6).enumerate() {
                pix.samples_mut()[y * stride..y * stride + 6].copy_from_slice(row);
            }
            let mut png = Vec::new();
            pix.write_to(&mut png, mupdf::ImageFormat::PNG).unwrap();
            png
        };
        // The overlay of a 200 × 200 unit note page placing `bytes`: what it counted, and the
        // image XObjects it added.
        let overlay_of = |bytes: &[u8]| {
            let k = 72.0 / 226.0;
            let quad = [[-60.0, 40.0], [60.0, 40.0], [60.0, 160.0], [-60.0, 160.0]];
            let vp = VectorPage {
                size_pt: (200.0 * k, 200.0 * k),
                size_units: (200.0, 200.0),
                to_pt: [k, 0.0, 0.0, k, 100.0 * k, 0.0],
                items: vec![
                    VItem::Paper,
                    VItem::Layer(LayerItems {
                        index: 0,
                        items: vec![LayerItem::Image {
                            quad,
                            png: std::sync::Arc::from(bytes),
                        }],
                    }),
                ],
                truncated: false,
            };
            let mut out = PdfDocument::new();
            let pg = out.new_page((vp.size_pt.0, vp.size_pt.1)).unwrap();
            let mut copies = ResourceCopies::new(COPY_BUDGET);
            let mut overlay = Overlay::new(&vp, &pg, &mut copies).unwrap();
            let set = crate::vector::FontSet::default();
            overlay.draw(&mut out, &mut Fonts::new(&set), &vp).unwrap();
            (overlay.stats, overlay.images.len())
        };
        let (stats, images) = overlay_of(&ppm);
        assert_eq!(images, 0, "not drawn");
        assert_eq!(stats.undecodable_images, 1, "{stats:?}");
        // Positive control: the PNG is drawn.
        let (stats, images) = overlay_of(&png);
        assert_eq!((images, stats.undecodable_images), (1, 0));
    }
}
