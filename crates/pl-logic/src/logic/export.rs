// SPDX-License-Identifier: AGPL-3.0-or-later
//! Export planning behind `ExportController` (Task E15; spec §4.9, §8.10, EXP-01 to EXP-05): the
//! request the dialog sends, the files it writes, the queue that hands typed-text blocks to the
//! Qt layout on the GUI thread (index deviation "Qt lays out lines"), the planner that turns a
//! cached document into pl-render's `ExportJob`, and the message ids the export finishes with.
//! Nothing here touches Qt; the planner runs off the GUI thread (O(pages)).
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pl_format::crdt::CrdtId;
use pl_format::ids::{DocId, Hash};
use pl_format::json::Content;
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::{ItemView, SceneView};
use pl_format::template::{Template, TemplateEnv, TemplatePrim};
use pl_render::error::RenderError;
use pl_render::export::{
    AnchorOffset, ExportFormat, ExportJob, ExportPage, ExportedFile, FileIdentity,
};
use pl_render::geom::{
    Background, DocKey, FileRef, PageDescriptor, PdfInfo, TemplateRef, describe_pages,
};
use pl_render::ink::AnchoredGroup;
use pl_render::template_draw::{builtin_template, methods_prims};
use pl_render::vector::{FontSet, TextLine};
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{FileRow, StoreHandle};
use zeroize::Zeroizing;

use crate::logic::canvas::asset_file;
use crate::logic::session::resolve_methods;
use crate::logic::textstyle::{Block, MAX_ANCHOR_REQUESTS, block_of};
use crate::logic::thumbs::image_asset_id;

/// An export format (spec §4.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// One PDF per document (EXP-01).
    Pdf,
    /// One PNG per page (EXP-02).
    Png,
    /// One SVG per page (EXP-02).
    Svg,
    /// The document's files, byte for byte, as a `.rmdoc` bundle (EXP-05).
    Rmdoc,
}

impl Format {
    /// The format of a QML string (`pdf|png|svg|rmdoc`).
    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "pdf" => Some(Format::Pdf),
            "png" => Some(Format::Png),
            "svg" => Some(Format::Svg),
            "rmdoc" => Some(Format::Rmdoc),
            _ => None,
        }
    }

    /// The QML string of the format.
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Pdf => "pdf",
            Format::Png => "png",
            Format::Svg => "svg",
            Format::Rmdoc => "rmdoc",
        }
    }

    /// The file extension the format writes.
    pub fn extension(self) -> &'static str {
        self.as_str()
    }
}

/// The PNG resolution when the dialog sends none (spec §4.9: 226 dpi, the tablet's own).
pub const DEFAULT_DPI: u32 = 226;
/// The highest PNG resolution: C10a refuses a raster over 36 Mi pixels (CA41), which a note page
/// passes above about 850 dpi and A4 above about 625 dpi (spec deviation OD-E15-3, CA57).
pub const MAX_DPI: u32 = 600;
/// The most documents one export takes (a bound on the selection the dialog hands over).
pub const MAX_DOCUMENTS: usize = 100_000;
/// The most selected pages one export takes.
pub const MAX_PAGES: usize = 100_000;

// `parse_request` matches resolutions with literals (its `dpi` is an `i32`).
const _: () = assert!(MAX_DPI == 600);

/// A validated export request.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The documents, in the order given.
    pub docs: Vec<DocId>,
    /// The format.
    pub format: Format,
    /// The 0-based pages to export (sorted, each once), `None` for all; only for one document.
    pub pages: Option<Vec<u32>>,
    /// The file (one document) or the folder (several); absolute.
    pub dest: PathBuf,
    /// The PNG resolution.
    pub dpi: u32,
    /// Keep the source's password protection (PDF, EXP-03).
    pub keep_password: bool,
    /// The file at `dest` the user agreed to replace in the save dialog (one document as a PDF or a
    /// `.rmdoc`); `None` when nobody was asked: then no file is replaced.
    pub replace: Option<FileIdentity>,
}

/// Why a request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestError {
    /// No document was given.
    NoDocuments,
    /// A document id is not a UUID, a page number is not one, or the selection is over
    /// [`MAX_DOCUMENTS`] or [`MAX_PAGES`].
    BadDocument,
    /// The format is not one of `pdf|png|svg|rmdoc`.
    BadFormat,
    /// Selected pages were given for more than one document.
    PagesNeedOneDocument,
    /// The destination is not an absolute path.
    RelativeDestination,
    /// A PNG resolution of 1 to 71 dpi.
    BadDpi,
    /// A PNG resolution over [`MAX_DPI`].
    DpiTooLarge,
}

impl RequestError {
    /// The message id `ExportController.start` finishes with (CA57): a resolution over `MAX_DPI`
    /// has its own text.
    pub fn message_id(self) -> &'static str {
        match self {
            RequestError::DpiTooLarge => "dpiTooLarge",
            _ => "failed",
        }
    }
}

