// SPDX-License-Identifier: AGPL-3.0-or-later
//! Export to PDF, PNG, SVG and `.rmdoc` (spec §8.10), and the shared CPU render path of thumbnails
//! and goldens. Every format draws a page through one vector page (`crate::vector`). PNG, SVG and
//! `render_page_cpu`: Task C10a; PDF and `.rmdoc`: Task C10b; image assets decoded for the screen
//! ([`asset`]): Task E11.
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

pub mod asset;
mod pdf;
mod pdf_annots;
mod pdf_content;
mod pdf_ops;
mod place;
pub(crate) mod raster;
mod rmdoc;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use pl_format::crdt::CrdtId;
use pl_format::template::TemplatePrim;
use zeroize::Zeroizing;

use crate::error::RenderError;
use crate::geom::PageDescriptor;
use crate::pens::PenRegistry;
use crate::vector::device::ReplayStats;
use crate::vector::text::Fonts;
use crate::vector::{FontSet, LayerItem, TextLine, VItem, VectorPage};
pub use place::FileIdentity;
use raster::PageFormat;

/// One page to draw: its description, ink, template, typed text and image assets.
#[derive(Clone)]
pub struct ExportPage {
    /// The page.
    pub desc: PageDescriptor,
    /// Its `.rm` file, if it has one.
    pub rm_bytes: Option<Arc<[u8]>>,
    /// Its template evaluated for its size (C8), shared by the pages that draw the same; `None`
    /// draws no template.
    pub template: Option<Arc<[TemplatePrim]>>,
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
    /// PDF only: the file the user agreed to replace (a save dialog's answer, [`FileIdentity::of`]
    /// at that moment). It is replaced if it is still the file at `dest` when the export is
    /// complete; any other file there is not: the export takes the next free name. PNG and SVG never
    /// replace a file, whatever this says.
    pub replace: Option<FileIdentity>,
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
    /// its work budget and merged masks, so later ink may be over-erased; the page's ink was
    /// over its memory budget and only what fitted was drawn (as `PageInk::over_budget`); or an
    /// image asset declared more than 64 Mi pixels and was left out. Only hostile or pathological
    /// pages set it; always `false` for an image from elsewhere.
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
    /// Its drawing is not exact: an eraser plan was over its work budget and merged masks, or a
    /// page's ink was over its memory budget and only what fitted was drawn.
    pub approximated: bool,
    /// An image it places was left out: it is neither PNG nor JPEG (refused by its first bytes,
    /// never decoded), it does not decode, or it declares more than 64 Mi pixels.
    pub incomplete: bool,
}

/// What is wrong with a drawn page, or with a file of several: the flags of [`ExportedFile`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Flaws {
    approximated: bool,
    incomplete: bool,
}

impl Flaws {
    /// The flaws of page `vp` as its drawing (`stats`) and its images tell them.
    pub(crate) fn of(vp: &VectorPage, stats: &ReplayStats, images: &mut ImageCheck) -> Flaws {
        Flaws {
            approximated: vp.truncated || stats.merged_layers > 0,
            incomplete: stats.oversized_images > 0
                || stats.undecodable_images > 0
                || images.any_damaged(vp),
        }
    }

    /// These flaws and `other`'s.
    pub(crate) fn and(self, other: Flaws) -> Flaws {
        Flaws {
            approximated: self.approximated || other.approximated,
            incomplete: self.incomplete || other.incomplete,
        }
    }

    /// The file at `path`, which has these flaws.
    pub(crate) fn file(self, path: PathBuf) -> ExportedFile {
        ExportedFile {
            path,
            approximated: self.approximated,
            incomplete: self.incomplete,
        }
    }
}

/// Which of an export's image assets are damaged after a good header: MuPDF reads such an image
/// without an error and then draws nothing, or (SVG, PDF) hands it on as it is. So each is decoded
/// once per export, apart from the drawing.
#[derive(Default)]
pub(crate) struct ImageCheck {
    /// By the address of its bytes, which the job holds until the export ends.
    damaged: HashMap<*const u8, bool>,
}

impl ImageCheck {
    /// Whether an image `vp` places is PNG or JPEG but does not decode whole (`asset::damaged`).
    /// One of another format, or without even a header, is counted by the drawing instead
    /// (`ReplayStats::undecodable_images`).
    fn any_damaged(&mut self, vp: &VectorPage) -> bool {
        let mut any = false;
        for item in &vp.items {
            let VItem::Layer(layer) = item else { continue };
            for item in &layer.items {
                if let LayerItem::Image { png, .. } = item {
                    any |= *self
                        .damaged
                        .entry(png.as_ptr())
                        .or_insert_with(|| asset::damaged(png));
                }
            }
        }
        any
    }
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
/// `Io` for an unreadable source; `MuPdf` for a width of 0, a raster over 36 Mi pixels, a PDF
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
    raster::check_raster(width_px, height)?;
    let depth = raster::mask_depth(u64::from(width_px) * u64::from(height));
    let mut fonts = Fonts::new(fonts);
    let (list, stats) = raster::record(&vp, &mut fonts, doc.as_ref(), depth)?;
    let mut image = raster::rgba(&list, width_px, height, scale)?;
    image.approximated = vp.truncated || stats.approximated();
    Ok(image)
}

