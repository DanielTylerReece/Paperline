// SPDX-License-Identifier: AGPL-3.0-or-later
//! Export to PDF, PNG, SVG and `.rmdoc` (spec §8.10), and the shared CPU render path of thumbnails
//! and goldens. Every format draws a page through one vector page (`crate::vector`). PNG, SVG and
//! `render_page_cpu`: Task C10a; PDF and `.rmdoc`: Task C10b.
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

pub(crate) mod raster;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pl_format::crdt::CrdtId;
use pl_format::template::TemplatePrim;
use zeroize::Zeroizing;

use crate::error::RenderError;
use crate::geom::PageDescriptor;
use crate::pens::PenRegistry;
use crate::vector::text::Fonts;
use crate::vector::{FontSet, TextLine};
use raster::PageFormat;

/// One page to draw: its description, ink, template, typed text and image assets.
#[derive(Clone)]
pub struct ExportPage {
    /// The page.
    pub desc: PageDescriptor,
    /// Its `.rm` file, if it has one.
    pub rm_bytes: Option<Arc<[u8]>>,
    /// Its template evaluated for its size (C8); `None` draws no template.
    pub template: Option<Vec<TemplatePrim>>,
    /// Its typed text, laid out (E12).
    pub text: Vec<TextLine>,
    /// The template is hidden locally (VIEW-08).
    pub hide_template: bool,
    /// The layout position of each text anchor character (CR7, E12).
    pub anchors: Vec<AnchorOffset>,
    /// Image assets by id (CR2): the bytes of each 3.27 image the page places.
    pub images: Vec<([u8; 16], Arc<[u8]>)>,
}

/// Where the text layout put an anchor character (CR7), in page units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorOffset {
    /// The anchor character.
    pub char_id: CrdtId,
    /// x of the anchored group's origin.
    pub x: f32,
    /// Top of the line holding the character.
    pub y: f32,
}

/// An export request. Not `Clone` or `Debug`: it carries the session password.
pub struct ExportJob {
    /// The document's PDF, for PDF-backed pages.
    pub source_pdf: Option<PathBuf>,
    /// The session's password for an encrypted source.
    pub password: Option<Zeroizing<String>>,
    /// Re-encrypt the output with the source's password (PDF only).
    pub keep_password: bool,
    /// The pages, in order.
    pub pages: Vec<ExportPage>,
    /// Typed-text fonts.
    pub fonts: FontSet,
    /// What to write.
    pub format: ExportFormat,
    /// The output file (PDF), or the name the per-page files are numbered from (PNG, SVG).
    pub dest: PathBuf,
}

/// An export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// One PDF.
    Pdf,
    /// One PNG per page at `dpi`.
    Png {
        /// Pixels per inch.
        dpi: u32,
    },
    /// One SVG per page.
    Svg,
}

/// An opaque RGBA8 raster (premultiplied and straight are the same).
#[derive(Clone, PartialEq)]
pub struct RgbaImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width × height × 4` bytes, row-major.
    pub data: Vec<u8>,
    /// The drawing is not exact, and a warning with counts was logged: an eraser plan was over
    /// its work budget and merged masks, so later ink may be over-erased, or the page's ink was
    /// over its memory budget and only what fitted was drawn (as `PageInk::over_budget`). Only
    /// hostile or pathological pages set it; always `false` for an image from elsewhere.
    pub approximated: bool,
}

impl std::fmt::Debug for RgbaImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let note = if self.approximated {
            ", approximated"
        } else {
            ""
        };
        write!(f, "RgbaImage({}x{}{note})", self.width, self.height)
    }
}

/// One file an export wrote: for PNG and SVG one per page, in page order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedFile {
    /// Where.
    pub path: PathBuf,
    /// Its drawing is not exact, as [`RgbaImage::approximated`].
    pub approximated: bool,
}

/// Renders one page to an opaque RGBA raster `width_px` wide (its height follows the page's
/// aspect, rounded): the shared CPU render path of thumbnails and goldens (spec §8.1). The page
/// is built as a vector page (paper, PDF page or template, highlights, typed text, ink layers)
/// and rasterised by MuPDF. `source_pdf` is opened (once per thread, cached) only when a PDF page
/// is drawn, without a password.
///
/// Runs on the caller's thread with MuPDF's shared context: never call it on the GUI thread.
///
/// # Errors
///
/// [`RenderError::Password`] for an encrypted source; `Format` for a `.rm` that does not parse;
/// `Io` for an unreadable source; `MuPdf` for a width of 0, a raster over 32 Mi pixels, a PDF
/// page without `source_pdf`, or a MuPDF failure (whose text may contain the source's path: log
/// errors by kind only).
pub fn render_page_cpu(
    page: &ExportPage,
    pens: &PenRegistry,
    fonts: &FontSet,
    source_pdf: Option<&Path>,
    width_px: u32,
) -> Result<RgbaImage, RenderError> {
    if width_px == 0 {
        return Err(RenderError::MuPdf("width 0".into()));
    }
    let vp = crate::vector::build(page, pens)?;
    let doc = match (vp.needs_source(), source_pdf) {
        (false, _) => None,
        (true, Some(path)) => Some(crate::vector::docs::open(path, None)?),
        (true, None) => return Err(RenderError::MuPdf("source PDF missing".into())),
    };
    let scale = width_px as f32 / vp.size_pt.0;
    let height = raster::edge(vp.size_pt.1, scale)?;
    let pixels = u64::from(width_px) * u64::from(height);
    if pixels > raster::MAX_CPU_PIXELS {
        return Err(RenderError::MuPdf("raster too large".into()));
    }
    let depth = raster::mask_depth(pixels);
    let mut fonts = Fonts::new(fonts);
    let (list, stats) = raster::record(&vp, &mut fonts, doc.as_ref(), depth)?;
    let mut image = raster::rgba(&list, width_px, height, scale)?;
    image.approximated = vp.truncated || stats.merged_layers > 0;
    Ok(image)
}

/// Exports `job` (spec §8.10, EXP-02, EXP-04). PNG and SVG write one file per page beside
/// `job.dest`, named `<stem>-<NNN>.<png|svg>` (`NNN` the 1-based page number, at least three
/// digits), and return their paths in page order; PNG renders at `dpi` (`set_resolution` records
/// it), SVG keeps points with text as paths. Pages are written as `<name>.part` and renamed only
/// once all are written, so a failed or cancelled export leaves no new file and the files of a
/// previous export unchanged. `progress(done, total)` follows each page; `cancel` is checked
/// before each page. Eraser masks nest as deep as a PNG's raster allows (128 MiB of masks). A source PDF is opened once with `job.password` (VIEW-11: an encrypted
/// source exports once the session has its password). PDF export arrives with Task C10b.
///
/// Runs on the caller's thread with MuPDF's shared context: never call it on the GUI thread.
///
/// # Errors
///
/// [`RenderError::Cancelled`] when cancelled; `Password`, `Format`, `Io` and `MuPdf` as
/// [`render_page_cpu`] (also a dpi of 0, a PNG over 256 Mi pixels and a destination without a
/// file name). The call's `.part` files are removed before it returns an error.
pub fn export(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
) -> Result<Vec<ExportedFile>, RenderError> {
    match job.format {
        ExportFormat::Pdf => Err(RenderError::MuPdf(
            "PDF export arrives with Task C10b".into(),
        )),
        ExportFormat::Png { dpi } => {
            raster::export_pages(job, pens, progress, cancel, PageFormat::Png(dpi))
        }
        ExportFormat::Svg => raster::export_pages(job, pens, progress, cancel, PageFormat::Svg),
    }
}