/// Checks what the dialog sent (`ExportController.start`): document ids, format, page numbers
/// (0-based; empty for all), destination, resolution (0 for the default) and the password choice.
/// The selection is measured before anything is copied. The request replaces no file: the caller adds
/// the save dialog's yes, if there was one ([`Request::replace`]).
///
/// # Errors
///
/// The first [`RequestError`] that applies.
pub fn parse_request(
    doc_ids: &[String],
    format: &str,
    pages: &[i64],
    dest: &str,
    dpi: i32,
    keep_password: bool,
) -> Result<Request, RequestError> {
    if doc_ids.is_empty() {
        return Err(RequestError::NoDocuments);
    }
    if doc_ids.len() > MAX_DOCUMENTS || pages.len() > MAX_PAGES {
        return Err(RequestError::BadDocument);
    }
    let docs = doc_ids
        .iter()
        .map(|s| {
            uuid::Uuid::parse_str(s)
                .map(DocId)
                .map_err(|_| RequestError::BadDocument)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let format = Format::parse(format).ok_or(RequestError::BadFormat)?;
    let pages = if pages.is_empty() {
        None
    } else {
        if docs.len() != 1 {
            return Err(RequestError::PagesNeedOneDocument);
        }
        let mut list = pages
            .iter()
            .map(|p| u32::try_from(*p).map_err(|_| RequestError::BadDocument))
            .collect::<Result<Vec<_>, _>>()?;
        list.sort_unstable();
        list.dedup();
        Some(list)
    };
    let dest = PathBuf::from(dest);
    if !dest.is_absolute() {
        return Err(RequestError::RelativeDestination);
    }
    let dpi = match dpi {
        ..=0 => DEFAULT_DPI,
        72..=600 => dpi.unsigned_abs(), // MAX_DPI (OD-E15-3, CA57)
        601.. => return Err(RequestError::DpiTooLarge),
        _ => return Err(RequestError::BadDpi),
    };
    Ok(Request {
        docs,
        format,
        pages,
        dest,
        dpi,
        keep_password,
        replace: None,
    })
}

/// The longest file name stem `sanitize_file_name` returns, in bytes.
const MAX_NAME_BYTES: usize = 200;

/// `name` as a file name: separators and control characters become `_`, leading and trailing
/// white space goes, a leading dot becomes `_` (no hidden files), at most 200 bytes (on a character
/// boundary), and `Untitled` for a name with nothing else left.
pub fn sanitize_file_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .to_owned();
    if out.trim_matches(|c| c == '_' || c == '.').is_empty() {
        return "Untitled".to_owned();
    }
    if out.starts_with('.') {
        out.replace_range(0..1, "_");
    }
    let mut end = out.len().min(MAX_NAME_BYTES);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}

/// Where each document of `req` is written: a single document to `req.dest` itself, several into
/// the folder `req.dest` as `<name>.<extension>`, a repeated name numbered `<name> (2)`, `(3)`, …
/// (`names` gives the documents' names; a document without one is `Untitled`). These are the names
/// to try: pl-render numbers on past the files that exist when it writes ([`ExportJob::replace`]).
/// O(documents × log documents), with ordered maps so the work is the same on every run.
pub fn target_paths(req: &Request, names: &[(DocId, String)]) -> Vec<(DocId, PathBuf)> {
    if let [only] = req.docs.as_slice() {
        return vec![(*only, req.dest.clone())];
    }
    let by_doc: BTreeMap<&DocId, &str> = names.iter().map(|(d, n)| (d, n.as_str())).collect();
    let extension = req.format.extension();
    let mut used = BTreeSet::new();
    // The next number to try for each name, so a name repeated n times costs O(n), not O(n²).
    let mut next: BTreeMap<String, u32> = BTreeMap::new();
    req.docs
        .iter()
        .map(|doc| {
            let stem = sanitize_file_name(by_doc.get(doc).copied().unwrap_or(""));
            let mut n = next.get(&stem).copied().unwrap_or(1);
            let path = loop {
                let file = if n == 1 {
                    format!("{stem}.{extension}")
                } else {
                    format!("{stem} ({n}).{extension}")
                };
                let path = req.dest.join(file);
                if used.insert(path.clone()) {
                    break path;
                }
                n = n.saturating_add(1);
            };
            next.insert(stem, n.saturating_add(1));
            (*doc, path)
        })
        .collect()
}

/// The English text of an export message id (plan wording; the dialog's `finishText` holds the
/// translatable copies); `""` for an unknown id.
pub fn message_text(id: &str) -> &'static str {
    match id {
        "exported" => "Exported",
        "exportedTo" => "Exported to %1",
        "cancelled" => "Export cancelled",
        "failed" => "Export failed",
        "passwordNeeded" => "The protected document was left out: no password was given.",
        "wrongPassword" => "That password did not open the document.",
        "notCached" => "Some files could not be downloaded, so the export stopped.",
        "textSkipped" => {
            "Some typed text is missing: it could not be laid out in time. Export again to include it."
        }
        "incomplete" => "Some pages are missing an image or part of their text.",
        "templateLeftOut" => {
            "The page template could not be drawn completely. Your own writing is all there."
        }
        "pageOutOfRange" => "A selected page no longer exists.",
        "approximated" => "Exported. Some erasing was approximated or a page was drawn in part.",
        "passwordNotKept" => {
            "This password cannot be kept on export: use a shorter one or export without protection."
        }
        "storeGone" => "Export stopped: this library was unpaired.",
        "dpiTooLarge" => "That resolution is too large to export; choose 600 dpi or less.",
        "pageTooLarge" => {
            "This page is too large to export at this resolution; choose a lower resolution."
        }
        "resourcesTooLarge" => "This document's PDF resources are too large to export.",
        "tooLarge" => "This document is too large to export at once. Export fewer pages.",
        // %1: the folder.
        "cannotWrite" => "Paperline could not write to %1. Choose another folder.",
        "diskFull" => "There is not enough space in %1.",
        "keyringLocked" => {
            "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now."
        }
        _ => "",
    }
}

/// What the files of an export lack, the weakest first (E15 re-review R3). An export with several
/// shortfalls is named after the strongest: the order of the variants is the order of the messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shortfall {
    /// Nothing: the files show what the pages show.
    #[default]
    Nothing,
    /// Only the background of a page: its template is not downloaded, unknown to Paperline, not
    /// readable, or holds text, which Paperline does not draw. Everything the user wrote is there.
    TemplateLeftOut,
    /// Ink is there, but not exactly: merged erasers, or a page over its ink budget
    /// ([`ExportedFile::approximated`]).
    Approximated,
    /// An image is missing (no file, or it does not decode), or text was cut at a limit.
    Incomplete,
    /// Typed text is missing: its layout did not arrive in time.
    TextSkipped,
}

impl From<&ExportedFile> for Shortfall {
    /// What pl-render says of a file it drew.
    fn from(file: &ExportedFile) -> Shortfall {
        if file.incomplete {
            Shortfall::Incomplete
        } else if file.approximated {
            Shortfall::Approximated
        } else {
            Shortfall::Nothing
        }
    }
}

/// A typed-text block laid out by Qt. Not `Debug`: it holds what the user typed.
#[derive(Clone, Default, PartialEq)]
pub struct Layout {
    /// The positioned lines.
    pub lines: Vec<TextLine>,
    /// The anchor positions.
    pub anchors: Vec<AnchorOffset>,
    /// The layout left text out (a limit of the C++ engine, as on screen): the page is incomplete.
    pub truncated: bool,
}

/// The most blocks waiting to be taken: an export waits for one block at a time, so only blocks
/// whose export stopped waiting pile up; past this the oldest is dropped (its requester gets no
/// answer).
const MAX_PENDING: usize = 16;
/// The most requests remembered for an answer (waiting or taken and not yet answered).
const MAX_WAITING: usize = 2 * MAX_PENDING;

/// The queue's state under its one lock.
#[derive(Default)]
struct QueueState {
    /// The last request id given (ids start at 1; 0 means "none" to C++).
    last: u64,
    /// Blocks not yet taken, oldest first.
    blocks: VecDeque<(u64, Block)>,
    /// The reply channel of every request not yet answered, by id.
    waiting: BTreeMap<u64, crossbeam_channel::Sender<Layout>>,
}