/// Exports `job` (spec §8.10, EXP-01 to EXP-04).
///
/// - **PDF** writes one file at `job.dest` and returns it as the one [`ExportedFile`]: original
///   PDF pages grafted as vector with their links, annotations and optional-content layers,
///   their original content kept apart from the overlay however unbalanced its `q`/`Q`; note
///   pages as new pages; and Paperline's ink, highlights, template and typed text (real,
///   selectable text in embedded fonts) on top as vector. With `keep_password` and an encrypted
///   source, the output is AES-256 encrypted with the source's permission flags (EXP-03): under
///   the session's password as user and owner password, or, for a source that opens without a
///   password (owner password only), under an empty user password and a fresh random owner
///   password that is never stored, logged or returned. Otherwise it is open. Eraser masks nest at
///   most 32 deep (MuPDF's PDF interpreter overflows near 64), and the file is `approximated` or
///   `incomplete` when any of its pages is. A job with no pages writes nothing
///   and returns no file, as PNG and SVG do.
/// - **PNG and SVG** write one file per page beside `job.dest`, named `<stem>-<NNN>.<png|svg>`
///   (`NNN` the 1-based page number, at least three digits), and return their paths in page
///   order; PNG renders at `dpi` (`set_resolution` records it), SVG keeps points with text as
///   paths. Eraser masks nest as deep as a PNG's raster allows (144 MiB of masks).
///
/// Files are written to new `.part` files and named only once all are written, so a failed or
/// cancelled export leaves no new file. A file that exists is never replaced, also not one that
/// appears while the export draws, except, by a PDF, the very file [`ExportJob::replace`] names: a
/// taken name moves the PDF to `<stem> (2).pdf` (or the next free number) and the pages of a PNG or
/// SVG export, all together, to `<stem> (2)-<NNN>`. The returned paths are the ones written.
/// `progress(done, total)` follows each page; `cancel` is checked before each page (for PDF also
/// while links and annotations are carried over, and once more before the file is written). A
/// source PDF is opened once with `job.password` (VIEW-11: an encrypted source exports once the
/// session has its password).
///
/// Runs on the caller's thread with MuPDF's shared context: never call it on the GUI thread.
///
/// # Errors
///
/// [`RenderError::Cancelled`] when cancelled and after [`abandon`]; `Password`, `Format`, `Io` and `MuPdf` as
/// [`render_page_cpu`] (also a dpi of 0, a PNG over 36 Mi pixels, a destination without a file
/// name, and for PDF a session password over 127 bytes that `keep_password` asks to keep: a
/// `MuPdf` error whose message starts with "this password cannot be kept on export", the text
/// the UI matches). The call's `.part` files are removed before it returns an error.
pub fn export(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
) -> Result<Vec<ExportedFile>, RenderError> {
    match job.format {
        ExportFormat::Pdf => Ok(pdf::write(job, pens, progress, cancel)?
            .into_iter()
            .collect()),
        ExportFormat::Png { dpi } => {
            raster::export_pages(job, pens, progress, cancel, PageFormat::Png(dpi))
        }
        ExportFormat::Svg => raster::export_pages(job, pens, progress, cancel, PageFormat::Svg),
    }
}

/// Stops every export of this process for good, as the app quits: removes every output file that is
/// not complete yet, the one being written included, and lets no export create or name a file any
/// more (it ends with [`RenderError::Cancelled`]). A page set is complete as a whole, so either all
/// of its files stay or none. Files of finished exports, and files an unfinished one was to replace,
/// stay as they are. It does not wait for an export that is drawing: the process may end right
/// after it. Only a crash or a kill leaves `.part` files behind.
///
/// Files on a disk that hangs make it wait as long as any other file operation would.
pub fn abandon() {
    place::abandon();
}

/// Lets exports write files again after [`abandon`] (a core that starts again in the same process).
pub fn resume() {
    place::resume();
}

