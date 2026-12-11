// SPDX-License-Identifier: AGPL-3.0-or-later
//! The behaviour behind `DocumentSession` (Task E10): the open flow (spec VIEW-02, VIEW-11-13, §8.7,
//! §13.1), the page and document info of the inspector (§4.4.5), the layer rows (VIEW-07, VIEW-08),
//! the Methods-template lookup (CA24) and [`SessionDriver`], the testable heart of the shell: it
//! reads the catalogue and the blob cache, describes the pages and runs the find, and hands the
//! work that belongs to other threads (the render pool, the sync engine) back as [`DriverCmd`]s.
//!
//! Every count and length that comes from a document is bounded before it is kept: layer rows and
//! labels, EPUB titles and authors, the find needle, and the hits kept per page.
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use pl_format::ids::{DocId, Hash, PageId};
use pl_format::json::{Content, DocKind, FileType, Parent};
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::{ItemView, TextView};
use pl_format::template::{Template, TemplatePrim};
use pl_render::error::RenderError;
use pl_render::geom::{
    Background, DocKey, FileRef, PageDescriptor, PageKind, PdfInfo, TemplateRef, describe_pages,
};
use pl_render::pool::RenderEvent;
use pl_render::template_draw::methods_prims;
use pl_render::text::Quad;
use pl_render::text::find::{TextHit, typed_text_hits};
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{CatalogueSnapshot, DocRow, DocState, FileRow, StoreHandle};
use pl_store::paths::AccountPaths;
use rayon::prelude::*;
use zeroize::Zeroizing;

use crate::logic::find::{FindCmd, FindState, MAX_IN_FLIGHT, PageSource};
use crate::logic::thumbs::thumb_url_rev;

/// `hidden` bit: the template is hidden (VIEW-08). The same values as pl_bridge's
/// `session_link::HIDE_*`, which the bridge checks at compile time.
pub const HIDE_TEMPLATE: u8 = 1;
/// `hidden` bit: typed text is hidden.
pub const HIDE_TEXT: u8 = 2;
/// `hidden` bit: highlights are hidden.
pub const HIDE_HIGHLIGHTS: u8 = 4;

/// The page thumbnails' width bucket (the filmstrip and the page overview).
const PAGE_THUMB_WIDTH: u32 = 256;
/// Find epochs start here. The render pool keeps one epoch per document, which the canvas raises
/// on every page change (`RenderPool::set_epoch`), and drops a search made under an older one; a
/// find's epochs sit far above any page count so its searches are never dropped as stale.
const FIND_EPOCH_BASE: u64 = 1 << 62;
/// The longest find needle searched (characters); a longer one is cut.
const MAX_NEEDLE_CHARS: usize = 1024;
/// Hits kept per page (pl-render's per-page search cap): more set `truncated`.
const MAX_HITS_PER_PAGE: usize = 512;
/// Layer rows listed per page; a page with more lists the first ones.
const MAX_LAYER_ROWS: usize = 256;
/// Characters kept of a layer label.
const MAX_LABEL_CHARS: usize = 256;
/// Characters kept of a name, title or author shown in the inspector.
const MAX_TEXT_CHARS: usize = 1024;
/// EPUB authors listed.
const MAX_AUTHORS: usize = 64;
/// A find's hits are published at once when they land this close to the current page.
const NEAR_PAGES: u32 = 2;
/// Payload fetches asked again when a finished download still left a needed file uncached.
const MAX_REFETCHES: u8 = 2;

/// Where opening a document stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenState {
    /// The PDF is opening (its Info has not answered).
    Loading,
    /// Files it needs are downloading.
    Downloading {
        /// Files fetched.
        done: u32,
        /// Files missing when the download started.
        total: u32,
    },
    /// The PDF is encrypted (`rejected`: the last password did not open it).
    NeedsPassword {
        /// A password was given and refused.
        rejected: bool,
    },
    /// An EPUB the tablet has not laid out yet (§8.7).
    EpubPending,
    /// Ready to show.
    Ready,
    /// Cannot be shown; the message id says why.
    Error(&'static str),
}

impl OpenState {
    /// The state as `DocumentSession.state` names it.
    pub fn as_str(&self) -> &'static str {
        match self {
            OpenState::Loading => "loading",
            OpenState::Downloading { .. } => "downloading",
            OpenState::NeedsPassword { .. } => "needsPassword",
            OpenState::EpubPending => "epubPending",
            OpenState::Ready => "ready",
            OpenState::Error(_) => "error",
        }
    }
}

/// What the open flow asks its shell to do.
#[derive(Clone, PartialEq)]
pub enum OpenCmd {
    /// Download the document's payload, these pages first.
    FetchPayload {
        /// The pages wanted first.
        pages_first: Vec<PageId>,
    },
    /// Open the PDF blob in the render pool.
    OpenPdf {
        /// The PDF blob.
        path_hash: Hash,
        /// The session password (VIEW-11).
        password: Option<Zeroizing<String>>,
    },
    /// Ask the render pool for the PDF's Info.
    RequestInfo,
    /// Describe the pages (with the PDF's Info for a PDF).
    Describe {
        /// The Info, for a PDF.
        info: Option<PdfInfo>,
    },
}

impl std::fmt::Debug for OpenCmd {
    /// The password is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenCmd::FetchPayload { pages_first } => f
                .debug_struct("FetchPayload")
                .field("pages_first", pages_first)
                .finish(),
            OpenCmd::OpenPdf {
                path_hash,
                password,
            } => f
                .debug_struct("OpenPdf")
                .field("path_hash", path_hash)
                .field("password", &password.as_ref().map(|_| "<redacted>"))
                .finish(),
            OpenCmd::RequestInfo => f.write_str("RequestInfo"),
            OpenCmd::Describe { info } => f.debug_struct("Describe").field("info", info).finish(),
        }
    }
}

/// The files opening a document needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needs {
    /// The `.content` blob.
    pub content: Option<Hash>,
    /// The `.pdf` blob (a PDF, or an EPUB's generated PDF).
    pub pdf: Option<Hash>,
    /// The first page's `.rm` blob, if that page has one.
    pub first_page_rm: Option<Hash>,
    /// The names of the needed files that are not cached.
    pub missing: Vec<String>,
}

/// A file of the document itself (`<doc>.<ext>`), not of one of its pages.
fn is_top_level(name: &str, ext: &str) -> bool {
    !name.contains('/') && name.ends_with(ext)
}

/// The files `files` (a document's rows) hold for opening it at `first_page`; `Err(message id)`
/// for a row state that cannot be opened, or a document without a `.content`.
pub fn needs(
    row_state: &DocState,
    files: &[FileRow],
    first_page: Option<PageId>,
) -> Result<Needs, &'static str> {
    match row_state {
        DocState::NewerFormat => Err("newerFormat"),
        DocState::Quarantined => Err("unreadable"),
        DocState::Incomplete => Err("incomplete"),
        DocState::Archived => Err("archived"),
        DocState::DownloadFailed => Err("downloadFailed"),
        DocState::MetadataOnly | DocState::Downloading { .. } | DocState::Ready => {
            needed_files(files, first_page)
        }
    }
}

/// [`needs`] without the row state.
fn needed_files(files: &[FileRow], first_page: Option<PageId>) -> Result<Needs, &'static str> {
    // `<doc>/<page>.rm`, the page id hyphenated and lowercase (how every index names it).
    let rm_suffix = first_page.map(|p| format!("/{}.rm", p.0.hyphenated()));
    let (mut content, mut pdf, mut rm) = (None, None, None);
    for f in files {
        if content.is_none() && is_top_level(&f.name, ".content") {
            content = Some(f);
        } else if pdf.is_none() && is_top_level(&f.name, ".pdf") {
            pdf = Some(f);
        } else if rm.is_none()
            && rm_suffix
                .as_deref()
                .is_some_and(|suffix| f.name.ends_with(suffix))
        {
            rm = Some(f);
        }
    }
    let content = content.ok_or("unreadable")?;
    let missing = [Some(content), pdf, rm]
        .into_iter()
        .flatten()
        .filter(|f| !f.cached)
        .map(|f| f.name.clone())
        .collect();
    Ok(Needs {
        content: Some(content.hash),
        pdf: pdf.map(|f| f.hash),
        first_page_rm: rm.map(|f| f.hash),
        missing,
    })
}

/// The open state machine (one per session). The password is held only here, for the session
/// (VIEW-11), and zeroised when the flow drops.
pub struct OpenFlow {
    state: OpenState,
    file_type: FileType,
    first_page: Option<PageId>,
    password: Option<Zeroizing<String>>,
    tried_password: bool,
    pdf: Option<Hash>,
    refetches: u8,
}

impl OpenFlow {
    /// Starts opening a document in row state `state`.
    pub fn start(
        state: &DocState,
        file_type: FileType,
        files: &[FileRow],
        first_page: Option<PageId>,
    ) -> (OpenFlow, Vec<OpenCmd>) {
        let mut flow = OpenFlow {
            state: OpenState::Loading,
            file_type,
            first_page,
            password: None,
            tried_password: false,
            pdf: None,
            refetches: 0,
        };
        let cmds = match needs(state, files, first_page) {
            Err(id) => {
                flow.state = OpenState::Error(id);
                Vec::new()
            }
            Ok(_) => flow.proceed(files),
        };
        (flow, cmds)
    }