/// The typed-text blocks an export waits to have laid out by Qt on the GUI thread (index deviation
/// "Qt lays out lines"): the export worker `request`s a block and waits on the returned channel;
/// the C++ `ExportLayoutPump` `take`s each block once, lays it out and `submit`s the lines.
/// Bounded: at most 16 blocks wait (the oldest goes first).
#[derive(Default)]
pub struct LayoutQueue {
    state: Mutex<QueueState>,
}

impl LayoutQueue {
    /// An empty queue.
    pub fn new() -> LayoutQueue {
        LayoutQueue::default()
    }

    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `block`; its layout arrives on the returned channel (once).
    pub fn request(&self, block: Block) -> crossbeam_channel::Receiver<Layout> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut state = self.lock();
        state.last += 1;
        let id = state.last;
        while state.blocks.len() >= MAX_PENDING {
            if let Some((old, _)) = state.blocks.pop_front() {
                state.waiting.remove(&old);
            }
        }
        while state.waiting.len() >= MAX_WAITING {
            state.waiting.pop_first();
        }
        state.blocks.push_back((id, block));
        state.waiting.insert(id, tx);
        rx
    }

    /// The oldest block waiting, with its request id; each block is taken once.
    pub fn take(&self) -> Option<(u64, Block)> {
        self.lock().blocks.pop_front()
    }

    /// Hands the layout of `request` to its requester (`truncated`: the layout left text out);
    /// `false` when it was answered before, is unknown, or its requester stopped waiting.
    pub fn submit(
        &self,
        request: u64,
        lines: Vec<TextLine>,
        anchors: Vec<AnchorOffset>,
        truncated: bool,
    ) -> bool {
        let reply = self.lock().waiting.remove(&request);
        let layout = Layout {
            lines,
            anchors,
            truncated,
        };
        reply.is_some_and(|tx| tx.try_send(layout).is_ok())
    }

    /// How many blocks wait to be taken.
    pub fn pending(&self) -> usize {
        self.lock().blocks.len()
    }
}

/// The process's layout queue (the export worker and `ExportLayoutPump` share it).
pub fn layout_queue() -> &'static LayoutQueue {
    static QUEUE: OnceLock<LayoutQueue> = OnceLock::new();
    QUEUE.get_or_init(LayoutQueue::new)
}

/// Why a document cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The catalogue has no such document (or it has no files).
    NotFound,
    /// These files the export needs are not downloaded.
    NotCached(Vec<String>),
    /// The catalogue or a cached file could not be read, or the document's `.content` is missing
    /// or does not parse.
    Unreadable,
    /// A selected page (0-based) is not in the document.
    PageOutOfRange(u32),
    /// The selected pages need more memory than one export may hold ([`JOB_BUDGET`]).
    TooLarge,
    /// The export was cancelled while it was planned.
    Cancelled,
}

/// The most memory the planned pages of one document may hold (E15 review I8): their `.rm` files,
/// images and template primitives, each counted once however many pages share it, and every page's
/// own typed-text lines. 1 GiB: far over any real notebook, far under what a hostile one can ask
/// for (a small `.content` with thousands of pages that name a template of 100,000 primitives).
pub const JOB_BUDGET: u64 = 1 << 30;

/// Memory still allowed for one job.
struct Budget(u64);

impl Budget {
    /// Takes `bytes`; `TooLarge` when they are not left.
    fn charge(&mut self, bytes: usize) -> Result<(), PlanError> {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.0 = self.0.checked_sub(bytes).ok_or(PlanError::TooLarge)?;
        Ok(())
    }

    /// Takes what `prims` hold.
    fn charge_prims(&mut self, prims: &[TemplatePrim]) -> Result<(), PlanError> {
        let text: usize = prims
            .iter()
            .map(|p| match p {
                TemplatePrim::Text { text, .. } => text.len(),
                _ => 0,
            })
            .sum();
        self.charge(size_of_val(prims).saturating_add(text))
    }

    /// Takes what `page` holds for itself: its lines, its anchors, and its place and image list (the
    /// images, the `.rm` file and the template are shared, and charged where they are read).
    fn charge_page(&mut self, page: &ExportPage) -> Result<(), PlanError> {
        let text: usize = page.text.iter().map(|l| l.text.len()).sum();
        self.charge(
            size_of::<ExportPage>()
                .saturating_add(size_of_val(&page.text[..]))
                .saturating_add(size_of_val(&page.anchors[..]))
                .saturating_add(size_of_val(&page.images[..]))
                .saturating_add(text),
        )
    }
}

/// A file of the document itself (`<doc>.<ext>`), not of one of its pages.
fn is_top_level(name: &str, ext: &str) -> bool {
    !name.contains('/') && name.ends_with(ext)
}

/// The directory of a document's page previews, `<doc>.thumbnails/`. The tablet and the apps draw
/// them from the pages; the mirror never downloads them, so a `.rmdoc` goes without them (controller
/// ruling, E15 review I6).
const PREVIEWS: &str = ".thumbnails/";

/// Whether `name` is one of `doc`'s page previews ([`PREVIEWS`]).
fn is_preview(doc: &DocId, name: &str) -> bool {
    let mut buf = [0_u8; uuid::fmt::Hyphenated::LENGTH];
    let id: &str = doc.0.hyphenated().encode_lower(&mut buf);
    name.strip_prefix(id)
        .is_some_and(|rest| rest.starts_with(PREVIEWS))
}

/// Whether exporting `doc` reads its file `name`: the `.content`, `.metadata` and `.pdf`, every
/// page's `.rm` and the image assets (`<doc>/…/<asset uuid>.png|jpg`, CA25).
fn needed(doc: &DocId, name: &str) -> bool {
    is_top_level(name, ".content")
        || is_top_level(name, ".metadata")
        || is_top_level(name, ".pdf")
        || name.ends_with(".rm")
        || image_asset_id(doc, name).is_some()
}

/// The needed files of `files` that are not downloaded.
fn missing_in(doc: &DocId, files: &[FileRow]) -> Vec<String> {
    files
        .iter()
        .filter(|f| !f.cached && needed(doc, &f.name))
        .map(|f| f.name.clone())
        .collect()
}

/// What a page's `.rm` adds to its export: its typed text (if any) and the anchored groups and
/// image assets of its visible layers.
struct PageExtras {
    text: Option<Block>,
    assets: Vec<[u8; 16]>,
    /// The scene shows its template layer.
    template_shown: bool,
}

/// What a page's `.rm` gave the first page that has it: later pages with the same file (a hostile
/// document can name one file on every page) take it from there instead of reading, parsing and
/// laying it out again.
struct SeenRm {
    bytes: Arc<[u8]>,
    /// The place of that page in the job.
    page: usize,
    template_shown: bool,
}