/// Writes `files` (`(name in the bundle, file on disk)`, in the given order) into a `.rmdoc`
/// bundle at `dest` (spec §8.10, EXP-05): the files' bytes unchanged, through
/// `pl_format::rmdoc`; the path written. Before anything is read, the total size and count are
/// checked against the bundle format's limits (2 GiB, 100,000 files); the bundle is written to a
/// new `.part` file and named once complete: over the file at `dest` only when that is still
/// `replace`, the one the user agreed to replace, else under the next free name
/// (`<stem> (2).rmdoc`, …). It reads and writes files on the caller's thread: never call it on the
/// GUI thread.
///
/// # Errors
///
/// `Format(TooLarge)` over the limits (nothing read or written); `Io` for a file that cannot be
/// read or a bundle that cannot be written; `Format` for a name `pl_format::rmdoc` refuses;
/// `MuPdf` for a destination without a file name; `Cancelled` after [`abandon`].
pub fn export_rmdoc(
    files: &[(String, PathBuf)],
    dest: &Path,
    replace: Option<FileIdentity>,
) -> Result<PathBuf, RenderError> {
    rmdoc::write(files, dest, replace)
}

#[cfg(test)]
mod tests {
    use super::place::tests::{FAULT, Step};
    use super::*;
    use crate::geom::{Background, DocKey, NOTE_H, NOTE_W, PageGeometry};

    /// Exports two blank note pages (a `.rmdoc`: an empty bundle) as `n.<extension>` into `dir`.
    fn export_to(dir: &Path, extension: &str) -> Result<(), RenderError> {
        let dest = dir.join(format!("n.{extension}"));
        let replace = FileIdentity::of(&dest);
        let format = match extension {
            "pdf" => ExportFormat::Pdf,
            "png" => ExportFormat::Png { dpi: 72 },
            "svg" => ExportFormat::Svg,
            _ => return export_rmdoc(&[], &dest, replace).map(|_| ()),
        };
        let page = ExportPage {
            desc: PageDescriptor {
                doc: DocKey(1),
                page: pl_format::ids::PageId(uuid::Uuid::nil()),
                number: 1,
                geometry: PageGeometry::note(NOTE_W, NOTE_H),
                rm: None,
                template: None,
                background: Background::None,
            },
            rm_bytes: None,
            template: None,
            text: Vec::new(),
            hide_template: false,
            anchors: Vec::new(),
            images: Vec::new(),
        };
        let job = ExportJob {
            source_pdf: None,
            password: None,
            keep_password: false,
            pages: vec![page; 2],
            fonts: FontSet::default(),
            format,
            dest,
            replace,
        };
        let pens = PenRegistry::builtin();
        export(&job, &pens, &|_, _| {}, &AtomicBool::new(false)).map(|_| ())
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_the_disk_does_not_confirm_is_not_reported_as_written() {
        // E15 round 3 review I2: a network disk may say only at the sync that it is full or gone.
        for (extension, works) in [
            ("pdf", 0),
            ("rmdoc", 0),
            ("png", 0),
            ("png", 1),
            ("svg", 0),
            ("svg", 1),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let dest = dir.path().join(format!("n.{extension}"));
            std::fs::write(&dest, b"a file the user agreed to replace").unwrap();
            FAULT.set(Some((Step::Sync, works, 5))); // EIO
            let ended = export_to(dir.path(), extension);
            FAULT.set(None);
            assert!(
                matches!(&ended, Err(RenderError::Output(e)) if e.raw_os_error() == Some(5)),
                "{extension}, {works} syncs work: {ended:?}"
            );
            assert_eq!(names(dir.path()), [format!("n.{extension}")]);
            assert!(std::fs::read(&dest).unwrap() == b"a file the user agreed to replace");
            export_to(dir.path(), extension).unwrap();
        }
    }

    #[test]
    fn a_destination_that_cannot_be_written_is_told_from_a_document_that_cannot_be_read() {
        // E15 fix round 3, U3.
        use std::io::ErrorKind;
        let kind = |ended: Result<(), RenderError>| match ended {
            Err(RenderError::Output(e)) => e.kind(),
            other => panic!("{other:?}"),
        };
        let dir = tempfile::tempdir().unwrap();
        for extension in ["pdf", "png", "svg", "rmdoc"] {
            FAULT.set(Some((Step::Write, 0, 28))); // ENOSPC
            let ended = export_to(dir.path(), extension);
            FAULT.set(None);
            assert_eq!(kind(ended), ErrorKind::StorageFull, "{extension}");
            assert_eq!(names(dir.path()), Vec::<String>::new());
            let gone = export_to(&dir.path().join("gone"), extension);
            assert_eq!(kind(gone), ErrorKind::NotFound, "{extension}");
        }
        // The document's own file: not the destination's fault.
        let files = [("a/one.rm".to_owned(), dir.path().join("missing"))];
        assert!(matches!(
            export_rmdoc(&files, &dir.path().join("n.rmdoc"), None),
            Err(RenderError::Io(_))
        ));
    }
}