    /// The "start" rows of the open table for a document whose row state can be opened.
    fn proceed(&mut self, files: &[FileRow]) -> Vec<OpenCmd> {
        let needs = match needed_files(files, self.first_page) {
            Ok(needs) => needs,
            Err(id) => {
                self.state = OpenState::Error(id);
                return Vec::new();
            }
        };
        if self.file_type == FileType::Epub && needs.pdf.is_none() {
            self.state = OpenState::EpubPending;
            return Vec::new();
        }
        if self.file_type == FileType::Pdf && needs.pdf.is_none() {
            // A PDF document without its PDF cannot be shown.
            self.state = OpenState::Error("unreadable");
            return Vec::new();
        }
        if !needs.missing.is_empty() {
            let total = u32::try_from(needs.missing.len()).unwrap_or(u32::MAX);
            self.state = OpenState::Downloading { done: 0, total };
            return vec![OpenCmd::FetchPayload {
                pages_first: self.first_page.into_iter().collect(),
            }];
        }
        match needs
            .pdf
            .filter(|_| matches!(self.file_type, FileType::Pdf | FileType::Epub))
        {
            Some(pdf) => {
                self.pdf = Some(pdf);
                self.state = OpenState::Loading;
                vec![
                    OpenCmd::OpenPdf {
                        path_hash: pdf,
                        password: self.password.clone(),
                    },
                    OpenCmd::RequestInfo,
                ]
            }
            None => {
                self.state = OpenState::Ready;
                vec![OpenCmd::Describe { info: None }]
            }
        }
    }

    /// The payload download finished. A needed file still missing is asked for again, at most
    /// twice, then the download counts as failed.
    pub fn on_payload_ready(&mut self, files: &[FileRow]) -> Vec<OpenCmd> {
        let OpenState::Downloading { total: before, .. } = self.state else {
            return Vec::new();
        };
        let cmds = self.proceed(files);
        if let OpenState::Downloading { total: left, .. } = self.state {
            if self.refetches >= MAX_REFETCHES {
                self.state = OpenState::Error("downloadFailed");
                return Vec::new();
            }
            self.refetches += 1;
            let total = before.max(left);
            self.state = OpenState::Downloading {
                done: total - left,
                total,
            };
        }
        cmds
    }

    /// The payload download failed (`keyring_unreadable`: the sync notice was `KeyringUnreadable`).
    pub fn on_payload_failed(&mut self, keyring_unreadable: bool) -> Vec<OpenCmd> {
        if matches!(self.state, OpenState::Downloading { .. }) {
            self.state = OpenState::Error(if keyring_unreadable {
                "keyringLocked"
            } else {
                "downloadFailed"
            });
        }
        Vec::new()
    }