/// A template as pages draw it: its primitives, shared by every page of one size.
#[derive(Clone)]
struct PageTemplate {
    prims: Arc<[TemplatePrim]>,
    /// The template shows more than this.
    incomplete: bool,
}

impl PageTemplate {
    /// A template that is not there: nothing is drawn.
    fn missing() -> PageTemplate {
        PageTemplate {
            prims: Arc::default(),
            incomplete: true,
        }
    }

    /// The look-alike of built-in template `name`. A name Paperline has no drawing for (or a page
    /// it does not fit on) gives none, as on screen, and the page is incomplete.
    fn builtin(name: &str, width: f32, height: f32) -> PageTemplate {
        let prims = builtin_template(name, width, height);
        PageTemplate {
            incomplete: prims.is_empty() && name != "Blank",
            prims: prims.into(),
        }
    }

    /// Methods template `template` evaluated for a page: incomplete when it fails to evaluate or
    /// holds text, which Paperline does not draw.
    fn methods(template: &Template, width: f32, height: f32) -> PageTemplate {
        let prims = methods_prims(template, width, height);
        // `methods_prims` draws nothing for a template that fails to evaluate; an empty template
        // is told from a failed one by evaluating it here.
        let failed = prims.is_empty()
            && template
                .evaluate(&TemplateEnv {
                    template_width: f64::from(width),
                    template_height: f64::from(height),
                    parent_width: f64::from(width),
                })
                .is_err();
        let text = prims.iter().any(|p| matches!(p, TemplatePrim::Text { .. }));
        PageTemplate {
            incomplete: failed || text,
            prims: prims.into(),
        }
    }
}

/// The template document a page names (`<uuid>:p`, CA24), whether or not the library has it.
fn methods_doc(desc: &PageDescriptor) -> Option<DocId> {
    let found = Cell::new(None);
    resolve_methods(desc, |id| {
        found.set(uuid::Uuid::try_parse(id).ok().map(DocId));
        None
    });
    found.get()
}

/// The anchored groups (one per anchor character and x origin, in first-seen order, at most
/// `MAX_ANCHOR_REQUESTS`) and the image assets (each once) of `scene`'s visible layers, read without
/// tessellating: the export needs only where the groups hang, the vector page draws them.
fn walk(scene: &SceneView<'_>) -> (Vec<AnchoredGroup>, Vec<[u8; 16]>) {
    let mut groups = Vec::new();
    let mut seen_groups: HashSet<(CrdtId, u32)> = HashSet::new();
    let mut assets = Vec::new();
    let mut seen_assets = HashSet::new();
    for layer in scene.layers().iter().filter(|l| l.visible) {
        let mut stack = vec![layer.items.iter()];
        while let Some(top) = stack.last_mut() {
            match top.next() {
                None => {
                    stack.pop();
                }
                Some(ItemView::Group(group)) => stack.push(group.items.iter()),
                Some(ItemView::Line(line)) => {
                    if let Some(anchor) = line.anchor
                        && groups.len() < MAX_ANCHOR_REQUESTS
                        && seen_groups.insert((anchor.char_id, anchor.origin_x.to_bits()))
                    {
                        groups.push(AnchoredGroup {
                            anchor_char: anchor.char_id,
                            origin_x: anchor.origin_x,
                            mesh_range: 0..0,
                        });
                    }
                }
                Some(ItemView::Image(item)) => {
                    if let Some(image) = &item.image
                        && seen_assets.insert(image.asset)
                    {
                        assets.push(image.asset);
                    }
                }
                Some(ItemView::Glyph(_)) => {}
            }
        }
    }
    (groups, assets)
}

/// The typed-text block and the image assets of a page's `.rm`; nothing for one that does not
/// parse (pl-render reports that when it draws the page).
fn page_extras(rm: &[u8]) -> PageExtras {
    let none = || PageExtras {
        text: None,
        assets: Vec::new(),
        template_shown: true,
    };
    let Ok(file) = RmFile::parse(rm) else {
        return none();
    };
    let Ok(scene) = file.scene() else {
        return none();
    };
    let (groups, assets) = walk(&scene);
    let text = scene
        .text()
        .map(|t| block_of(t, &groups))
        // A page without paragraphs has nothing to lay out: its groups sit at (origin_x, 0),
        // where pl-render puts a character without a position anyway.
        .filter(|b| !b.paragraphs.is_empty());
    PageExtras {
        text,
        assets,
        template_shown: scene.background_visible(),
    }
}

/// Turns a cached document into pl-render's `ExportJob` (or the file list of a `.rmdoc`). One per
/// export run; it records what the pages it planned lack ([`ExportPlanner::take_shortfall`]).
pub struct ExportPlanner {
    store: StoreHandle,
    blobs: Arc<BlobCache>,
    fonts: FontSet,
    cancel: Arc<AtomicBool>,
    budget: u64,
    shortfall: Cell<Shortfall>,
}

impl ExportPlanner {
    /// A planner reading `store` and `blobs`, drawing typed text with `fonts`.
    pub fn new(store: StoreHandle, blobs: Arc<BlobCache>, fonts: FontSet) -> ExportPlanner {
        ExportPlanner {
            store,
            blobs,
            fonts,
            cancel: Arc::default(),
            budget: JOB_BUDGET,
            shortfall: Cell::new(Shortfall::Nothing),
        }
    }

    /// The planner with limits of its own: [`ExportPlanner::job`] stops at the next page once
    /// `cancel` is set (`Cancelled`), and refuses a document whose pages need more than `budget`
    /// bytes (`TooLarge`; [`JOB_BUDGET`] without this call).
    pub fn limited(mut self, cancel: Arc<AtomicBool>, budget: u64) -> ExportPlanner {
        self.cancel = cancel;
        self.budget = budget;
        self
    }

    /// The document's files; `NotFound` for none, `Unreadable` when the catalogue cannot be read.
    fn files(&self, doc: DocId) -> Result<Vec<FileRow>, PlanError> {
        let files = self
            .store
            .files_of(doc)
            .map_err(|_| PlanError::Unreadable)?;
        if files.is_empty() {
            return Err(PlanError::NotFound);
        }
        Ok(files)
    }

    /// A cached blob's bytes, copied once into an `Arc` (an export page holds them).
    fn blob(&self, hash: &Hash) -> Result<Arc<[u8]>, PlanError> {
        match self.blobs.get(hash) {
            Ok(Some(bytes)) => Ok(Arc::from(&bytes[..])),
            // Listed as cached a moment ago, gone now (evicted), or unreadable.
            Ok(None) | Err(_) => Err(PlanError::Unreadable),
        }
    }

    /// The document's `.content`, parsed (pl-format bounds its size).
    fn content(&self, files: &[FileRow]) -> Result<Content, PlanError> {
        let file = files
            .iter()
            .find(|f| is_top_level(&f.name, ".content"))
            .ok_or(PlanError::Unreadable)?;
        if !file.cached {
            return Err(PlanError::NotCached(vec![file.name.clone()]));
        }
        let bytes = self.blob(&file.hash)?;
        Content::parse(&bytes).map_err(|_| PlanError::Unreadable)
    }

    /// The document's pages, described (O(pages + files)).
    fn describe(
        files: &[FileRow],
        content: &Content,
        pdf: Option<&PdfInfo>,
    ) -> Vec<PageDescriptor> {
        let refs: Vec<FileRef<'_>> = files
            .iter()
            .map(|f| FileRef {
                name: &f.name,
                hash: f.hash,
            })
            .collect();
        describe_pages(DocKey(0), content, &refs, pdf)
    }

    /// The names of the files exporting `doc` needs that are not downloaded: its `.content`,
    /// `.metadata` and `.pdf`, every page's `.rm` and every image asset (CA25).
    ///
    /// # Errors
    ///
    /// `NotFound` for a document without files; `Unreadable` when the catalogue cannot be read.
    pub fn missing_files(&self, doc: DocId) -> Result<Vec<String>, PlanError> {
        Ok(missing_in(&doc, &self.files(doc)?))
    }

    /// Every file of `doc` in the catalogue's order, as `(name, cached blob path)` (EXP-05), but
    /// its page previews (`<doc>.thumbnails/…`): they are drawn from the pages and never downloaded.
    ///
    /// # Errors
    ///
    /// `NotCached` with the names of the files that are not downloaded (any of them: more than the
    /// ones a drawing needs, [`ExportPlanner::missing_files`]); `NotFound`, `Unreadable` as there.
    pub fn rmdoc_files(&self, doc: DocId) -> Result<Vec<(String, PathBuf)>, PlanError> {
        let mut files = self.files(doc)?;
        files.retain(|f| !is_preview(&doc, &f.name));
        let missing: Vec<String> = files
            .iter()
            .filter(|f| !f.cached)
            .map(|f| f.name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(PlanError::NotCached(missing));
        }
        Ok(files
            .into_iter()
            .map(|f| {
                let path = self.blobs.path_of(&f.hash);
                (f.name, path)
            })
            .collect())
    }

    /// How many pages `doc` has (`pdf`: its PDF's Info, when known). O(pages); never on the GUI
    /// thread.
    ///
    /// # Errors
    ///
    /// As [`ExportPlanner::job`] for the `.content`.
    pub fn page_count(&self, doc: DocId, pdf: Option<&PdfInfo>) -> Result<u32, PlanError> {
        let files = self.files(doc)?;
        let content = self.content(&files)?;
        let pages = Self::describe(&files, &content, pdf).len();
        Ok(u32::try_from(pages).unwrap_or(u32::MAX))
    }

    /// The template documents the pages of `doc` (`pages`: these, else all) name whose `.template`
    /// is not downloaded: the export asks for them too (E15 review I9). A template document the
    /// library does not have is not listed, there is nothing to ask for.
    ///
    /// # Errors
    ///
    /// As [`ExportPlanner::page_count`].
    pub fn missing_templates(
        &self,
        doc: DocId,
        pages: Option<&[u32]>,
    ) -> Result<Vec<DocId>, PlanError> {
        let files = self.files(doc)?;
        let described = Self::describe(&files, &self.content(&files)?, None);
        let named: BTreeSet<DocId> = match pages {
            Some(list) => list
                .iter()
                .filter_map(|&p| described.get(usize::try_from(p).ok()?))
                .filter_map(methods_doc)
                .collect(),
            None => described.iter().filter_map(methods_doc).collect(),
        };
        Ok(named
            .into_iter()
            .filter(|id| matches!(self.template_file(*id), Some(file) if !file.cached))
            .collect())
    }