    /// The PDF's Info answered. A late success after a refusal still opens the document: an
    /// answer of an earlier attempt can arrive after the next password was sent.
    pub fn on_info(&mut self, info: Result<PdfInfo, RenderError>) -> Vec<OpenCmd> {
        match (&self.state, info) {
            (OpenState::Loading | OpenState::NeedsPassword { .. }, Ok(info)) => {
                self.state = OpenState::Ready;
                vec![OpenCmd::Describe { info: Some(info) }]
            }
            (OpenState::Loading, Err(RenderError::Password)) => {
                self.state = OpenState::NeedsPassword {
                    rejected: self.tried_password,
                };
                Vec::new()
            }
            (OpenState::Loading, Err(_)) => {
                self.state = OpenState::Error("unreadable");
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The render pool reported that the PDF needs a password.
    pub fn on_needs_password(&mut self) -> Vec<OpenCmd> {
        if self.state == OpenState::Loading {
            self.state = OpenState::NeedsPassword {
                rejected: self.tried_password,
            };
        }
        Vec::new()
    }

    /// The user gave a password: the PDF opens again with it.
    pub fn submit_password(&mut self, password: Zeroizing<String>) -> Vec<OpenCmd> {
        let (OpenState::NeedsPassword { .. }, Some(pdf)) = (&self.state, self.pdf) else {
            return Vec::new();
        };
        self.tried_password = true;
        self.password = Some(password);
        self.state = OpenState::Loading;
        vec![
            OpenCmd::OpenPdf {
                path_hash: pdf,
                password: self.password.clone(),
            },
            OpenCmd::RequestInfo,
        ]
    }

    /// Retries a failed download (`downloadFailed`, `keyringLocked`): the start rows again; any
    /// other state is left as it is.
    pub fn retry(&mut self, files: &[FileRow]) -> Vec<OpenCmd> {
        if !matches!(
            self.state,
            OpenState::Error("downloadFailed" | "keyringLocked")
        ) {
            return Vec::new();
        }
        self.refetches = 0;
        self.proceed(files)
    }

    /// Where it stands.
    pub fn state(&self) -> &OpenState {
        &self.state
    }
}

/// The text a keyring that cannot be read shows everywhere (CA57: E4's notice, E2's
/// `Gates.session("keyringLocked")`).
const KEYRING_LOCKED: &str = "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.";

/// The English text of a session message id (`""` for an unknown id). QML shows its own
/// translated texts for the ids (`Gates.session`).
pub fn message_text(id: &str) -> &'static str {
    match id {
        "newerFormat" => "Update Paperline to view",
        "unreadable" => "Unable to view: this document could not be read",
        "incomplete" => "Incomplete on server",
        "archived" => "Content not available: this document is archived in the cloud",
        "downloadFailed" => "Download failed",
        "epubPending" => "Open this book on your tablet once so it can lay out the pages",
        "passwordRejected" => "That password did not open the document.",
        "keyringLocked" => KEYRING_LOCKED,
        "searching" => "Searching page %1 of %2",
        "findCount" => "%1 of %2",
        _ => "",
    }
}

/// `template` with `%1` and `%2` replaced by `a` and `b`.
fn fill(template: &str, a: u32, b: u32) -> String {
    template
        .replace("%1", &a.to_string())
        .replace("%2", &b.to_string())
}

/// `DocumentSession.statusText`: the view's message, with the scan position for `searching`.
pub fn status_text(view: &SessionView) -> String {
    match (view.message, view.find_scanning) {
        ("searching", Some((page, count))) => fill(message_text("searching"), page, count),
        ("searching", None) => String::new(),
        (id, _) => message_text(id).to_owned(),
    }
}

/// `DocumentSession.findScanning`: "Searching page x of y" while a find scans, else `""`.
pub fn scanning_text(view: &SessionView) -> String {
    view.find_scanning
        .map(|(page, count)| fill(message_text("searching"), page, count))
        .unwrap_or_default()
}

/// The thumbnail URL of page `page` of `doc` with the document's thumbnail revision (CA57).
pub fn page_thumb_url(doc: &DocId, page: &PageId, rev: u32) -> String {
    thumb_url_rev(doc, Some(page), PAGE_THUMB_WIDTH, rev)
}

/// `true`/`false` as the info maps carry booleans.
fn flag(on: bool) -> String {
    if on { "true" } else { "false" }.to_owned()
}

/// At most `max` characters of `text`.
fn bounded(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The Page tab's values (§4.4.5): `number` (1-based), `pageId`, `kind` (`note|pdf|epubPending`),
/// `pdfPage` (1-based, PDF-backed pages only), `template` (the stored name or `""`),
/// `templateHidden`, `size` in page units, `sizeMm` (units × 25.4 / 226, spec §8.6) and `tags`.
pub fn page_info(
    desc: &PageDescriptor,
    tags: &[String],
    template_hidden: bool,
) -> Vec<(&'static str, String)> {
    let geometry = &desc.geometry;
    let kind = match geometry.kind {
        PageKind::Note => "note",
        PageKind::PdfBacked { .. } => "pdf",
        PageKind::EpubPending => "epubPending",
    };
    let mm = |units: f32| f64::from(units) * 25.4 / 226.0;
    let mut out = Vec::with_capacity(9);
    out.push(("number", desc.number.to_string()));
    out.push(("pageId", desc.page.0.hyphenated().to_string()));
    out.push(("kind", kind.to_owned()));
    if let PageKind::PdfBacked { pdf_page, .. } = geometry.kind {
        out.push(("pdfPage", pdf_page.saturating_add(1).to_string()));
    }
    out.push(("template", desc.template.clone().unwrap_or_default()));
    out.push(("templateHidden", flag(template_hidden)));
    out.push((
        "size",
        format!("{:.0} × {:.0}", geometry.width, geometry.height),
    ));
    out.push((
        "sizeMm",
        format!("{:.1} × {:.1} mm", mm(geometry.width), mm(geometry.height)),
    ));
    out.push(("tags", tags.join(", ")));
    out
}

/// Milliseconds as a decimal string, `""` when unknown.
fn ms(value: Option<i64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// The Info tab's values (§4.4.5), all strings: `name`, `type` (`Notebook|PDF|EPUB`), `pages`,
/// `sizeBytes`, `created`, `modified`, `lastOpened` (ms; QML formats them), `tags`, `title` and
/// `authors` (`documentMetadata`, §8.7), `approximateTextLayout` (§8.9), `formatNote`
/// (`newerFormat` for a document written by newer tablet software, VIEW-12), `archived` and
/// `formatVersion` (the `.content` format, CR-E14-1).
pub fn doc_info(
    row: &DocRow,
    content: Option<&Content>,
    has_typed_text: bool,
) -> Vec<(&'static str, String)> {
    let file_type = match row.file_type {
        FileType::Notebook => "Notebook",
        FileType::Pdf => "PDF",
        FileType::Epub => "EPUB",
        FileType::Unknown => "",
    };
    let title = content
        .and_then(Content::document_title)
        .map(|t| bounded(t.as_str(), MAX_TEXT_CHARS))
        .unwrap_or_default();
    let authors = content
        .map(|c| {
            c.document_authors()
                .iter()
                .take(MAX_AUTHORS)
                .map(|a| bounded(a.as_str(), MAX_TEXT_CHARS))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    vec![
        ("name", bounded(row.name.as_str(), MAX_TEXT_CHARS)),
        ("type", file_type.to_owned()),
        ("pages", row.page_count.to_string()),
        ("sizeBytes", row.size_bytes.to_string()),
        ("created", ms(row.created_ms)),
        ("modified", ms(row.modified_ms)),
        ("lastOpened", ms(row.last_opened_ms)),
        ("tags", row.tags.join(", ")),
        ("title", title),
        ("authors", authors),
        ("approximateTextLayout", flag(has_typed_text)),
        (
            "formatNote",
            if row.state == DocState::NewerFormat {
                "newerFormat"
            } else {
                ""
            }
            .to_owned(),
        ),
        ("archived", flag(row.state == DocState::Archived)),
        (
            "formatVersion",
            content
                .map(|c| c.format_version().to_string())
                .unwrap_or_default(),
        ),
    ]
}

/// One row of the Layers panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerRow {
    /// `layer`, `text`, `highlights`, `template` or `pdf`.
    pub kind: &'static str,
    /// The layer's name (ink layers only).
    pub name: String,
    /// Shown.
    pub visible: bool,
    /// Whether `setLayerVisible` changes it.
    pub toggleable: bool,
}

/// The Layers panel of page `desc` (VIEW-07), in order: its ink layers (`layers`: label and
/// TreeNode visibility; not toggleable in M1, open decision #8), typed text, highlights, the
/// template, the PDF page (not toggleable). `hidden` holds the `HIDE_*` bits.
pub fn layer_rows(
    desc: &PageDescriptor,
    layers: &[(String, bool)],
    has_text: bool,
    has_highlights: bool,
    hidden: u8,
) -> Vec<LayerRow> {
    let mut rows: Vec<LayerRow> = layers
        .iter()
        .map(|(name, visible)| LayerRow {
            kind: "layer",
            name: name.clone(),
            visible: *visible,
            toggleable: false,
        })
        .collect();
    let toggle = |kind: &'static str, bit: u8| LayerRow {
        kind,
        name: String::new(),
        visible: hidden & bit == 0,
        toggleable: true,
    };
    if has_text {
        rows.push(toggle("text", HIDE_TEXT));
    }
    if has_highlights {
        rows.push(toggle("highlights", HIDE_HIGHLIGHTS));
    }
    if desc.template.as_deref().is_some_and(|t| !t.is_empty()) {
        rows.push(toggle("template", HIDE_TEMPLATE));
    }
    if matches!(desc.geometry.kind, PageKind::PdfBacked { .. }) {
        rows.push(LayerRow {
            kind: "pdf",
            name: String::new(),
            visible: true,
            toggleable: false,
        });
    }
    rows
}

/// The `HIDE_*` bit a toggleable row kind flips.
fn hide_bit(kind: &str) -> Option<u8> {
    match kind {
        "text" => Some(HIDE_TEXT),
        "highlights" => Some(HIDE_HIGHLIGHTS),
        "template" => Some(HIDE_TEMPLATE),
        _ => None,
    }
}

/// `setLayerVisible(index, visible)`: the new `HIDE_*` bits when row `index` is toggleable, else
/// `None` (an ink layer, the PDF page, an index out of range).
pub fn toggle_layer(rows: &[LayerRow], index: i32, visible: bool, hidden: u8) -> Option<u8> {
    let row = usize::try_from(index).ok().and_then(|i| rows.get(i))?;
    if !row.toggleable {
        return None;
    }
    let bit = hide_bit(row.kind)?;
    Some(if visible { hidden & !bit } else { hidden | bit })
}

/// The `.template` blob of a page whose template is a Methods reference (`<uuid>:p`, a 36-character
/// UUID): `template_doc(uuid)` looks the template document up; any other page has none.
pub fn resolve_methods<F: Fn(&str) -> Option<Hash>>(
    desc: &PageDescriptor,
    template_doc: F,
) -> Option<Hash> {
    let id = desc.template.as_deref()?.strip_suffix(":p")?;
    if id.len() != uuid::fmt::Hyphenated::LENGTH || uuid::Uuid::try_parse(id).is_err() {
        return None;
    }
    template_doc(id)
}

/// Whether a session or an export may keep its `StoreHandle`: the store is there and still the
/// account it was opened for (B6: every handle is dropped on `Unpaired`, else the wipe waits).
pub fn store_still_ours(
    captured: &AccountPaths,
    now: Option<&AccountPaths>,
    store_present: bool,
) -> bool {
    store_present && now == Some(captured)
}

// --- SessionDriver: the testable heart of the DocumentSession shell (Step 3) ---

/// What the shell executes for a [`SessionDriver`].
#[derive(Debug)]
pub enum DriverCmd {
    /// `SyncHandle::fetch_payload` of the document, these pages first.
    Fetch(Vec<PageId>),
    /// A render-pool call under the session's key.
    Pool(PoolCmd),
    /// Call [`SessionDriver::scan_text`] again (on the same queue as every driver call), so a
    /// typed-text find scans at most [`MAX_IN_FLIGHT`] pages per call and other calls run between.
    ScanText,
}

/// A render-pool call under the session's key.
pub enum PoolCmd {
    /// `RenderPool::open`.
    Open {
        /// The PDF blob's path.
        path: PathBuf,
        /// The session password.
        password: Option<Zeroizing<String>>,
    },
    /// `RenderPool::close`.
    Close,
    /// `RenderPool::request_info`.
    Info,
    /// `RenderPool::request_search`.
    Search {
        /// The PDF page (0-based).
        page: u32,
        /// What to find.
        needle: String,
        /// The find's epoch.
        epoch: u64,
    },
}

impl std::fmt::Debug for PoolCmd {
    /// Neither the password nor the path (it names the user's directories) is printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PoolCmd::Open { password, .. } => f
                .debug_struct("Open")
                .field("password", &password.as_ref().map(|_| "<redacted>"))
                .finish_non_exhaustive(),
            PoolCmd::Close => f.write_str("Close"),
            PoolCmd::Info => f.write_str("Info"),
            PoolCmd::Search { page, epoch, .. } => f
                .debug_struct("Search")
                .field("page", page)
                .field("epoch", epoch)
                .finish_non_exhaustive(),
        }
    }
}

/// What `DocumentSession` shows: counts and the current page's values, never a list per page.
/// No `Debug`: it holds names.
#[derive(Clone, Default)]
pub struct SessionView {
    /// `OpenState::as_str` (`""` before the first view).
    pub state: &'static str,
    /// The message id (`message_text`), `""` for none.
    pub message: &'static str,
    /// The document's name.
    pub title: String,
    /// The folder it is in (`""` at the root).
    pub parent_name: String,
    /// Pages (0 until described).
    pub page_count: u32,
    /// The page shown (0-based).
    pub current_page: u32,
    /// `(done, total)` files while downloading.
    pub download: (u32, u32),
    /// Find hits so far.
    pub find_count: u32,
    /// The current hit (1-based).
    pub find_index: Option<u32>,
    /// `(page being searched, 1-based; page count)` while a find scans.
    pub find_scanning: Option<(u32, u32)>,
    /// A page had more hits than were kept.
    pub find_truncated: bool,
    /// A page of the document has typed text (sticky once a parsed page had some).
    pub has_typed_text: bool,
    /// `page_info` of the current page.
    pub page_info: Vec<(&'static str, String)>,
    /// `doc_info`.
    pub doc_info: Vec<(&'static str, String)>,
    /// `layer_rows` of the current page.
    pub layers: Vec<LayerRow>,
}

/// What a parsed page tells the Layers panel.
#[derive(Default)]
struct PageFacts {
    layers: Vec<(String, bool)>,
    has_text: bool,
    has_highlights: bool,
}

/// One typed-text page scanned for a needle.
#[derive(Default)]
struct TextScan {
    hits: Vec<TextHit>,
    truncated: bool,
    has_text: bool,
    newer: bool,
}

/// One find in progress or done.
struct FindRun {
    needle: String,
    state: FindState,
    quads: HashMap<u32, Vec<Quad>>,
    text_hits: HashMap<u32, Vec<TextHit>>,
    /// Typed-text pages asked for and not scanned yet (at most `MAX_IN_FLIGHT`).
    text_queue: VecDeque<u32>,
    /// A `ScanText` was handed out and has not run yet.
    scan_pending: bool,
    published_quads: Arc<HashMap<u32, Vec<Quad>>>,
    published_text: Arc<HashMap<u32, Vec<TextHit>>>,
    /// Hits arrived since the last publication (`near`: some on a page close to the current one).
    dirty: bool,
    near: bool,
}

/// One open document: the open flow, the page descriptions, the current page's info and layers
/// and the find. Every call may block on pl-store and parse blobs: callers run it on a pool, one
/// call at a time ([`SerialJobs`]), never on the GUI thread.
pub struct SessionDriver {
    doc: DocId,
    key: DocKey,
    store: StoreHandle,
    blobs: Arc<BlobCache>,
    cpu: Arc<rayon::ThreadPool>,
    flow: Option<OpenFlow>,
    /// Opening failed outside the flow (no catalogue row, a `.content` that does not parse).
    failure: Option<&'static str>,
    row: Option<DocRow>,
    parent_name: String,
    files: Vec<FileRow>,
    content: Option<Content>,
    pages: Arc<Vec<PageDescriptor>>,
    pdf_info: Option<PdfInfo>,
    methods: Arc<HashMap<u32, Arc<Vec<TemplatePrim>>>>,
    /// The document pages showing each PDF page (search answers name the PDF page).
    by_pdf_page: HashMap<u32, Vec<u32>>,
    current: u32,
    hidden: u8,
    facts: PageFacts,
    has_typed_text: bool,
    /// A parsed page has blocks newer than this build reads (VIEW-12: shown read-only).
    newer_page: bool,
    find: Option<FindRun>,
    finds: u64,
    recorded: bool,
    no_quads: Arc<HashMap<u32, Vec<Quad>>>,
    no_text: Arc<HashMap<u32, Vec<TextHit>>>,
}

/// The catalogue row of `doc`.
fn find_row(snapshot: &CatalogueSnapshot, doc: &DocId) -> Option<DocRow> {
    let i = snapshot.docs.binary_search_by(|d| d.id.cmp(doc)).ok()?;
    snapshot.docs.get(i).cloned()
}

/// The name of the folder `row` is in (`""` at the root, in the trash or for a missing folder).
fn parent_name(snapshot: &CatalogueSnapshot, row: &DocRow) -> String {
    match row.parent {
        Parent::Folder(id) => find_row(snapshot, &id)
            .filter(|f| f.kind == DocKind::Collection)
            .map(|f| bounded(f.name.as_str(), MAX_TEXT_CHARS))
            .unwrap_or_default(),
        Parent::Root | Parent::Trash => String::new(),
    }
}

/// What page `p` is searched in.
fn source_of(pages: &[PageDescriptor], p: u32) -> PageSource {
    let Some(desc) = usize::try_from(p).ok().and_then(|i| pages.get(i)) else {
        return PageSource::None;
    };
    match desc.geometry.kind {
        PageKind::PdfBacked { pdf_page, .. } => PageSource::Pdf(pdf_page),
        PageKind::Note if desc.rm.is_some() => PageSource::Text,
        PageKind::Note | PageKind::EpubPending => PageSource::None,
    }
}

/// Whether typed text holds any character.
fn text_present(text: &TextView<'_>) -> bool {
    text.paragraphs
        .iter()
        .any(|p| p.runs.iter().any(|r| !r.text().is_empty()))
}

/// Whether `items` (or a group below them) place a highlight.
fn has_glyph(items: &[ItemView<'_>]) -> bool {
    // An explicit stack: the scene already bounds group nesting, and this never recurses.
    let mut stack = vec![items];
    while let Some(list) = stack.pop() {
        for item in list {
            match item {
                ItemView::Glyph(_) => return true,
                ItemView::Group(group) => stack.push(group.items.as_slice()),
                _ => {}
            }
        }
    }
    false
}

/// The layer rows and flags of a page's `.rm`; `None` when it is not cached or does not parse.
fn page_facts(blobs: &BlobCache, rm: Hash) -> Option<(PageFacts, bool)> {
    let bytes = blobs.get(&rm).ok()??;
    let file = RmFile::parse(&bytes).ok()?;
    let newer = file.is_newer_than_catalogue();
    let Ok(scene) = file.scene() else {
        return Some((PageFacts::default(), newer));
    };
    let facts = PageFacts {
        layers: scene
            .layers()
            .iter()
            .take(MAX_LAYER_ROWS)
            .map(|l| (bounded(l.label, MAX_LABEL_CHARS), l.visible))
            .collect(),
        has_text: scene.text().is_some_and(text_present),
        has_highlights: scene.layers().iter().any(|l| has_glyph(&l.items)),
    };
    Some((facts, newer))
}

/// The hits of `needle` in a page's typed text (at most `MAX_HITS_PER_PAGE`).
fn scan_text_page(blobs: &BlobCache, rm: Option<Hash>, needle: &str) -> TextScan {
    let Some(bytes) = rm.and_then(|h| blobs.get(&h).ok().flatten()) else {
        return TextScan::default();
    };
    let Ok(file) = RmFile::parse(&bytes) else {
        return TextScan::default();
    };
    let newer = file.is_newer_than_catalogue();
    let Some(text) = file.scene().ok().and_then(|s| {
        s.text()
            .map(|t| (typed_text_hits(t, needle), text_present(t)))
    }) else {
        return TextScan {
            newer,
            ..TextScan::default()
        };
    };
    let (mut hits, has_text) = text;
    let truncated = hits.len() > MAX_HITS_PER_PAGE;
    hits.truncate(MAX_HITS_PER_PAGE);
    TextScan {
        hits,
        truncated,
        has_text,
        newer,
    }
}

/// The page descriptions (on the CPU pool, called once per description: the `worker:` of the
/// bench case `session_describe_2400`).
#[inline(never)]
fn describe_job(
    key: DocKey,
    content: &Content,
    files: &[FileRef<'_>],
    info: Option<&PdfInfo>,
) -> Vec<PageDescriptor> {
    describe_pages(key, content, files, info)
}

/// Milliseconds since the epoch, for the local open record.
fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl SessionDriver {
    /// A driver for document `doc` under render-pool key `key`; nothing is read until [`open`].
    ///
    /// [`open`]: SessionDriver::open
    pub fn new(
        doc: DocId,
        key: DocKey,
        store: StoreHandle,
        blobs: Arc<BlobCache>,
        cpu: Arc<rayon::ThreadPool>,
    ) -> SessionDriver {
        SessionDriver {
            doc,
            key,
            store,
            blobs,
            cpu,
            flow: None,
            failure: None,
            row: None,
            parent_name: String::new(),
            files: Vec::new(),
            content: None,
            pages: Arc::new(Vec::new()),
            pdf_info: None,
            methods: Arc::new(HashMap::new()),
            by_pdf_page: HashMap::new(),
            current: 0,
            hidden: 0,
            facts: PageFacts::default(),
            has_typed_text: false,
            newer_page: false,
            find: None,
            finds: 0,
            recorded: false,
            no_quads: Arc::new(HashMap::new()),
            no_text: Arc::new(HashMap::new()),
        }
    }

    /// Opens the document: reads its catalogue row and files, parses a cached `.content` and
    /// starts the open flow. A second call does nothing.
    pub fn open(&mut self) -> Vec<DriverCmd> {
        if self.flow.is_some() || self.failure.is_some() {
            return Vec::new();
        }
        let snapshot = self.store.snapshot();
        let Some(row) = find_row(&snapshot, &self.doc) else {
            self.failure = Some("unreadable");
            return Vec::new();
        };
        self.parent_name = parent_name(&snapshot, &row);
        match self.store.files_of(self.doc) {
            Ok(files) => self.files = files,
            Err(_) => {
                tracing::warn!("a document's files could not be listed; it is shown as unreadable");
                self.failure = Some("unreadable");
                return Vec::new();
            }
        }
        let content_ok = self.load_content();
        let first_page = self
            .content
            .as_ref()
            .and_then(|c| c.pages().first().map(|p| p.id));
        let (flow, cmds) = OpenFlow::start(&row.state, row.file_type, &self.files, first_page);
        let failed = matches!(flow.state(), OpenState::Error(_));
        self.row = Some(row);
        self.flow = Some(flow);
        if !content_ok && !failed {
            self.failure = Some("unreadable");
            return Vec::new();
        }
        self.run_open(cmds)
    }

    /// Parses the `.content` once it is cached; `false` when a cached one cannot be read.
    fn load_content(&mut self) -> bool {
        if self.content.is_some() {
            return true;
        }
        let Some(file) = self
            .files
            .iter()
            .find(|f| is_top_level(&f.name, ".content"))
        else {
            return true;
        };
        match self.blobs.get(&file.hash) {
            // pl-format refuses a `.content` over its 16 MiB JSON limit before parsing it.
            Ok(Some(bytes)) => match Content::parse(&bytes) {
                Ok(content) => {
                    self.content = Some(content);
                    true
                }
                Err(_) => {
                    tracing::warn!("a document's .content does not parse");
                    false
                }
            },
            Ok(None) => true,
            Err(_) => {
                tracing::warn!("a document's .content could not be read");
                false
            }
        }
    }

    /// Turns the open flow's commands into the driver's, describing the pages on `Describe`.
    fn run_open(&mut self, cmds: Vec<OpenCmd>) -> Vec<DriverCmd> {
        let mut out = Vec::new();
        for cmd in cmds {
            match cmd {
                OpenCmd::FetchPayload { pages_first } => out.push(DriverCmd::Fetch(pages_first)),
                OpenCmd::OpenPdf {
                    path_hash,
                    password,
                } => out.push(DriverCmd::Pool(PoolCmd::Open {
                    path: self.blobs.path_of(&path_hash),
                    password,
                })),
                OpenCmd::RequestInfo => out.push(DriverCmd::Pool(PoolCmd::Info)),
                OpenCmd::Describe { info } => self.describe(info),
            }
        }
        out
    }

    /// Describes the pages (on the CPU pool), resolves Methods templates, loads the first page and
    /// records the local open (LIB-16).
    fn describe(&mut self, info: Option<PdfInfo>) {
        if !self.load_content() {
            self.failure = Some("unreadable");
            return;
        }
        let Some(content) = self.content.as_ref() else {
            self.failure = Some("unreadable");
            return;
        };
        let refs: Vec<FileRef<'_>> = self
            .files
            .iter()
            .map(|f| FileRef {
                name: &f.name,
                hash: f.hash,
            })
            .collect();
        let key = self.key;
        let mut pages = self
            .cpu
            .install(|| describe_job(key, content, &refs, info.as_ref()));
        drop(refs);
        let methods = self.resolve_templates(&mut pages);
        let mut by_pdf_page: HashMap<u32, Vec<u32>> = HashMap::new();
        for (i, desc) in pages.iter().enumerate() {
            if let (PageKind::PdfBacked { pdf_page, .. }, Ok(i)) =
                (desc.geometry.kind, u32::try_from(i))
            {
                by_pdf_page.entry(pdf_page).or_default().push(i);
            }
        }
        self.by_pdf_page = by_pdf_page;
        self.pdf_info = info;
        self.methods = Arc::new(methods);
        self.pages = Arc::new(pages);
        self.current = 0;
        self.load_page();
        self.record_open();
    }

    /// Points every page whose template is a Methods reference at the template document's
    /// `.template` (CA24) and evaluates it once per template and page size.
    fn resolve_templates(
        &self,
        pages: &mut [PageDescriptor],
    ) -> HashMap<u32, Arc<Vec<TemplatePrim>>> {
        let mut out = HashMap::new();
        // The template file of each referenced template document, looked up once (`resolve_methods`
        // takes a `Fn`, so the cache is a `RefCell`).
        let files: RefCell<HashMap<String, Option<Hash>>> = RefCell::new(HashMap::new());
        let lookup = |id: &str| -> Option<Hash> {
            if let Some(found) = files.borrow().get(id) {
                return *found;
            }
            let found = self.template_file(id);
            files.borrow_mut().insert(id.to_owned(), found);
            found
        };
        let mut parsed: HashMap<Hash, Option<Arc<Template>>> = HashMap::new();
        let mut prims: HashMap<(Hash, u32, u32), Arc<Vec<TemplatePrim>>> = HashMap::new();
        for (i, desc) in pages.iter_mut().enumerate() {
            let Some(hash) = resolve_methods(desc, lookup) else {
                continue;
            };
            let Ok(page) = u32::try_from(i) else {
                break;
            };
            desc.background = Background::Template(TemplateRef::Methods(hash));
            let template = parsed
                .entry(hash)
                .or_insert_with(|| self.parse_template(hash))
                .clone();
            let Some(template) = template else {
                continue;
            };
            let (w, h) = (desc.geometry.width, desc.geometry.height);
            let shared = prims
                .entry((hash, w.to_bits(), h.to_bits()))
                .or_insert_with(|| Arc::new(methods_prims(&template, w, h)));
            out.insert(page, Arc::clone(shared));
        }
        out
    }

    /// The cached `.template` file of the template document `id`.
    fn template_file(&self, id: &str) -> Option<Hash> {
        let doc = DocId(uuid::Uuid::try_parse(id).ok()?);
        let files = self.store.files_of(doc).ok()?;
        files
            .iter()
            .find(|f| f.cached && is_top_level(&f.name, ".template"))
            .map(|f| f.hash)
    }

    /// A `.template` blob parsed (pl-format bounds its size and evaluation).
    fn parse_template(&self, hash: Hash) -> Option<Arc<Template>> {
        let bytes = self.blobs.get(&hash).ok()??;
        match Template::parse(&bytes) {
            Ok(template) => Some(Arc::new(template)),
            Err(_) => {
                tracing::warn!("a Methods template does not parse; its pages show no template");
                None
            }
        }
    }

    /// Parses the current page's `.rm` for its layers, typed text and highlights.
    fn load_page(&mut self) {
        let rm = self
            .pages
            .get(self.current as usize)
            .and_then(|desc| desc.rm);
        let (facts, newer) = rm
            .and_then(|hash| page_facts(&self.blobs, hash))
            .unwrap_or_default();
        self.has_typed_text |= facts.has_text;
        self.newer_page |= newer;
        self.facts = facts;
    }

    /// Records the local open once (LIB-16: never sent to the server).
    fn record_open(&mut self) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        if self
            .store
            .record_local_open(self.doc, self.current, wall_ms())
            .is_err()
        {
            tracing::warn!("the local open record could not be written");
            return;
        }
        // The row's last-opened time is now the local record.
        if let Some(row) = find_row(&self.store.snapshot(), &self.doc) {
            self.row = Some(row);
        }
    }

    /// A render-pool event of this document: Info, password and search answers. Tiles, text and
    /// links are the canvas's. A `RenderError` is never logged with its text (MuPDF's can name the
    /// file); the pool logs each failure by variant name already.
    pub fn on_render(&mut self, event: RenderEvent) -> Vec<DriverCmd> {
        match event {
            RenderEvent::Info { doc, info } if doc == self.key => {
                if info
                    .as_ref()
                    .is_err_and(|e| !matches!(e, RenderError::Password))
                {
                    tracing::warn!(
                        "a PDF's page boxes could not be read; it is shown as unreadable"
                    );
                }
                let cmds = self
                    .flow
                    .as_mut()
                    .map(|f| f.on_info(info))
                    .unwrap_or_default();
                self.run_open(cmds)
            }
            RenderEvent::NeedsPassword { doc } if doc == self.key => {
                let cmds = self
                    .flow
                    .as_mut()
                    .map(OpenFlow::on_needs_password)
                    .unwrap_or_default();
                self.run_open(cmds)
            }
            RenderEvent::SearchHits {
                doc,
                page,
                quads,
                truncated,
                epoch,
            } if doc == self.key => self.on_search_hits(page, quads, truncated, epoch),
            RenderEvent::PageError { doc, page, .. } if doc == self.key => self.on_page_error(page),
            _ => Vec::new(),
        }
    }

    /// A `PageError` for PDF page `page`: a search in flight there counts as 0 hits (a search's
    /// error cannot be told from a tile's).
    pub fn on_page_error(&mut self, page: u32) -> Vec<DriverCmd> {
        let Some(run) = self.find.as_mut() else {
            return Vec::new();
        };
        let pages = Arc::clone(&self.pages);
        let sources = move |p: u32| source_of(&pages, p);
        let mut cmds = Vec::new();
        for doc_page in self.by_pdf_page.get(&page).into_iter().flatten() {
            cmds.extend(run.state.on_page_error(*doc_page, &sources));
        }
        let out = self.find_cmds(cmds);
        self.publish_find(false);
        out
    }

    /// The hits of a search of PDF page `pdf_page`.
    fn on_search_hits(
        &mut self,
        pdf_page: u32,
        mut quads: Vec<Quad>,
        truncated: bool,
        epoch: u64,
    ) -> Vec<DriverCmd> {
        let current = self.current;
        let Some(run) = self.find.as_mut() else {
            return Vec::new();
        };
        if epoch != run.state.epoch() {
            return Vec::new();
        }
        let over = quads.len() > MAX_HITS_PER_PAGE;
        quads.truncate(MAX_HITS_PER_PAGE);
        // One quad per hit on a line: pl-render reports quads, not hits, so a hit broken across
        // lines counts once per line.
        let hits = u32::try_from(quads.len()).unwrap_or(u32::MAX);
        let pages = Arc::clone(&self.pages);
        let sources = move |p: u32| source_of(&pages, p);
        let mut cmds = Vec::new();
        for doc_page in self.by_pdf_page.get(&pdf_page).into_iter().flatten() {
            cmds.extend(
                run.state
                    .on_hits(*doc_page, hits, truncated || over, epoch, &sources),
            );
            if hits > 0 {
                run.quads.insert(*doc_page, quads.clone());
                run.dirty = true;
                run.near |= doc_page.abs_diff(current) <= NEAR_PAGES;
            }
        }
        let out = self.find_cmds(cmds);
        self.publish_find(false);
        out
    }

    /// The payload download finished (`ready`) or failed (`!ready`, the keyring readable).
    pub fn on_payload(&mut self, ready: bool) -> Vec<DriverCmd> {
        if !ready {
            return self.on_payload_failed(false);
        }
        if !self
            .flow
            .as_ref()
            .is_some_and(|f| matches!(f.state(), OpenState::Downloading { .. }))
        {
            return Vec::new();
        }
        match self.store.files_of(self.doc) {
            Ok(files) => self.files = files,
            Err(_) => return self.on_payload_failed(false),
        }
        if !self.load_content() {
            self.failure = Some("unreadable");
            return Vec::new();
        }
        let files = &self.files;
        let cmds = self
            .flow
            .as_mut()
            .map(|f| f.on_payload_ready(files))
            .unwrap_or_default();
        self.run_open(cmds)
    }

    /// The payload download failed; `keyring_unreadable` when the sync notice was
    /// `KeyringUnreadable` as it did (CA57).
    pub fn on_payload_failed(&mut self, keyring_unreadable: bool) -> Vec<DriverCmd> {
        let cmds = self
            .flow
            .as_mut()
            .map(|f| f.on_payload_failed(keyring_unreadable))
            .unwrap_or_default();
        self.run_open(cmds)
    }

    /// The user's password for an encrypted PDF.
    pub fn submit_password(&mut self, text: Zeroizing<String>) -> Vec<DriverCmd> {
        let cmds = self
            .flow
            .as_mut()
            .map(|f| f.submit_password(text))
            .unwrap_or_default();
        self.run_open(cmds)
    }

    /// Retries a failed download (re-reading the document's files).
    pub fn retry(&mut self) -> Vec<DriverCmd> {
        if !self.flow.as_ref().is_some_and(|f| {
            matches!(
                f.state(),
                OpenState::Error("downloadFailed" | "keyringLocked")
            )
        }) {
            return Vec::new();
        }
        if let Ok(files) = self.store.files_of(self.doc) {
            self.files = files;
        }
        let files = &self.files;
        let cmds = self
            .flow
            .as_mut()
            .map(|f| f.retry(files))
            .unwrap_or_default();
        self.run_open(cmds)
    }

    /// Whether the document is shown.
    fn ready(&self) -> bool {
        self.failure.is_none()
            && self
                .flow
                .as_ref()
                .is_some_and(|f| *f.state() == OpenState::Ready)
    }

    /// Starts a find (`page_only`: the current page alone); replaces any earlier one.
    pub fn find(&mut self, needle: &str, page_only: bool) -> Vec<DriverCmd> {
        self.find = None;
        if !self.ready() {
            return Vec::new();
        }
        let needle: String = needle.chars().take(MAX_NEEDLE_CHARS).collect();
        self.finds += 1;
        let epoch = FIND_EPOCH_BASE.saturating_add(self.finds);
        let pages = Arc::clone(&self.pages);
        let count = u32::try_from(pages.len()).unwrap_or(u32::MAX);
        let sources = move |p: u32| source_of(&pages, p);
        let (state, cmds) =
            FindState::start(&needle, page_only, self.current, &sources, count, epoch);
        self.find = Some(FindRun {
            needle,
            state,
            quads: HashMap::new(),
            text_hits: HashMap::new(),
            text_queue: VecDeque::new(),
            scan_pending: false,
            published_quads: Arc::clone(&self.no_quads),
            published_text: Arc::clone(&self.no_text),
            dirty: false,
            near: false,
        });
        self.find_cmds(cmds)
    }

    /// The find's commands as the driver's: PDF searches go to the pool, typed-text pages to the
    /// text queue.
    fn find_cmds(&mut self, cmds: Vec<FindCmd>) -> Vec<DriverCmd> {
        let Some(run) = self.find.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for cmd in cmds {
            match cmd {
                FindCmd::SearchPdf {
                    pdf_page, epoch, ..
                } => out.push(DriverCmd::Pool(PoolCmd::Search {
                    page: pdf_page,
                    needle: run.needle.clone(),
                    epoch,
                })),
                FindCmd::SearchText { page, .. } => {
                    if !run.text_queue.contains(&page) {
                        run.text_queue.push_back(page);
                    }
                }
            }
        }
        if !run.text_queue.is_empty() && !run.scan_pending {
            run.scan_pending = true;
            out.push(DriverCmd::ScanText);
        }
        out
    }

    /// Scans the queued typed-text pages of the find, at most [`MAX_IN_FLIGHT`], in parallel on
    /// the CPU pool; `ScanText` again while pages are left.
    pub fn scan_text(&mut self) -> Vec<DriverCmd> {
        let current = self.current;
        let Some(run) = self.find.as_mut() else {
            return Vec::new();
        };
        run.scan_pending = false;
        let batch: Vec<(u32, Option<Hash>)> = std::iter::from_fn(|| run.text_queue.pop_front())
            .take(MAX_IN_FLIGHT)
            .map(|p| (p, self.pages.get(p as usize).and_then(|d| d.rm)))
            .collect();
        if batch.is_empty() {
            return Vec::new();
        }
        let blobs = &self.blobs;
        let needle = run.needle.as_str();
        let scans: Vec<(u32, TextScan)> = self.cpu.install(|| {
            batch
                .par_iter()
                .map(|(page, rm)| (*page, scan_text_page(blobs, *rm, needle)))
                .collect()
        });
        let epoch = run.state.epoch();
        let pages = Arc::clone(&self.pages);
        let sources = move |p: u32| source_of(&pages, p);
        let (mut has_text, mut newer) = (false, false);
        let mut cmds = Vec::new();
        for (page, scan) in scans {
            has_text |= scan.has_text;
            newer |= scan.newer;
            let hits = u32::try_from(scan.hits.len()).unwrap_or(u32::MAX);
            cmds.extend(
                run.state
                    .on_hits(page, hits, scan.truncated, epoch, &sources),
            );
            if hits > 0 {
                run.text_hits.insert(page, scan.hits);
                run.dirty = true;
                run.near |= page.abs_diff(current) <= NEAR_PAGES;
            }
        }
        self.has_typed_text |= has_text;
        self.newer_page |= newer;
        let out = self.find_cmds(cmds);
        self.publish_find(false);
        out
    }

    /// The find's searches to send again (`FindState::reissue`); nothing without a find.
    pub fn reissue_find(&mut self, now_ms: u64, all: bool) -> Vec<DriverCmd> {
        let Some(run) = self.find.as_mut() else {
            return Vec::new();
        };
        let cmds = run.state.reissue(now_ms, all);
        self.find_cmds(cmds)
    }

    /// Makes the hits found so far visible: at once when some are near the current page or the
    /// scan is done (`force`: always), so a long scan does not copy the hit maps per answer.
    fn publish_find(&mut self, force: bool) {
        let Some(run) = self.find.as_mut() else {
            return;
        };
        if !run.dirty || !(force || run.near || run.state.scanning().is_none()) {
            return;
        }
        run.published_quads = Arc::new(run.quads.clone());
        run.published_text = Arc::new(run.text_hits.clone());
        run.dirty = false;
        run.near = false;
    }

    /// Moves to the next hit and shows its page.
    pub fn find_next(&mut self) -> Option<u32> {
        let page = self.find.as_mut()?.state.next()?;
        self.go_to_page(page);
        Some(page)
    }

    /// Moves to the previous hit and shows its page.
    pub fn find_prev(&mut self) -> Option<u32> {
        let page = self.find.as_mut()?.state.prev()?;
        self.go_to_page(page);
        Some(page)
    }

    /// Ends the find (its highlights go with it).
    pub fn close_find(&mut self) {
        self.find = None;
    }

    /// Shows page `n` (0-based; clamped to the document).
    pub fn go_to_page(&mut self, n: u32) {
        let last = u32::try_from(self.pages.len().saturating_sub(1)).unwrap_or(u32::MAX);
        let n = n.min(last);
        if n == self.current {
            return;
        }
        self.current = n;
        self.load_page();
        self.publish_find(true);
    }

    /// The view-local `HIDE_*` bits (VIEW-07, VIEW-08).
    pub fn set_hidden(&mut self, hidden: u8) {
        self.hidden = hidden;
    }

    /// What `DocumentSession` shows now.
    pub fn view(&self) -> SessionView {
        let state = match (self.failure, &self.flow) {
            (Some(id), _) => OpenState::Error(id),
            (None, Some(flow)) => flow.state().clone(),
            (None, None) => OpenState::Loading,
        };
        let scanning = self.find.as_ref().and_then(|f| f.state.scanning());
        let message = match &state {
            OpenState::Error(id) => *id,
            OpenState::NeedsPassword { rejected: true } => "passwordRejected",
            OpenState::EpubPending => "epubPending",
            OpenState::Ready if scanning.is_some() => "searching",
            _ => "",
        };
        let download = match state {
            OpenState::Downloading { done, total } => (done, total),
            _ => (0, 0),
        };
        let desc = self.pages.get(self.current as usize);
        let page_info = desc
            .map(|d| {
                let tags: Vec<String> = self
                    .row
                    .iter()
                    .flat_map(|r| r.page_tags.iter())
                    .filter(|(page, _)| *page == d.page)
                    .map(|(_, tag)| tag.clone())
                    .collect();
                page_info(d, &tags, self.hidden & HIDE_TEMPLATE != 0)
            })
            .unwrap_or_default();
        let layers = desc
            .map(|d| {
                layer_rows(
                    d,
                    &self.facts.layers,
                    self.facts.has_text,
                    self.facts.has_highlights,
                    self.hidden,
                )
            })
            .unwrap_or_default();
        let mut doc_info = self
            .row
            .as_ref()
            .map(|r| doc_info(r, self.content.as_ref(), self.has_typed_text))
            .unwrap_or_default();
        if self.newer_page {
            for (key, value) in &mut doc_info {
                if *key == "formatNote" {
                    "newerFormat".clone_into(value);
                }
            }
        }
        SessionView {
            state: state.as_str(),
            message,
            title: self
                .row
                .as_ref()
                .map(|r| bounded(r.name.as_str(), MAX_TEXT_CHARS))
                .unwrap_or_default(),
            parent_name: self.parent_name.clone(),
            page_count: u32::try_from(self.pages.len()).unwrap_or(u32::MAX),
            current_page: self.current,
            download,
            find_count: self.find.as_ref().map_or(0, |f| f.state.count()),
            find_index: self.find.as_ref().and_then(|f| f.state.index()),
            find_scanning: scanning,
            find_truncated: self.find.as_ref().is_some_and(|f| f.state.truncated()),
            has_typed_text: self.has_typed_text,
            page_info,
            doc_info,
            layers,
        }
    }

    /// The page descriptions (empty until the document is ready).
    pub fn descriptors(&self) -> Arc<Vec<PageDescriptor>> {
        Arc::clone(&self.pages)
    }

    /// The PDF's Info, once the pool answered (kept for the canvas, CA43).
    pub fn pdf_info(&self) -> Option<PdfInfo> {
        self.pdf_info.clone()
    }

    /// Methods-template primitives by page (0-based), for the canvas (CA24).
    pub fn methods(&self) -> Arc<HashMap<u32, Arc<Vec<TemplatePrim>>>> {
        Arc::clone(&self.methods)
    }

    /// PDF find highlights by page (0-based), as published (`SessionLink::find`).
    pub fn find_quads(&self) -> Arc<HashMap<u32, Vec<Quad>>> {
        self.find.as_ref().map_or_else(
            || Arc::clone(&self.no_quads),
            |f| Arc::clone(&f.published_quads),
        )
    }

    /// Typed-text find hits by page (0-based), as published (`SessionLink::text_hits`).
    pub fn find_text_hits(&self) -> Arc<HashMap<u32, Vec<TextHit>>> {
        self.find.as_ref().map_or_else(
            || Arc::clone(&self.no_text),
            |f| Arc::clone(&f.published_text),
        )
    }
}

/// A queued job.
type Job = Box<dyn FnOnce() + Send>;

/// The waiting jobs, and whether a drain is running.
struct SerialQueue {
    jobs: VecDeque<Job>,
    running: bool,
}

/// What every clone of a [`SerialJobs`] shares.
struct SerialShared {
    pool: Arc<rayon::ThreadPool>,
    queue: Mutex<SerialQueue>,
}

fn lock(m: &Mutex<SerialQueue>) -> MutexGuard<'_, SerialQueue> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs jobs on a rayon pool one at a time, in the order they were submitted: a session's driver
/// calls come from the GUI, the render router, the sync pump and the find timer, and a pool of two
/// threads would otherwise run two of them in either order. A job that panics is logged and the
/// next one runs.
#[derive(Clone)]
pub struct SerialJobs {
    shared: Arc<SerialShared>,
}

impl SerialJobs {
    /// A queue whose jobs run on `pool`.
    pub fn new(pool: Arc<rayon::ThreadPool>) -> SerialJobs {
        SerialJobs {
            shared: Arc::new(SerialShared {
                pool,
                queue: Mutex::new(SerialQueue {
                    jobs: VecDeque::new(),
                    running: false,
                }),
            }),
        }
    }

    /// Queues `job`; it runs after every job submitted before it. Never blocks.
    pub fn submit(&self, job: Box<dyn FnOnce() + Send>) {
        let mut queue = lock(&self.shared.queue);
        queue.jobs.push_back(job);
        if !queue.running {
            queue.running = true;
            let shared = Arc::clone(&self.shared);
            self.shared.pool.spawn(move || drain(&shared));
        }
    }
}

/// Runs the queued jobs until none is left.
fn drain(shared: &SerialShared) {
    loop {
        let job = {
            let mut queue = lock(&shared.queue);
            match queue.jobs.pop_front() {
                Some(job) => job,
                None => {
                    queue.running = false;
                    return;
                }
            }
        };
        if std::panic::catch_unwind(AssertUnwindSafe(job)).is_err() {
            tracing::error!("a document session job panicked; the session continues");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::ids::{Hash, PageId};
    use pl_format::json::FileType;
    use pl_store::catalogue::{DocState, FileRow};

    const DOC: &str = "11111111-2222-4333-8444-555555555555";

    fn file(name: &str, cached: bool) -> FileRow {
        FileRow {
            name: name.to_owned(),
            hash: Hash::of(name.as_bytes()),
            size: 10,
            cached,
        }
    }

    fn page() -> PageId {
        PageId(uuid::Uuid::from_u128(7))
    }

    fn rm() -> String {
        format!("{DOC}/{}.rm", page().0.hyphenated())
    }

    #[test]
    fn a_cached_notebook_is_ready_at_once() {
        let files = [file(&format!("{DOC}.content"), true), file(&rm(), true)];
        let (flow, cmds) =
            OpenFlow::start(&DocState::Ready, FileType::Notebook, &files, Some(page()));
        assert_eq!(flow.state(), &OpenState::Ready);
        assert_eq!(cmds, vec![OpenCmd::Describe { info: None }]);
    }

    #[test]
    fn a_missing_first_page_downloads_first_then_opens() {
        let files = [file(&format!("{DOC}.content"), true), file(&rm(), false)];
        let (mut flow, cmds) = OpenFlow::start(
            &DocState::MetadataOnly,
            FileType::Notebook,
            &files,
            Some(page()),
        );
        assert_eq!(flow.state(), &OpenState::Downloading { done: 0, total: 1 });
        assert_eq!(
            cmds,
            vec![OpenCmd::FetchPayload {
                pages_first: vec![page()]
            }]
        );
        let cached = [file(&format!("{DOC}.content"), true), file(&rm(), true)];
        assert_eq!(
            flow.on_payload_ready(&cached),
            vec![OpenCmd::Describe { info: None }]
        );
        assert_eq!(flow.state(), &OpenState::Ready);
    }

    #[test]
    fn a_pdf_opens_through_info_and_a_password() {
        let files = [
            file(&format!("{DOC}.content"), true),
            file(&format!("{DOC}.pdf"), true),
        ];
        let (mut flow, cmds) = OpenFlow::start(&DocState::Ready, FileType::Pdf, &files, None);
        assert_eq!(flow.state(), &OpenState::Loading);
        assert!(matches!(cmds[0], OpenCmd::OpenPdf { password: None, .. }));
        assert_eq!(cmds[1], OpenCmd::RequestInfo);
        assert!(flow.on_needs_password().is_empty());
        assert_eq!(flow.state(), &OpenState::NeedsPassword { rejected: false });
        let cmds = flow.submit_password(zeroize::Zeroizing::new("secret".to_owned()));
        assert!(
            matches!(&cmds[0], OpenCmd::OpenPdf { password: Some(p), .. } if p.as_str() == "secret")
        );
        assert!(
            flow.on_info(Err(pl_render::error::RenderError::Password))
                .is_empty()
        );
        assert_eq!(flow.state(), &OpenState::NeedsPassword { rejected: true });
        flow.submit_password(zeroize::Zeroizing::new("right".to_owned()));
        let info = pl_render::geom::PdfInfo { pages: vec![] };
        assert_eq!(
            flow.on_info(Ok(info.clone())),
            vec![OpenCmd::Describe { info: Some(info) }]
        );
        assert_eq!(flow.state(), &OpenState::Ready);
    }

    #[test]
    fn stored_states_become_errors_and_an_unlaid_epub_waits() {
        for (state, id) in [
            (DocState::NewerFormat, "newerFormat"),
            (DocState::Quarantined, "unreadable"),
            (DocState::Incomplete, "incomplete"),
            (DocState::Archived, "archived"),
            (DocState::DownloadFailed, "downloadFailed"),
        ] {
            let (flow, cmds) = OpenFlow::start(&state, FileType::Notebook, &[], None);
            assert_eq!(flow.state(), &OpenState::Error(id));
            assert!(cmds.is_empty());
        }
        let (flow, _) = OpenFlow::start(
            &DocState::Ready,
            FileType::Epub,
            &[
                file(&format!("{DOC}.content"), true),
                file(&format!("{DOC}.epub"), true),
            ],
            None,
        );
        assert_eq!(flow.state(), &OpenState::EpubPending);
        assert_eq!(message_text("newerFormat"), "Update Paperline to view");
        assert_eq!(
            message_text("epubPending"),
            "Open this book on your tablet once so it can lay out the pages"
        );
    }

    #[test]
    fn a_failed_download_retries() {
        let files = [file(&format!("{DOC}.content"), false)];
        let (mut flow, _) =
            OpenFlow::start(&DocState::MetadataOnly, FileType::Notebook, &files, None);
        flow.on_payload_failed(false);
        assert_eq!(flow.state(), &OpenState::Error("downloadFailed"));
        assert!(matches!(
            flow.retry(&files)[0],
            OpenCmd::FetchPayload { .. }
        ));
        let (mut locked, _) =
            OpenFlow::start(&DocState::MetadataOnly, FileType::Notebook, &files, None);
        locked.on_payload_failed(true);
        assert_eq!(
            locked.state(),
            &OpenState::Error("keyringLocked"),
            "an unreadable keyring is named, not a generic download failure"
        );
        assert!(!message_text("keyringLocked").is_empty());
        assert!(matches!(
            locked.retry(&files)[0],
            OpenCmd::FetchPayload { .. }
        ));
    }

    #[test]
    fn the_store_is_kept_only_while_it_is_the_same_accounts() {
        use pl_store::paths::{AccountKey, Paths};
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::for_tests(root.path());
        let mine = paths.account_dir(&AccountKey::derive("https://sync.example.test", "reader"));
        let other = paths.account_dir(&AccountKey::derive("https://sync.example.test", "writer"));
        assert!(store_still_ours(&mine, Some(&mine), true));
        assert!(
            !store_still_ours(&mine, Some(&mine), false),
            "on_store(None): unpaired, drop the handle"
        );
        assert!(
            !store_still_ours(&mine, Some(&other), true),
            "another account's store"
        );
        assert!(
            !store_still_ours(&mine, None, true),
            "no account paths any more"
        );
    }

    // CA57: a filmstrip thumbnail that waited for its document's payload or Info gets a new URL once it arrives.
    #[test]
    fn a_page_thumbnail_is_requested_again_once_its_document_stopped_waiting() {
        use crate::logic::thumbs::{ThumbRetry, ThumbWait};
        let doc = pl_format::ids::DocId(uuid::Uuid::from_u128(1));
        let page = PageId(uuid::Uuid::from_u128(2));
        let mut retry = ThumbRetry::default();
        let before = page_thumb_url(&doc, &page, retry.revision(&doc));
        assert!(
            before.starts_with("image://thumb/") && before.ends_with("/256"),
            "{before}"
        );
        retry.wait(doc, ThumbWait::Payload, 0);
        assert!(retry.payload_ready(&doc));
        let after = page_thumb_url(&doc, &page, retry.revision(&doc));
        assert_eq!(
            after,
            format!("{before}/1"),
            "a new URL makes QML request the thumbnail again"
        );
    }

    // --- Beyond the brief's tests: the builders' values, the edge rows of the open table and the
    // additive API (status texts, layer toggles, the serial job queue). ---

    fn note_desc(template: Option<&str>) -> PageDescriptor {
        PageDescriptor {
            doc: pl_render::geom::DocKey(1),
            page: page(),
            number: 1,
            geometry: pl_render::geom::PageGeometry::note(
                pl_render::geom::NOTE_W,
                pl_render::geom::NOTE_H,
            ),
            rm: Some(Hash::of(b"rm")),
            template: template.map(str::to_owned),
            background: pl_render::geom::Background::None,
        }
    }

    fn pdf_desc() -> PageDescriptor {
        PageDescriptor {
            number: 3,
            geometry: pl_render::geom::PageGeometry::pdf_backed(
                2,
                &pl_render::geom::PdfPageBox {
                    crop_w_pt: 612.0,
                    crop_h_pt: 792.0,
                    rotate: 0,
                },
            ),
            template: None,
            ..note_desc(None)
        }
    }

    #[test]
    fn needs_lists_only_the_needed_files_that_are_not_cached() {
        let files = [
            file(&format!("{DOC}.content"), true),
            file(&format!("{DOC}.metadata"), false),
            file(&format!("{DOC}.pdf"), false),
            file(&rm(), false),
            file(
                &format!("{DOC}/{}.rm", PageId(uuid::Uuid::from_u128(8)).0),
                false,
            ),
        ];
        let needs = needs(&DocState::MetadataOnly, &files, Some(page())).unwrap();
        assert_eq!(
            needs.missing,
            vec![format!("{DOC}.pdf"), rm()],
            "the .metadata and the other pages are not needed to open"
        );
        assert_eq!(
            needs.content,
            Some(Hash::of(format!("{DOC}.content").as_bytes()))
        );
        assert_eq!(needs.first_page_rm, Some(Hash::of(rm().as_bytes())));
        assert_eq!(
            super::needs(&DocState::Ready, &[file(&rm(), true)], Some(page())),
            Err("unreadable"),
            "no .content"
        );
        assert_eq!(
            super::needs(&DocState::Archived, &files, None),
            Err("archived")
        );
    }

    #[test]
    fn the_open_table_edges() {
        let content = file(&format!("{DOC}.content"), true);
        // A PDF document without its PDF cannot be shown.
        let (flow, cmds) = OpenFlow::start(
            &DocState::Ready,
            FileType::Pdf,
            std::slice::from_ref(&content),
            None,
        );
        assert_eq!(flow.state(), &OpenState::Error("unreadable"));
        assert!(cmds.is_empty());
        // Retry only follows a failed download.
        let (mut ready, _) = OpenFlow::start(
            &DocState::Ready,
            FileType::Notebook,
            std::slice::from_ref(&content),
            None,
        );
        assert!(ready.retry(std::slice::from_ref(&content)).is_empty());
        assert!(
            ready
                .on_info(Ok(pl_render::geom::PdfInfo { pages: vec![] }))
                .is_empty(),
            "a late Info for a ready document changes nothing"
        );
        assert_eq!(ready.state(), &OpenState::Ready);
        // A success that arrives after a refusal (an earlier attempt's answer) still opens.
        let pdf = [content.clone(), file(&format!("{DOC}.pdf"), true)];
        let (mut flow, _) = OpenFlow::start(&DocState::Ready, FileType::Pdf, &pdf, None);
        flow.on_info(Err(RenderError::Password));
        assert_eq!(flow.state(), &OpenState::NeedsPassword { rejected: false });
        assert!(
            flow.on_info(Err(RenderError::Password)).is_empty(),
            "a second refusal while waiting for the user changes nothing"
        );
        assert_eq!(
            flow.on_info(Ok(pl_render::geom::PdfInfo { pages: vec![] })),
            vec![OpenCmd::Describe {
                info: Some(pl_render::geom::PdfInfo { pages: vec![] })
            }]
        );
        assert_eq!(flow.state(), &OpenState::Ready);
        // Another Info error is "unreadable".
        let (mut broken, _) = OpenFlow::start(&DocState::Ready, FileType::Pdf, &pdf, None);
        broken.on_info(Err(RenderError::MuPdf("synthetic".into())));
        assert_eq!(broken.state(), &OpenState::Error("unreadable"));
        // A password is ignored unless one was asked for.
        assert!(
            broken
                .submit_password(zeroize::Zeroizing::new("x".to_owned()))
                .is_empty()
        );
    }

    #[test]
    fn a_download_that_leaves_a_needed_file_missing_is_asked_again_twice_then_fails() {
        let missing = [file(&format!("{DOC}.content"), true), file(&rm(), false)];
        let (mut flow, _) = OpenFlow::start(
            &DocState::MetadataOnly,
            FileType::Notebook,
            &missing,
            Some(page()),
        );
        for _ in 0..2 {
            assert!(matches!(
                flow.on_payload_ready(&missing)[..],
                [OpenCmd::FetchPayload { .. }]
            ));
            assert_eq!(flow.state(), &OpenState::Downloading { done: 0, total: 1 });
        }
        assert!(flow.on_payload_ready(&missing).is_empty());
        assert_eq!(flow.state(), &OpenState::Error("downloadFailed"));
        assert!(
            matches!(flow.retry(&missing)[..], [OpenCmd::FetchPayload { .. }]),
            "a retry starts counting again"
        );
    }

    #[test]
    fn debug_output_never_shows_the_password() {
        let cmd = OpenCmd::OpenPdf {
            path_hash: Hash::of(b"pdf"),
            password: Some(zeroize::Zeroizing::new("hunter-secret".to_owned())),
        };
        assert!(!format!("{cmd:?}").contains("hunter-secret"));
        let pool = PoolCmd::Open {
            path: std::path::PathBuf::from("/srv/private/blob"),
            password: Some(zeroize::Zeroizing::new("hunter-secret".to_owned())),
        };
        let shown = format!("{pool:?}");
        assert!(
            !shown.contains("hunter-secret") && !shown.contains("private"),
            "{shown}"
        );
    }

    #[test]
    fn the_keyring_text_is_the_one_e2_and_e4_show() {
        // CA57 (controller ruling, E10 resume): the same text as Gates.session("keyringLocked").
        assert_eq!(
            message_text("keyringLocked"),
            "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now."
        );
        assert_eq!(message_text("nonsense"), "");
    }

    #[test]
    fn status_and_scanning_texts_fill_in_the_counts() {
        let mut view = SessionView {
            state: "ready",
            message: "searching",
            find_scanning: Some((3, 9)),
            ..SessionView::default()
        };
        assert_eq!(status_text(&view), "Searching page 3 of 9");
        assert_eq!(scanning_text(&view), "Searching page 3 of 9");
        view.find_scanning = None;
        assert_eq!(status_text(&view), "");
        assert_eq!(scanning_text(&view), "");
        view.message = "downloadFailed";
        assert_eq!(status_text(&view), "Download failed");
    }

    #[test]
    fn page_info_gives_the_page_tab_values() {
        let info = page_info(&pdf_desc(), &["work".to_owned(), "ideas".to_owned()], true);
        let get = |key: &str| {
            info.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("number"), Some("3"));
        assert_eq!(get("kind"), Some("pdf"));
        assert_eq!(get("pdfPage"), Some("3"), "1-based");
        assert_eq!(get("size"), Some("1921 × 2486"), "US letter in page units");
        assert_eq!(get("sizeMm"), Some("215.9 × 279.4 mm"));
        assert_eq!(get("templateHidden"), Some("true"));
        assert_eq!(get("tags"), Some("work, ideas"));
        let note = page_info(&note_desc(Some("P Lines medium")), &[], false);
        let get = |key: &str| {
            note.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("kind"), Some("note"));
        assert_eq!(get("pdfPage"), None, "PDF-backed pages only");
        assert_eq!(get("template"), Some("P Lines medium"));
        assert_eq!(get("size"), Some("1404 × 1872"));
        assert_eq!(get("sizeMm"), Some("157.8 × 210.4 mm"));
        assert_eq!(
            get("pageId"),
            Some(page().0.hyphenated().to_string().as_str())
        );
    }

    #[test]
    fn doc_info_gives_the_info_tab_values_with_bounded_outside_strings() {
        let long_title = "T".repeat(5000);
        let authors: Vec<String> = (0..100).map(|i| format!("\"Author {i}\"")).collect();
        let content = Content::parse(
            format!(
                r#"{{"fileType":"epub","formatVersion":2,"documentMetadata":{{"title":"{long_title}","authors":[{}]}},"cPages":{{"pages":[]}}}}"#,
                authors.join(",")
            )
            .as_bytes(),
        )
        .unwrap();
        let mut row = DocRow {
            id: DocId(uuid::Uuid::from_u128(1)),
            index_hash: Hash::of(b"index"),
            name: pl_format::ids::DocName::new("A book"),
            parent: Parent::Root,
            kind: DocKind::Document,
            file_type: FileType::Epub,
            pinned: false,
            deleted: false,
            page_count: 40,
            size_bytes: 4096,
            created_ms: Some(1),
            modified_ms: None,
            last_opened_ms: Some(3),
            tags: vec!["a".to_owned(), "b".to_owned()],
            page_tags: vec![],
            state: DocState::Archived,
            is_new: false,
            retry: None,
        };
        let info = doc_info(&row, Some(&content), true);
        let get = |info: &[(&str, String)], key: &str| {
            info.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
        };
        let keys: Vec<&str> = info.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "name",
                "type",
                "pages",
                "sizeBytes",
                "created",
                "modified",
                "lastOpened",
                "tags",
                "title",
                "authors",
                "approximateTextLayout",
                "formatNote",
                "archived",
                "formatVersion"
            ]
        );
        assert_eq!(get(&info, "type").as_deref(), Some("EPUB"));
        assert_eq!(get(&info, "modified").as_deref(), Some(""), "unknown");
        assert_eq!(get(&info, "tags").as_deref(), Some("a, b"));
        assert_eq!(get(&info, "title").map(|t| t.chars().count()), Some(1024));
        assert_eq!(
            get(&info, "authors").map(|a| a.split(", ").count()),
            Some(64)
        );
        assert_eq!(get(&info, "approximateTextLayout").as_deref(), Some("true"));
        assert_eq!(get(&info, "archived").as_deref(), Some("true"));
        assert_eq!(get(&info, "formatVersion").as_deref(), Some("2"));
        assert_eq!(get(&info, "formatNote").as_deref(), Some(""));
        row.state = DocState::NewerFormat;
        assert_eq!(
            get(&doc_info(&row, None, false), "formatNote").as_deref(),
            Some("newerFormat")
        );
    }

    #[test]
    fn layer_rows_follow_the_panel_order_and_only_toggleable_rows_flip_bits() {
        let mut desc = pdf_desc();
        desc.template = Some("Blank".to_owned());
        let layers = [("Layer 1".to_owned(), true), ("Layer 2".to_owned(), false)];
        let rows = layer_rows(&desc, &layers, true, true, HIDE_HIGHLIGHTS);
        let kinds: Vec<&str> = rows.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            ["layer", "layer", "text", "highlights", "template", "pdf"]
        );
        assert_eq!(rows[1].name, "Layer 2");
        assert!(
            !rows[1].visible && !rows[1].toggleable,
            "open decision #8 (a)"
        );
        assert!(rows[2].visible && rows[2].toggleable);
        assert!(!rows[3].visible, "HIDE_HIGHLIGHTS");
        assert!(
            rows[5].visible && !rows[5].toggleable,
            "the PDF page stays in M1"
        );
        assert_eq!(toggle_layer(&rows, 2, false, 0), Some(HIDE_TEXT));
        assert_eq!(
            toggle_layer(&rows, 3, true, HIDE_HIGHLIGHTS | HIDE_TEXT),
            Some(HIDE_TEXT)
        );
        assert_eq!(toggle_layer(&rows, 4, false, 0), Some(HIDE_TEMPLATE));
        assert_eq!(toggle_layer(&rows, 0, false, 0), None, "an ink layer");
        assert_eq!(toggle_layer(&rows, 5, false, 0), None, "the PDF page");
        assert_eq!(toggle_layer(&rows, 6, false, 0), None);
        assert_eq!(toggle_layer(&rows, -1, false, 0), None);
        let plain = layer_rows(&note_desc(Some("")), &[], false, false, 0);
        assert!(
            plain.is_empty(),
            "no text, highlights, template name or PDF"
        );
    }

    #[test]
    fn methods_references_resolve_only_for_a_uuid_and_p() {
        let uuid = "0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f";
        let hash = Hash::of(b"template");
        let lookup = |id: &str| (id == uuid).then_some(hash);
        let with = |name: &str| resolve_methods(&note_desc(Some(name)), lookup);
        assert_eq!(with(&format!("{uuid}:p")), Some(hash));
        assert_eq!(with(uuid), None, "no :p");
        assert_eq!(with("P Lines medium"), None);
        assert_eq!(with(&format!("{uuid}:p:p")), None);
        assert_eq!(with(&format!("x{uuid}:p")), None);
        assert_eq!(resolve_methods(&note_desc(None), lookup), None);
    }

    #[test]
    fn serial_jobs_run_in_submission_order_and_survive_a_panicking_job() {
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        );
        let jobs = SerialJobs::new(Arc::clone(&pool));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (done_tx, done) = crossbeam_channel::bounded(1);
        for i in 0..200_u32 {
            let seen = Arc::clone(&seen);
            jobs.submit(Box::new(move || {
                assert_ne!(i, 77, "a job that panics");
                seen.lock().unwrap().push(i);
            }));
        }
        jobs.submit(Box::new(move || {
            let _ = done_tx.send(());
        }));
        done.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let expected: Vec<u32> = (0..200).filter(|i| *i != 77).collect();
        assert_eq!(*seen.lock().unwrap(), expected);
    }
}