    /// The job exporting `req`'s pages of `doc` to `dest`: each page with its `.rm`, its template
    /// (built in, or Methods through its template document), its image assets and its typed text
    /// laid out by `layouts` (`None`: the page goes without its typed text). `pdf` is the document's
    /// PDF Info (PDF and EPUB documents); `password` its session password. The template follows the
    /// file (M1-OPEN-DECISIONS #28: `hide_template` is never set). A page that lacks something it
    /// shows (its template, an image, typed text) is planned all the same and recorded
    /// ([`ExportPlanner::take_shortfall`]).
    /// O(selected pages); pages that share a `.rm` file, an image or a template share its bytes.
    ///
    /// # Errors
    ///
    /// `NotCached` when a needed file is not downloaded; `PageOutOfRange` for the first selected
    /// page past the document's end; `TooLarge` and `Cancelled` as [`ExportPlanner::limited`];
    /// `Unreadable` for an unreadable `.content`, catalogue or blob, and for the `.rmdoc` format
    /// (which [`ExportPlanner::rmdoc_files`] serves); `NotFound` as
    /// [`ExportPlanner::missing_files`].
    pub fn job(
        &self,
        doc: DocId,
        req: &Request,
        dest: PathBuf,
        pdf: Option<&PdfInfo>,
        password: Option<Zeroizing<String>>,
        layouts: &dyn Fn(Block) -> Option<Layout>,
    ) -> Result<ExportJob, PlanError> {
        let format = match req.format {
            Format::Pdf => ExportFormat::Pdf,
            Format::Png => ExportFormat::Png { dpi: req.dpi },
            Format::Svg => ExportFormat::Svg,
            Format::Rmdoc => return Err(PlanError::Unreadable),
        };
        let files = self.files(doc)?;
        let missing = missing_in(&doc, &files);
        if !missing.is_empty() {
            return Err(PlanError::NotCached(missing));
        }
        let mut described = Self::describe(&files, &self.content(&files)?, pdf);
        let selected: Vec<usize> = match &req.pages {
            Some(list) => {
                if let Some(&out) = list
                    .iter()
                    .find(|&&p| usize::try_from(p).unwrap_or(usize::MAX) >= described.len())
                {
                    return Err(PlanError::PageOutOfRange(out));
                }
                list.iter()
                    .filter_map(|&p| usize::try_from(p).ok())
                    .collect()
            }
            None => (0..described.len()).collect(),
        };
        let mut budget = Budget(self.budget);
        let mut templates = Templates::default();
        let mut images: HashMap<[u8; 16], Option<Arc<[u8]>>> = HashMap::new();
        let mut seen: HashMap<Hash, SeenRm> = HashMap::new();
        let mut pages: Vec<ExportPage> = Vec::new();
        for i in selected {
            if self.cancel.load(Ordering::Acquire) {
                return Err(PlanError::Cancelled);
            }
            let Some(slot) = described.get_mut(i) else {
                return Err(PlanError::PageOutOfRange(
                    u32::try_from(i).unwrap_or(u32::MAX),
                ));
            };
            let template = self.page_template(slot, &mut templates, &mut budget)?;
            let mut page = ExportPage {
                desc: slot.clone(),
                rm_bytes: None,
                template: template
                    .as_ref()
                    .filter(|t| !t.prims.is_empty())
                    .map(|t| Arc::clone(&t.prims)),
                text: Vec::new(),
                hide_template: false,
                anchors: Vec::new(),
                images: Vec::new(),
            };
            let mut template_shown = true;
            if let Some(hash) = page.desc.rm {
                if let Some(first) = seen.get(&hash) {
                    page.rm_bytes = Some(Arc::clone(&first.bytes));
                    template_shown = first.template_shown;
                    if let Some(of) = pages.get(first.page) {
                        // Before the copy: this page holds as much as that one.
                        budget.charge_page(of)?;
                        page.text.clone_from(&of.text);
                        page.anchors.clone_from(&of.anchors);
                        page.images.clone_from(&of.images);
                    }
                } else {
                    let bytes = self.charged_blob(&hash, &mut budget)?;
                    let extras = page_extras(&bytes);
                    page.rm_bytes = Some(Arc::clone(&bytes));
                    template_shown = extras.template_shown;
                    for asset in extras.assets {
                        if let Some(bytes) = self.image(asset, &files, &mut images, &mut budget)? {
                            page.images.push((asset, bytes));
                        }
                    }
                    if let Some(block) = extras.text {
                        self.lay_out(block, &mut page, layouts)?;
                    }
                    budget.charge_page(&page)?;
                    seen.insert(
                        hash,
                        SeenRm {
                            bytes,
                            page: pages.len(),
                            template_shown,
                        },
                    );
                }
            } else {
                budget.charge_page(&page)?;
            }
            // A page whose own scene hides the template misses nothing.
            if template_shown && template.is_some_and(|t| t.incomplete) {
                self.lacks(Shortfall::TemplateLeftOut);
            }
            pages.push(page);
        }
        let source_pdf = files
            .iter()
            .find(|f| is_top_level(&f.name, ".pdf"))
            .map(|f| self.blobs.path_of(&f.hash));
        Ok(ExportJob {
            source_pdf,
            password,
            keep_password: req.keep_password,
            pages,
            fonts: self.fonts.clone(),
            format,
            dest,
            // Only a single document's file was chosen in a save dialog; nobody is asked about the
            // files in a folder (E15 review C1).
            replace: req.replace.filter(|_| req.docs.len() == 1),
        })
    }

    /// A cached blob's bytes, taken from the budget before they are copied.
    fn charged_blob(&self, hash: &Hash, budget: &mut Budget) -> Result<Arc<[u8]>, PlanError> {
        match self.blobs.get(hash) {
            Ok(Some(bytes)) => {
                budget.charge(bytes.len())?;
                Ok(Arc::from(&bytes[..]))
            }
            Ok(None) | Err(_) => Err(PlanError::Unreadable),
        }
    }

    /// The bytes of image asset `asset`, read once per job. An image the document has no file for is
    /// left out, and the page that places it is incomplete.
    fn image(
        &self,
        asset: [u8; 16],
        files: &[FileRow],
        images: &mut HashMap<[u8; 16], Option<Arc<[u8]>>>,
        budget: &mut Budget,
    ) -> Result<Option<Arc<[u8]>>, PlanError> {
        let found = match images.get(&asset) {
            Some(found) => found.clone(),
            None => {
                let bytes = asset_file(files, &asset)
                    .map(|file| self.charged_blob(&file.hash, budget))
                    .transpose()?;
                images.insert(asset, bytes.clone());
                bytes
            }
        };
        if found.is_none() {
            self.lacks(Shortfall::Incomplete);
        }
        Ok(found)
    }

    /// Lays `block` out through `layouts` onto `page`.
    fn lay_out(
        &self,
        block: Block,
        page: &mut ExportPage,
        layouts: &dyn Fn(Block) -> Option<Layout>,
    ) -> Result<(), PlanError> {
        // Text past the limits of the block (Rust) or of the layout (C++) is cut, as on screen.
        let cut = block.truncated;
        let Some(layout) = layouts(block) else {
            // A cancelled export gets no layout; that is not a page without its text.
            if self.cancel.load(Ordering::Acquire) {
                return Err(PlanError::Cancelled);
            }
            self.lacks(Shortfall::TextSkipped);
            return Ok(());
        };
        if cut || layout.truncated {
            self.lacks(Shortfall::Incomplete);
        }
        page.text = layout.lines;
        page.anchors = layout.anchors;
        Ok(())
    }

    /// The template `desc`'s page draws, evaluated once per template and page size; `None` for a
    /// page without one. A Methods reference (CA24) is pointed at the template document's
    /// `.template`, as E10's session does; one that is not there or does not parse draws nothing and
    /// is incomplete.
    fn page_template(
        &self,
        desc: &mut PageDescriptor,
        templates: &mut Templates,
        budget: &mut Budget,
    ) -> Result<Option<PageTemplate>, PlanError> {
        let (w, h) = (desc.geometry.width, desc.geometry.height);
        let size = (w.to_bits(), h.to_bits());
        if let Some(id) = methods_doc(desc) {
            let hash = *templates
                .files
                .entry(id)
                .or_insert_with(|| self.template_file(id).filter(|f| f.cached).map(|f| f.hash));
            let Some(hash) = hash else {
                return Ok(Some(PageTemplate::missing()));
            };
            desc.background = Background::Template(TemplateRef::Methods(hash));
            if let Some(known) = templates.methods.get(&(hash, size)) {
                return Ok(Some(known.clone()));
            }
            let parsed = templates
                .parsed
                .entry(hash)
                .or_insert_with(|| self.parse_template(hash))
                .clone();
            let template = match parsed {
                Some(template) => PageTemplate::methods(&template, w, h),
                None => PageTemplate::missing(),
            };
            budget.charge_prims(&template.prims)?;
            templates.methods.insert((hash, size), template.clone());
            return Ok(Some(template));
        }
        let Background::Template(TemplateRef::Builtin(name)) = &desc.background else {
            return Ok(None);
        };
        let key = (name.clone(), size);
        if let Some(known) = templates.builtin.get(&key) {
            return Ok(Some(known.clone()));
        }
        let template = PageTemplate::builtin(name, w, h);
        budget.charge_prims(&template.prims)?;
        templates.builtin.insert(key, template.clone());
        Ok(Some(template))
    }

    /// The `.template` file of template document `doc`, downloaded or not.
    fn template_file(&self, doc: DocId) -> Option<FileRow> {
        self.store
            .files_of(doc)
            .ok()?
            .into_iter()
            .find(|f| is_top_level(&f.name, ".template"))
    }

    /// A `.template` blob parsed (pl-format bounds its size and evaluation).
    fn parse_template(&self, hash: Hash) -> Option<Arc<Template>> {
        let bytes = self.blob(&hash).ok()?;
        match Template::parse(&bytes) {
            Ok(template) => Some(Arc::new(template)),
            Err(_) => {
                tracing::warn!("a Methods template does not parse; its pages export no template");
                None
            }
        }
    }

    /// A page being planned lacks something: the strongest shortfall is kept.
    fn lacks(&self, what: Shortfall) {
        self.shortfall.set(self.shortfall.get().max(what));
    }

    /// The strongest thing a page planned since the last call lacks (its template, an image, typed
    /// text), so that the export never says plain "Exported" (E15 review I9).
    pub fn take_shortfall(&self) -> Shortfall {
        self.shortfall.take()
    }
}

/// The templates of one job, by what they are and the page size they were evaluated for.
#[derive(Default)]
struct Templates {
    /// The downloaded `.template` of each template document named.
    files: HashMap<DocId, Option<Hash>>,
    parsed: HashMap<Hash, Option<Arc<Template>>>,
    methods: HashMap<(Hash, (u32, u32)), PageTemplate>,
    builtin: HashMap<(String, (u32, u32)), PageTemplate>,
}

/// The message id of an export error (CA45, CA57): `cancelled`; C10b's unkeepable password
/// `passwordNotKept`; C10a's raster cap (both of its texts) `pageTooLarge`; C11a's resource-copy
/// budget `resourcesTooLarge`; a destination that cannot be written `cannotWrite`, or `diskFull` (fix
/// round 3, U3; a file name the disk refuses is `failed`: another folder would not help); anything
/// else `failed`. Matched on the error's fixed text, which is never shown or logged.
pub fn error_id(e: &RenderError) -> &'static str {
    match e {
        RenderError::Cancelled => "cancelled",
        RenderError::Output(e) => match e.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "diskFull",
            ErrorKind::InvalidFilename => "failed",
            _ => "cannotWrite",
        },
        RenderError::MuPdf(text) if text.starts_with("this password cannot be kept on export") => {
            "passwordNotKept"
        }
        RenderError::MuPdf(text)
            if text == "raster too large"
                || (text.starts_with("a raster of ") && text.contains("is over the limit of")) =>
        {
            "pageTooLarge"
        }
        RenderError::MuPdf(text)
            if text.starts_with("the source's page resources are too large to copy") =>
        {
            "resourcesTooLarge"
        }
        _ => "failed",
    }
}

/// The message id of a payload that could not be downloaded: `keyringLocked` while the sync
/// notice says the keyring cannot be read (B6f, CA57), else `notCached`.
pub fn fetch_failed_id(keyring_unreadable: bool) -> &'static str {
    if keyring_unreadable {
        "keyringLocked"
    } else {
        "notCached"
    }
}

/// The message id of an export whose files lack `what` (the strongest of all its documents).
pub fn finish_id(what: Shortfall) -> &'static str {
    match what {
        Shortfall::Nothing => "exported",
        Shortfall::TemplateLeftOut => "templateLeftOut",
        Shortfall::Approximated => "approximated",
        Shortfall::Incomplete => "incomplete",
        Shortfall::TextSkipped => "textSkipped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::ids::DocId;

    fn id(n: u128) -> DocId {
        DocId(uuid::Uuid::from_u128(n))
    }

    fn ids(n: &[u128]) -> Vec<String> {
        n.iter()
            .map(|n| id(*n).0.hyphenated().to_string())
            .collect()
    }

    fn block(content_hash: u64) -> Block {
        Block {
            x: 0.0,
            y: 0.0,
            width: 936.0,
            content_hash,
            paragraphs: vec![],
            anchors: vec![],
            truncated: false,
        }
    }

    #[test]
    fn requests_are_validated() {
        let ok = parse_request(&ids(&[1]), "png", &[2, 0], "/out/notes", 0, false).unwrap();
        assert_eq!(ok.format, Format::Png);
        assert_eq!(ok.pages, Some(vec![0, 2]), "sorted, deduplicated");
        assert_eq!(ok.dpi, DEFAULT_DPI, "0 means the default of spec §4.9");
        assert_eq!(
            parse_request(&[], "pdf", &[], "/out", 226, true),
            Err(RequestError::NoDocuments)
        );
        assert_eq!(
            parse_request(&["nope".into()], "pdf", &[], "/out", 226, true),
            Err(RequestError::BadDocument)
        );
        assert_eq!(
            parse_request(&ids(&[1]), "docx", &[], "/out", 226, true),
            Err(RequestError::BadFormat)
        );
        assert_eq!(
            parse_request(&ids(&[1, 2]), "pdf", &[1], "/out", 226, true),
            Err(RequestError::PagesNeedOneDocument)
        );
        assert_eq!(
            parse_request(&ids(&[1]), "pdf", &[], "out.pdf", 226, true),
            Err(RequestError::RelativeDestination)
        );
        assert_eq!(
            parse_request(&ids(&[1]), "png", &[], "/out", 9_999, false),
            Err(RequestError::DpiTooLarge)
        );
        assert_eq!(
            parse_request(&ids(&[1]), "png", &[], "/out", 601, false),
            Err(RequestError::DpiTooLarge),
            "CA41's raster cap: 600 dpi at most (OD-E15-3)"
        );
        assert_eq!(
            parse_request(&ids(&[1]), "png", &[], "/out", 600, false)
                .unwrap()
                .dpi,
            MAX_DPI
        );
        assert_eq!(
            parse_request(&ids(&[1]), "png", &[], "/out", 20, false),
            Err(RequestError::BadDpi)
        );
        assert_eq!(RequestError::DpiTooLarge.message_id(), "dpiTooLarge");
        assert_eq!(RequestError::BadDpi.message_id(), "failed");
        assert_eq!(
            parse_request(&ids(&[1]), "png", &[-1], "/out", 226, false),
            Err(RequestError::BadDocument)
        );
    }

    #[test]
    fn file_names_are_safe_and_never_empty() {
        assert_eq!(sanitize_file_name("Notes / week 1"), "Notes _ week 1");
        assert_eq!(sanitize_file_name("  \u{0}\u{7}  "), "Untitled");
        assert_eq!(sanitize_file_name(".."), "Untitled");
        assert_eq!(sanitize_file_name(".hidden"), "_hidden");
        assert!(sanitize_file_name(&"x".repeat(400)).len() <= 200);
        assert_eq!(sanitize_file_name("Ünïcode ✓"), "Ünïcode ✓");
    }

    #[test]
    fn one_document_goes_to_dest_several_go_into_the_folder() {
        let one = parse_request(&ids(&[1]), "pdf", &[], "/out/A.pdf", 226, true).unwrap();
        assert_eq!(
            target_paths(&one, &[(id(1), "Ignored".into())]),
            vec![(id(1), PathBuf::from("/out/A.pdf"))]
        );
        let many = parse_request(&ids(&[1, 2, 3]), "pdf", &[], "/out", 226, true).unwrap();
        let names = [
            (id(1), "Notes".to_owned()),
            (id(2), "Notes".to_owned()),
            (id(3), "a/b".to_owned()),
        ];
        assert_eq!(
            target_paths(&many, &names),
            vec![
                (id(1), PathBuf::from("/out/Notes.pdf")),
                (id(2), PathBuf::from("/out/Notes (2).pdf")),
                (id(3), PathBuf::from("/out/a_b.pdf"))
            ]
        );
        let rmdoc = parse_request(&ids(&[1, 2]), "rmdoc", &[], "/out", 226, false).unwrap();
        assert_eq!(
            target_paths(&rmdoc, &names[..2])[0].1,
            PathBuf::from("/out/Notes.rmdoc")
        );
    }

    #[test]
    fn the_layout_queue_hands_each_block_to_one_taker_and_its_reply_to_the_requester() {
        let q = LayoutQueue::new();
        let reply = q.request(block(7));
        assert_eq!(q.pending(), 1);
        let (request, taken) = q.take().unwrap();
        assert_eq!(taken.content_hash, 7);
        assert!(q.take().is_none(), "taken once");
        assert!(q.submit(request, vec![], vec![], true));
        let layout = reply
            .recv_timeout(std::time::Duration::from_millis(100))
            .unwrap();
        assert!(layout.truncated, "the flag reaches the requester");
        assert!(
            !q.submit(request, vec![], vec![], false),
            "a request is answered once"
        );
        drop(q.request(block(8)));
        let (late, _) = q.take().unwrap();
        assert!(
            !q.submit(late, vec![], vec![], false),
            "a requester that gave up gets nothing"
        );
    }

    #[test]
    fn every_message_id_has_text() {
        for id in [
            "exported",
            "exportedTo",
            "cancelled",
            "failed",
            "passwordNeeded",
            "notCached",
            "textSkipped",
            "pageOutOfRange",
            "approximated",
            "passwordNotKept",
            "storeGone",
            "dpiTooLarge",
            "pageTooLarge",
            "resourcesTooLarge",
            "keyringLocked",
            "wrongPassword",
            "tooLarge",
            "incomplete",
            "templateLeftOut",
            "cannotWrite",
            "diskFull",
        ] {
            assert!(!message_text(id).is_empty(), "{id}");
        }
    }

    #[test]
    fn export_errors_and_approximation_map_to_their_ids() {
        let unkeepable = RenderError::MuPdf(
            "this password cannot be kept on export: it is longer than 127 bytes".into(),
        );
        assert_eq!(error_id(&unkeepable), "passwordNotKept");
        assert_eq!(
            error_id(&RenderError::MuPdf("anything else".into())),
            "failed"
        );
        assert_eq!(error_id(&RenderError::Cancelled), "cancelled");
        // ENOSPC, EDQUOT; ENOENT, EACCES, EROFS, ENOTDIR, EIO; ENAMETOOLONG.
        for (errnos, id) in [
            (&[28, 122][..], "diskFull"),
            (&[2, 13, 30, 20, 5], "cannotWrite"),
            (&[36], "failed"),
        ] {
            for errno in errnos {
                let error = std::io::Error::from_raw_os_error(*errno);
                assert_eq!(error_id(&RenderError::Output(error)), id, "{errno}");
            }
        }
        let source = std::io::Error::from_raw_os_error(2);
        assert_eq!(
            error_id(&RenderError::Io(source)),
            "failed",
            "a document's file"
        );
        // CA57: C10a's raster cap (both of its texts) and C11a's resource-copy budget have their
        // own ids.
        let raster = RenderError::MuPdf(
            "a raster of 9000 × 12000 pixels is over the limit of 36 Mi pixels; lower the resolution"
                .into(),
        );
        assert_eq!(error_id(&raster), "pageTooLarge");
        assert_eq!(
            error_id(&RenderError::MuPdf("raster too large".into())),
            "pageTooLarge"
        );
        let resources = RenderError::MuPdf(
            "the source's page resources are too large to copy: over 6,000,000 dictionary entries in one export"
                .into(),
        );
        assert_eq!(error_id(&resources), "resourcesTooLarge");
        assert_eq!(fetch_failed_id(true), "keyringLocked");
        assert_eq!(fetch_failed_id(false), "notCached");
    }

    #[test]
    fn an_export_is_named_after_its_strongest_shortfall() {
        // E15 re-review R3: the strongest first, each with a text of its own.
        let strongest_first = [
            (Shortfall::TextSkipped, "textSkipped"),
            (Shortfall::Incomplete, "incomplete"),
            (Shortfall::Approximated, "approximated"),
            (Shortfall::TemplateLeftOut, "templateLeftOut"),
            (Shortfall::Nothing, "exported"),
        ];
        assert!(strongest_first.windows(2).all(|w| w[0].0 > w[1].0));
        let texts: HashSet<&str> = strongest_first.iter().map(|w| message_text(w.1)).collect();
        assert_eq!(texts.len(), 5);
        for (what, id) in strongest_first {
            assert_eq!(finish_id(what), id);
        }
        assert_eq!(Shortfall::default(), Shortfall::Nothing);
        let file = |approximated, incomplete| {
            Shortfall::from(&ExportedFile {
                path: PathBuf::from("out.png"),
                approximated,
                incomplete,
            })
        };
        assert_eq!(file(false, false), Shortfall::Nothing);
        assert_eq!(file(true, false), Shortfall::Approximated);
        assert_eq!(file(false, true), Shortfall::Incomplete);
        assert_eq!(file(true, true), Shortfall::Incomplete);
    }
}
