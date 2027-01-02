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
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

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
const MAX_LAYER_ROWS: usize = 64;
/// Characters kept of a layer label.
const MAX_LABEL_CHARS: usize = 256;
/// Characters kept of a name, title or author shown in the inspector.
const MAX_TEXT_CHARS: usize = 1024;
/// EPUB authors listed.
const MAX_AUTHORS: usize = 64;
/// Hit geometry kept across a document (PDF quads and typed-text hits): past it hits are still
/// counted, but their geometry is dropped and the find says there are more matches than shown.
const MAX_HITS_TOTAL: usize = 10_000;
/// Typed text is searched only on pages whose `.rm` is at most this large...
const MAX_TEXT_SCAN_RM_BYTES: usize = 16 << 20;
/// ...and whose typed text has at most this many characters (pl-render's per-page text cap).
const MAX_TEXT_SCAN_CHARS: usize = 262_144;
/// Tags listed for a document or a page, and characters kept of each (and of a template name).
const MAX_TAGS: usize = 64;
/// See [`MAX_TAGS`].
const MAX_TAG_CHARS: usize = 256;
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
        "notPaired" => {
            "Paperline isn't paired with a server yet. Pair it in Settings to open documents."
        }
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

/// The first [`MAX_TAGS`] tags, each cut to [`MAX_TAG_CHARS`] characters, comma-separated.
fn tag_list(tags: &[String]) -> String {
    tags.iter()
        .take(MAX_TAGS)
        .map(|t| bounded(t, MAX_TAG_CHARS))
        .collect::<Vec<_>>()
        .join(", ")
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
    out.push((
        "template",
        desc.template
            .as_deref()
            .map(|t| bounded(t, MAX_TAG_CHARS))
            .unwrap_or_default(),
    ));
    out.push(("templateHidden", flag(template_hidden)));
    out.push((
        "size",
        format!("{:.0} × {:.0}", geometry.width, geometry.height),
    ));
    out.push((
        "sizeMm",
        format!("{:.1} × {:.1} mm", mm(geometry.width), mm(geometry.height)),
    ));
    out.push(("tags", tag_list(tags)));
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
        ("tags", tag_list(&row.tags)),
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
    /// `layer`, `more`, `text`, `highlights`, `template` or `pdf`.
    pub kind: &'static str,
    /// The layer's name (ink layers only).
    pub name: String,
    /// Shown.
    pub visible: bool,
    /// Whether `setLayerVisible` changes it.
    pub toggleable: bool,
    /// `more` only: how many ink layers of the page are not listed (past [`MAX_LAYER_ROWS`]);
    /// 0 for every other row.
    pub count: u32,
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
            count: 0,
        })
        .collect();
    let toggle = |kind: &'static str, bit: u8| LayerRow {
        kind,
        name: String::new(),
        visible: hidden & bit == 0,
        toggleable: true,
        count: 0,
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
            count: 0,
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
    /// Write the local open record (LIB-16: never sent to the server) with
    /// `StoreHandle::record_local_open`, in a call of its own, then call
    /// [`SessionDriver::on_open_recorded`]: the write waits on the catalogue's writer, so neither
    /// the call that made the document ready nor the driver itself does.
    RecordOpen(LocalOpen),
}

/// The local open record a [`DriverCmd::RecordOpen`] asks for: the session's own catalogue (the
/// account it was opened for, B6) and what to write in it.
#[derive(Debug, Clone)]
pub struct LocalOpen {
    /// The session's catalogue.
    pub store: StoreHandle,
    /// The document opened.
    pub doc: DocId,
    /// The page shown (0-based).
    pub page: u32,
    /// When, in milliseconds since the Unix epoch.
    pub at_ms: i64,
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
/// The info maps and the layer rows are shared (`Arc`): the driver rebuilds them only when what
/// they show changes, so sending a view after every driver call copies none of them, and the GUI
/// compares them by pointer. No `Debug`: it holds names.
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
    /// More matches than shown: a page had more than were kept, or the document passed the
    /// total kept across it.
    pub find_truncated: bool,
    /// The current hit: its page (0-based) and its place among that page's hits (0-based), which
    /// is the index of its quad in `find_quads()` or of its typed-text hit in `find_text_hits()`
    /// for that page (E14: the canvas scrolls to it; past what was kept it draws nothing).
    pub find_hit: Option<(u32, u32)>,
    /// Changes with every new find and every `find_next`/`find_prev`, a move to the same hit (the
    /// only one) included, so the canvas shows the hit again even when the hit is the one it showed
    /// last (a new query whose first hit sits where the old one's did); 0 without a find.
    pub find_moves: u32,
    /// A page of the document has typed text (sticky once a parsed page had some).
    pub has_typed_text: bool,
    /// `page_info` of the current page.
    pub page_info: Arc<Vec<(&'static str, String)>>,
    /// `doc_info`.
    pub doc_info: Arc<Vec<(&'static str, String)>>,
    /// `layer_rows` of the current page.
    pub layers: Arc<Vec<LayerRow>>,
    /// The current page's typed text as plain text ([`page_text`]): the canvas's text alternative (spec §4.11).
    pub page_text: String,
}

/// What a parsed page tells the Layers panel.
#[derive(Default)]
struct PageFacts {
    layers: Vec<(String, bool)>,
    /// Ink layers past [`MAX_LAYER_ROWS`], not listed.
    more_layers: u32,
    has_text: bool,
    has_highlights: bool,
    /// [`page_text`] of the page.
    text: String,
}

/// One typed-text page scanned for a needle.
#[derive(Default)]
struct TextScan {
    hits: Vec<TextHit>,
    truncated: bool,
    has_text: bool,
    newer: bool,
}

/// One find in progress or done. Hits arrive per page; past [`MAX_HITS_TOTAL`] kept hits they
/// are still counted, but their geometry is dropped (`dropped`, shown as "more matches than
/// shown").
struct FindRun {
    needle: String,
    state: FindState,
    quads: HashMap<u32, Vec<Quad>>,
    text_hits: HashMap<u32, Vec<TextHit>>,
    /// Hit geometry kept so far (quads and typed-text hits).
    kept: usize,
    dropped: bool,
    /// Typed-text pages asked for and not scanned yet (at most `MAX_IN_FLIGHT`).
    text_queue: VecDeque<u32>,
    /// A `ScanText` was handed out and has not run yet.
    scan_pending: bool,
    published_quads: Arc<HashMap<u32, Vec<Quad>>>,
    published_text: Arc<HashMap<u32, Vec<TextHit>>>,
    /// The scan ended and the hit maps moved into the published ones (no copy).
    finished: bool,
    /// `SessionView::find_moves`: one more than the run before's at the start, one more per
    /// `find_next`/`find_prev`.
    moves: u32,
    /// Hits arrived on a page within `NEAR_PAGES` of the current one since the last publication.
    near_dirty: bool,
}

/// One open document: the open flow, the page descriptions, the current page's info and layers
/// and the find. Every call may block on pl-store and parse blobs: callers run it on a pool, one
/// call at a time ([`SerialJobs`]), never on the GUI thread. Work that belongs to the CPU pool
/// (the page descriptions, typed-text scans) is handed to it with `spawn` and awaited without
/// running anything else on the calling thread (never `install`, which runs other work while it
/// waits); never call a driver from a thread of its own CPU pool.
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
    /// The last `FindRun::moves` (kept when a find closes), so a new run starts past it.
    moves_seen: u32,
    /// `RecordOpen` was handed out (once per session).
    record_asked: bool,
    /// The current page's info and layer rows, and the document's info, rebuilt only when what
    /// they show changes.
    page_info: Arc<Vec<(&'static str, String)>>,
    layers: Arc<Vec<LayerRow>>,
    doc_info: Arc<Vec<(&'static str, String)>>,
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

/// The longest text alternative of a page (characters): what a screen reader is given for the canvas.
pub const MAX_PAGE_TEXT_CHARS: usize = 2_000;

/// The canvas's text alternative (Task E16, spec §4.11 "page number, typed text, and transcription when present"): the
/// page's typed text as plain text, each paragraph's runs joined, paragraphs separated by `\n` (list and checkbox
/// markers are left out: they are styles, not text), at most [`MAX_PAGE_TEXT_CHARS`] characters, cut on a character
/// boundary. `""` for a page without typed text.
pub fn page_text(view: &TextView<'_>) -> String {
    join_paragraphs(
        view.paragraphs
            .iter()
            .map(|p| p.runs.iter().map(pl_format::rm::scene::TextRun::text)),
    )
}

/// Joins paragraphs of runs as [`page_text`] does: each paragraph's runs concatenated, paragraphs joined with `\n`,
/// stopping at [`MAX_PAGE_TEXT_CHARS`] characters (on a character boundary). Reads no more than it keeps, so a page of
/// any length costs at most the cap.
pub(crate) fn join_paragraphs<'a, P: Iterator<Item = &'a str>>(
    paragraphs: impl Iterator<Item = P>,
) -> String {
    let mut out = String::new();
    let mut left = MAX_PAGE_TEXT_CHARS;
    for (i, runs) in paragraphs.enumerate() {
        if left == 0 {
            break;
        }
        if i > 0 {
            out.push('\n');
            left -= 1;
        }
        for run in runs {
            if left == 0 {
                break;
            }
            // The byte length of the first `left` characters (all of the run when it is shorter).
            let end = run.char_indices().nth(left).map_or(run.len(), |(at, _)| at);
            let taken = &run[..end];
            left -= taken.chars().count();
            out.push_str(taken);
        }
    }
    out
}

/// The characters of typed text, counting stops past `limit`.
fn text_chars(text: &TextView<'_>, limit: usize) -> usize {
    let mut total = 0usize;
    for run in text.paragraphs.iter().flat_map(|p| p.runs.iter()) {
        total = total.saturating_add(run.text().chars().count());
        if total > limit {
            break;
        }
    }
    total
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
/// At most [`MAX_LAYER_ROWS`] layers of at most [`MAX_LABEL_CHARS`] characters each, and how many
/// more there are.
fn page_facts(blobs: &BlobCache, rm: Hash) -> Option<(PageFacts, bool)> {
    let bytes = blobs.get(&rm).ok()??;
    let file = RmFile::parse(&bytes).ok()?;
    let newer = file.is_newer_than_catalogue();
    let Ok(scene) = file.scene() else {
        return Some((PageFacts::default(), newer));
    };
    let all = scene.layers();
    let facts = PageFacts {
        layers: all
            .iter()
            .take(MAX_LAYER_ROWS)
            .map(|l| (bounded(l.label, MAX_LABEL_CHARS), l.visible))
            .collect(),
        more_layers: u32::try_from(all.len().saturating_sub(MAX_LAYER_ROWS)).unwrap_or(u32::MAX),
        has_text: scene.text().is_some_and(text_present),
        has_highlights: scene.layers().iter().any(|l| has_glyph(&l.items)),
        text: scene.text().map(page_text).unwrap_or_default(),
    };
    Some((facts, newer))
}

/// The hits of `needle` in a page's typed text, at most [`MAX_HITS_PER_PAGE`] (`typed_text_hits`
/// stops there, so no more are ever built). A page whose `.rm` is over [`MAX_TEXT_SCAN_RM_BYTES`],
/// or whose typed text is over [`MAX_TEXT_SCAN_CHARS`], is not searched and reports `truncated`.
fn scan_text_page(blobs: &BlobCache, rm: Option<Hash>, needle: &str) -> TextScan {
    let Some(bytes) = rm.and_then(|h| blobs.get(&h).ok().flatten()) else {
        return TextScan::default();
    };
    if bytes.len() > MAX_TEXT_SCAN_RM_BYTES {
        return TextScan {
            truncated: true,
            ..TextScan::default()
        };
    }
    let Ok(file) = RmFile::parse(&bytes) else {
        return TextScan::default();
    };
    let newer = file.is_newer_than_catalogue();
    let Ok(scene) = file.scene() else {
        return TextScan {
            newer,
            ..TextScan::default()
        };
    };
    let Some(text) = scene.text() else {
        return TextScan {
            newer,
            ..TextScan::default()
        };
    };
    let has_text = text_present(text);
    if text_chars(text, MAX_TEXT_SCAN_CHARS) > MAX_TEXT_SCAN_CHARS {
        return TextScan {
            truncated: true,
            has_text,
            newer,
            ..TextScan::default()
        };
    }
    let (hits, truncated) = typed_text_hits(text, needle, MAX_HITS_PER_PAGE);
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

/// Answers of jobs sent to another pool, one slot per job, waited for with a mutex and a
/// condition variable. Unlike a channel, whose receiver registers a waker when it blocks, waiting
/// allocates nothing, so what a call allocates does not depend on whether the answers came before
/// the wait (exact DHAT counts). A job the pool drops, or one that panics, answers `None`: its
/// [`Reply`] is dropped unsent.
struct Gather<T> {
    /// The slots and how many have answered.
    slots: Mutex<(Vec<Option<T>>, usize)>,
    ready: Condvar,
}

impl<T> Gather<T> {
    fn new(n: usize) -> Arc<Gather<T>> {
        Arc::new(Gather {
            slots: Mutex::new(((0..n).map(|_| None).collect(), 0)),
            ready: Condvar::new(),
        })
    }

    /// The reply of slot `index`.
    fn reply(self: &Arc<Self>, index: usize) -> Reply<T> {
        Reply {
            gather: Arc::clone(self),
            index,
            value: None,
        }
    }

    /// Blocks until every slot answered (a plain wait: nothing else runs on this thread).
    fn wait(&self) -> Vec<Option<T>> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        while slots.1 < slots.0.len() {
            slots = self
                .ready
                .wait(slots)
                .unwrap_or_else(PoisonError::into_inner);
        }
        std::mem::take(&mut slots.0)
    }
}

/// One job's answer to a [`Gather`]; dropping it unsent answers `None`.
struct Reply<T> {
    gather: Arc<Gather<T>>,
    index: usize,
    value: Option<T>,
}

impl<T> Reply<T> {
    fn send(mut self, value: T) {
        self.value = Some(value);
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        let mut slots = self
            .gather
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.0.get_mut(self.index) {
            *slot = self.value.take();
        }
        slots.1 += 1;
        drop(slots);
        self.gather.ready.notify_all();
    }
}

/// Runs `job` on `cpu` and waits for its answer without running anything else on this thread (a
/// plain blocking wait, never `install`). On a thread of `cpu` itself it runs inline. `None` when
/// the job panicked or the pool dropped it.
fn on_cpu<T: Send + 'static>(
    cpu: &rayon::ThreadPool,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if cpu.current_thread_index().is_some() {
        return std::panic::catch_unwind(AssertUnwindSafe(job)).ok();
    }
    let gather = Gather::new(1);
    let reply = gather.reply(0);
    cpu.spawn(move || {
        if let Ok(value) = std::panic::catch_unwind(AssertUnwindSafe(job)) {
            reply.send(value);
        }
    });
    gather.wait().pop().flatten()
}

/// Keeps `items` for `page` within the total of [`MAX_HITS_TOTAL`]: what does not fit is
/// dropped and recorded.
fn keep_hits<T>(
    map: &mut HashMap<u32, Vec<T>>,
    page: u32,
    mut items: Vec<T>,
    kept: &mut usize,
    dropped: &mut bool,
) {
    let room = MAX_HITS_TOTAL.saturating_sub(*kept);
    if items.len() > room {
        items.truncate(room);
        *dropped = true;
    }
    if !items.is_empty() {
        *kept += items.len();
        map.insert(page, items);
    }
}

/// The entries of `map` for the pages within `NEAR_PAGES` of `current` (at most five pages).
fn near<T: Clone>(map: &HashMap<u32, Vec<T>>, current: u32) -> HashMap<u32, Vec<T>> {
    (current.saturating_sub(NEAR_PAGES)..=current.saturating_add(NEAR_PAGES))
        .filter_map(|p| map.get(&p).map(|v| (p, v.clone())))
        .collect()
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
            moves_seen: 0,
            record_asked: false,
            page_info: Arc::default(),
            layers: Arc::default(),
            doc_info: Arc::default(),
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
        self.refresh_doc_info();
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
                OpenCmd::Describe { info } => {
                    self.describe(info);
                    if self.failure.is_none() && !self.record_asked {
                        self.record_asked = true;
                        out.push(DriverCmd::RecordOpen(LocalOpen {
                            store: self.store.clone(),
                            doc: self.doc,
                            page: self.current,
                            at_ms: wall_ms(),
                        }));
                    }
                }
            }
        }
        out
    }

    /// Describes the pages (on the CPU pool), resolves Methods templates and loads the first page.
    fn describe(&mut self, info: Option<PdfInfo>) {
        if !self.load_content() {
            self.failure = Some("unreadable");
            return;
        }
        let Some(content) = self.content.take() else {
            self.failure = Some("unreadable");
            return;
        };
        let files: Vec<(String, Hash)> = self
            .files
            .iter()
            .map(|f| (f.name.clone(), f.hash))
            .collect();
        let key = self.key;
        let described = on_cpu(&self.cpu, move || {
            let refs: Vec<FileRef<'_>> = files
                .iter()
                .map(|(name, hash)| FileRef { name, hash: *hash })
                .collect();
            let pages = describe_job(key, &content, &refs, info.as_ref());
            (pages, content, info)
        });
        let Some((mut pages, content, info)) = described else {
            tracing::warn!("a document's pages could not be described");
            self.failure = Some("unreadable");
            return;
        };
        self.content = Some(content);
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

    /// Parses the current page's `.rm` for its layers, typed text and highlights, and rebuilds the
    /// page's info and layer rows.
    fn load_page(&mut self) {
        let rm = self
            .pages
            .get(self.current as usize)
            .and_then(|desc| desc.rm);
        let (facts, newer) = rm
            .and_then(|hash| page_facts(&self.blobs, hash))
            .unwrap_or_default();
        let doc_changed = (facts.has_text && !self.has_typed_text) || (newer && !self.newer_page);
        self.has_typed_text |= facts.has_text;
        self.newer_page |= newer;
        self.facts = facts;
        self.refresh_page_view();
        if doc_changed {
            self.refresh_doc_info();
        }
    }

    /// Rebuilds the current page's info and layer rows (a page change, new `HIDE_*` bits).
    fn refresh_page_view(&mut self) {
        let Some(desc) = self.pages.get(self.current as usize) else {
            self.page_info = Arc::default();
            self.layers = Arc::default();
            return;
        };
        let tags: Vec<String> = self
            .row
            .iter()
            .flat_map(|r| r.page_tags.iter())
            .filter(|(page, _)| *page == desc.page)
            .take(MAX_TAGS)
            .map(|(_, tag)| tag.clone())
            .collect();
        self.page_info = Arc::new(page_info(desc, &tags, self.hidden & HIDE_TEMPLATE != 0));
        let mut rows = layer_rows(
            desc,
            &self.facts.layers,
            self.facts.has_text,
            self.facts.has_highlights,
            self.hidden,
        );
        // The cue that the page has more ink layers than are listed, right after them.
        if self.facts.more_layers > 0 {
            rows.insert(
                self.facts.layers.len(),
                LayerRow {
                    kind: "more",
                    name: String::new(),
                    visible: true,
                    toggleable: false,
                    count: self.facts.more_layers,
                },
            );
        }
        self.layers = Arc::new(rows);
    }

    /// Rebuilds the document's info (open, the local record, typed text or a newer page found).
    fn refresh_doc_info(&mut self) {
        let Some(row) = self.row.as_ref() else {
            return;
        };
        let mut info = doc_info(row, self.content.as_ref(), self.has_typed_text);
        if self.newer_page {
            for (key, value) in &mut info {
                if *key == "formatNote" {
                    "newerFormat".clone_into(value);
                }
            }
        }
        self.doc_info = Arc::new(info);
    }

    /// The local open record a `DriverCmd::RecordOpen` asked for was written: the row is read
    /// again, so the Info tab's last-opened time is the local record. Writes nothing.
    pub fn on_open_recorded(&mut self) {
        if let Some(row) = find_row(&self.store.snapshot(), &self.doc) {
            self.row = Some(row);
            self.refresh_doc_info();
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
            // Only an answer for a page still in flight (not a late duplicate after a re-send).
            if !run.state.in_flight(*doc_page) {
                continue;
            }
            cmds.extend(
                run.state
                    .on_hits(*doc_page, hits, truncated || over, epoch, &sources),
            );
            if hits > 0 {
                keep_hits(
                    &mut run.quads,
                    *doc_page,
                    quads.clone(),
                    &mut run.kept,
                    &mut run.dropped,
                );
                run.near_dirty |= doc_page.abs_diff(current) <= NEAR_PAGES;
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
        self.refresh_doc_info();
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

    /// Starts a find (`page_only`: the current page alone); replaces any earlier one. The needle is
    /// cut to [`MAX_NEEDLE_CHARS`] characters.
    pub fn find(&mut self, needle: &str, page_only: bool) -> Vec<DriverCmd> {
        self.find = None;
        if !self.ready() {
            return Vec::new();
        }
        let needle: String = needle.chars().take(MAX_NEEDLE_CHARS).collect();
        self.finds += 1;
        // A new run moves the hit too: its first hit can sit where the last run's current hit did.
        self.moves_seen = self.moves_seen.wrapping_add(1);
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
            kept: 0,
            dropped: false,
            text_queue: VecDeque::new(),
            scan_pending: false,
            published_quads: Arc::clone(&self.no_quads),
            published_text: Arc::clone(&self.no_text),
            finished: false,
            near_dirty: false,
            moves: self.moves_seen,
        });
        let out = self.find_cmds(cmds);
        self.publish_find(false);
        out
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
    /// the CPU pool (`spawn` and a blocking receive: nothing else runs on this thread meanwhile);
    /// `ScanText` again while pages are left.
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
        let gather = Gather::new(batch.len());
        for (index, &(_, rm)) in batch.iter().enumerate() {
            let (reply, blobs, needle) = (
                gather.reply(index),
                Arc::clone(&self.blobs),
                run.needle.clone(),
            );
            let job = move || {
                let scan = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    scan_text_page(&blobs, rm, &needle)
                }))
                .unwrap_or_default();
                reply.send(scan);
            };
            if self.cpu.current_thread_index().is_some() {
                job();
            } else {
                self.cpu.spawn(job);
            }
        }
        // In batch order, whatever order the answers came in. A job the pool dropped answers
        // nothing: its page counts as scanned, with no hits.
        let scans: Vec<(u32, TextScan)> = gather
            .wait()
            .into_iter()
            .zip(&batch)
            .map(|(scan, &(page, _))| (page, scan.unwrap_or_default()))
            .collect();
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
                keep_hits(
                    &mut run.text_hits,
                    page,
                    scan.hits,
                    &mut run.kept,
                    &mut run.dropped,
                );
                run.near_dirty |= page.abs_diff(current) <= NEAR_PAGES;
            }
        }
        let doc_changed = (has_text && !self.has_typed_text) || (newer && !self.newer_page);
        self.has_typed_text |= has_text;
        self.newer_page |= newer;
        if doc_changed {
            self.refresh_doc_info();
        }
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

    /// While a find scans: the page being searched (1-based) and the page count. The shell's
    /// re-send interval stops once this is `None`.
    pub fn find_scanning(&self) -> Option<(u32, u32)> {
        self.find.as_ref().and_then(|f| f.state.scanning())
    }

    /// Makes the hits found so far visible without copying the whole maps: while the scan runs,
    /// the pages within `NEAR_PAGES` of the current one (when hits land there, or the page
    /// changed); once it ends, the maps themselves move into the published ones.
    fn publish_find(&mut self, page_changed: bool) {
        let current = self.current;
        let Some(run) = self.find.as_mut() else {
            return;
        };
        if run.finished {
            return;
        }
        if run.state.scanning().is_none() {
            run.published_quads = Arc::new(std::mem::take(&mut run.quads));
            run.published_text = Arc::new(std::mem::take(&mut run.text_hits));
            run.finished = true;
            run.near_dirty = false;
        } else if run.near_dirty || page_changed {
            run.published_quads = Arc::new(near(&run.quads, current));
            run.published_text = Arc::new(near(&run.text_hits, current));
            run.near_dirty = false;
        }
    }

    /// Moves to the next hit and shows its page.
    pub fn find_next(&mut self) -> Option<u32> {
        let run = self.find.as_mut()?;
        let page = run.state.next()?;
        run.moves = run.moves.wrapping_add(1);
        self.moves_seen = run.moves;
        self.go_to_page(page);
        Some(page)
    }

    /// Moves to the previous hit and shows its page.
    pub fn find_prev(&mut self) -> Option<u32> {
        let run = self.find.as_mut()?;
        let page = run.state.prev()?;
        run.moves = run.moves.wrapping_add(1);
        self.moves_seen = run.moves;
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
        if self.hidden != hidden {
            self.hidden = hidden;
            self.refresh_page_view();
        }
    }

    /// What `DocumentSession` shows now. Cheap: the info maps and the layer rows are shared.
    pub fn view(&self) -> SessionView {
        let state = match (self.failure, &self.flow) {
            (Some(id), _) => OpenState::Error(id),
            (None, Some(flow)) => flow.state().clone(),
            (None, None) => OpenState::Loading,
        };
        let scanning = self.find_scanning();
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
            find_truncated: self
                .find
                .as_ref()
                .is_some_and(|f| f.state.truncated() || f.dropped),
            find_hit: self.find.as_ref().and_then(|f| f.state.current()),
            find_moves: self.find.as_ref().map_or(0, |f| f.moves),
            has_typed_text: self.has_typed_text,
            page_info: Arc::clone(&self.page_info),
            doc_info: Arc::clone(&self.doc_info),
            layers: Arc::clone(&self.layers),
            page_text: self.facts.text.clone(),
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

    /// The password the document was last opened with (VIEW-11: held for the session only): an
    /// export of the open document uses it instead of asking again (CR-E15-2, Task E15). `None`
    /// for a document opened without one.
    pub fn password(&self) -> Option<Zeroizing<String>> {
        self.flow.as_ref().and_then(|f| f.password.clone())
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

/// Jobs one drain turn runs before it hands the pool back.
const SERIAL_BATCH: usize = 4;

/// Runs jobs on a rayon pool one at a time, in the order they were submitted: a session's driver
/// calls come from the GUI, the render router, the sync pump and the find timer, and a pool of two
/// threads would otherwise run two of them in either order. It never holds the pool: a drain turn
/// runs at most [`SERIAL_BATCH`] jobs, lets the pool run one other job between two of them
/// (`rayon::yield_now`, as the thumbnail drain does), and queues a new turn while jobs are left,
/// so a long typed-text find shares a 1-thread background pool with thumbnails and other
/// sessions. A job that panics is logged and the next one runs.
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

/// One drain turn: at most `SERIAL_BATCH` jobs, one other pool job between two of them, then a
/// new turn if jobs are left.
fn drain(shared: &Arc<SerialShared>) {
    for turn in 0..SERIAL_BATCH {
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
        if turn + 1 < SERIAL_BATCH {
            // No lock is held here: another job of the pool may run on this thread.
            let _ = rayon::yield_now();
        }
    }
    // Jobs may be left: let the pool run another job first, then take a new turn.
    let _ = rayon::yield_now();
    let mut queue = lock(&shared.queue);
    if queue.jobs.is_empty() {
        queue.running = false;
    } else {
        drop(queue);
        let next = Arc::clone(shared);
        shared.pool.spawn(move || drain(&next));
    }
}

/// Overlays the fields named in `json` on a session view (test seam, CR-E14-2: QML tests and the UI goldens show
/// every editor state of spec §4.4.7 this way; only `ffi_core::seam_session_state` installs one). Unknown fields,
/// values, keys and layer kinds are ignored, so the view only ever holds values the real session could produce; texts
/// and rows are bounded as the session bounds them ([`MAX_TEXT_CHARS`], [`MAX_LABEL_CHARS`], [`MAX_LAYER_ROWS`] rows
/// plus the "more layers" cue, `pageText` [`MAX_PAGE_TEXT_CHARS`]). `findIndex` 0 clears the current hit, `scanTotal`
/// 0 the scan.
pub fn apply_session_override(view: &mut SessionView, json: &serde_json::Value) {
    use serde_json::Value;
    const STATES: [&str; 6] = [
        "loading",
        "downloading",
        "needsPassword",
        "epubPending",
        "ready",
        "error",
    ];
    const MESSAGES: [&str; 11] = [
        "",
        "newerFormat",
        "unreadable",
        "incomplete",
        "archived",
        "downloadFailed",
        "epubPending",
        "passwordRejected",
        "keyringLocked",
        "notPaired",
        "searching",
    ];
    const KINDS: [&str; 6] = ["layer", "more", "text", "highlights", "template", "pdf"];
    const PAGE_KEYS: [&str; 9] = [
        "number",
        "pageId",
        "kind",
        "pdfPage",
        "template",
        "templateHidden",
        "size",
        "sizeMm",
        "tags",
    ];
    const DOC_KEYS: [&str; 14] = [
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
        "formatVersion",
    ];
    fn pick(list: &[&'static str], s: &str) -> Option<&'static str> {
        list.iter().copied().find(|k| *k == s)
    }
    let Some(fields) = json.as_object() else {
        return;
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let number = |key: &str| {
        fields
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
    };
    let flag = |key: &str| fields.get(key).and_then(Value::as_bool);
    // The known keys of an object, in the session's order; every value cut to MAX_TEXT_CHARS.
    let pairs = |key: &str, keys: &[&'static str]| {
        fields.get(key).and_then(Value::as_object).map(|o| {
            keys.iter()
                .filter_map(|k| {
                    o.get(*k)
                        .and_then(Value::as_str)
                        .map(|s| (*k, bounded(s, MAX_TEXT_CHARS)))
                })
                .collect::<Vec<_>>()
        })
    };
    if let Some(s) = text("state").and_then(|s| pick(&STATES, s)) {
        view.state = s;
    }
    if let Some(s) = text("messageId").and_then(|s| pick(&MESSAGES, s)) {
        view.message = s;
    }
    if let Some(n) = number("pageCount") {
        view.page_count = n;
    }
    if let Some(n) = number("currentPage") {
        view.current_page = n;
    }
    if let (Some(done), Some(total)) = (number("downloadDone"), number("downloadTotal")) {
        view.download = (done, total);
    }
    if let Some(n) = number("findCount") {
        view.find_count = n;
    }
    if let Some(n) = number("findIndex") {
        view.find_index = (n > 0).then_some(n);
    }
    if let (Some(page), Some(total)) = (number("scanPage"), number("scanTotal")) {
        view.find_scanning = (total > 0).then_some((page, total));
    }
    if let Some(b) = flag("findTruncated") {
        view.find_truncated = b;
    }
    // A new find or a move to the same hit (the canvas shows the current hit again).
    if let Some(n) = number("findMoves") {
        view.find_moves = n;
    }
    if let Some(b) = flag("hasTypedText") {
        view.has_typed_text = b;
    }
    // The canvas's text alternative (E16), cut as `page_text` cuts it.
    if let Some(s) = text("pageText") {
        view.page_text = join_paragraphs(std::iter::once(std::iter::once(s)));
    }
    if let Some(p) = pairs("pageInfo", &PAGE_KEYS) {
        view.page_info = Arc::new(p);
    }
    if let Some(d) = pairs("docInfo", &DOC_KEYS) {
        view.doc_info = Arc::new(d);
    }
    if let Some(rows) = fields.get("layers").and_then(Value::as_array) {
        // As many rows as the session lists: MAX_LAYER_ROWS layers, the "more layers" cue and the four
        // view rows (typed text, highlights, template, PDF page).
        let rows = rows
            .iter()
            .filter_map(|r| {
                let kind = pick(&KINDS, r.get("kind")?.as_str()?)?;
                Some(LayerRow {
                    kind,
                    name: bounded(
                        r.get("name").and_then(Value::as_str).unwrap_or(""),
                        MAX_LABEL_CHARS,
                    ),
                    visible: r.get("visible").and_then(Value::as_bool).unwrap_or(true),
                    toggleable: r
                        .get("toggleable")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    count: if kind == "more" {
                        r.get("count")
                            .and_then(Value::as_u64)
                            .and_then(|n| u32::try_from(n).ok())
                            .unwrap_or(0)
                    } else {
                        0
                    },
                })
            })
            .take(MAX_LAYER_ROWS + 5)
            .collect();
        view.layers = Arc::new(rows);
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
    fn the_not_paired_text_is_the_one_gates_shows() {
        // Controller ruling (E10 fix round 2): the same text as Gates.session("notPaired").
        assert_eq!(
            message_text("notPaired"),
            "Paperline isn't paired with a server yet. Pair it in Settings to open documents."
        );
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

    // --- Fix round 1: every Info limit with a positive control. ---

    #[test]
    fn gathered_answers_keep_their_order_and_a_dropped_or_failed_job_answers_none() {
        let gather = Gather::new(3);
        let (first, second, third) = (gather.reply(0), gather.reply(1), gather.reply(2));
        std::thread::spawn(move || third.send(3)).join().unwrap();
        // A job the pool dropped without running it.
        drop(second);
        let late = std::thread::spawn(move || first.send(1));
        assert_eq!(gather.wait(), vec![Some(1), None, Some(3)]);
        late.join().unwrap();
        let cpu = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        assert_eq!(on_cpu(&cpu, || 7), Some(7));
        assert_eq!(on_cpu(&cpu, || -> u8 { panic!("a failing job") }), None);
        // On a thread of the pool itself: inline.
        assert_eq!(cpu.install(|| on_cpu(&cpu, || 8)), Some(8));
    }

    #[test]
    fn info_fields_are_bounded_and_values_at_the_limit_are_kept_whole() {
        let over: Vec<String> = (0..100)
            .map(|i| format!("{i:03}{}", "t".repeat(300)))
            .collect();
        let exact: Vec<String> = (0..64)
            .map(|i| format!("{i:03}{}", "e".repeat(253)))
            .collect();
        let get = |info: &[(&str, String)], key: &str| {
            info.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        // Page tab: the template name and the page tags.
        let info = page_info(&note_desc(Some(&"m".repeat(300))), &over, false);
        assert_eq!(get(&info, "template").chars().count(), 256);
        let tags = get(&info, "tags");
        assert_eq!(tags.split(", ").count(), 64);
        assert!(tags.split(", ").all(|t| t.chars().count() == 256));
        let info = page_info(&note_desc(Some(&"m".repeat(256))), &exact, false);
        assert_eq!(get(&info, "template"), "m".repeat(256), "kept whole");
        assert_eq!(get(&info, "tags"), exact.join(", "), "kept whole");
        // Info tab: document tags, title and authors.
        let mut row = DocRow {
            id: DocId(uuid::Uuid::from_u128(1)),
            index_hash: Hash::of(b"index"),
            name: pl_format::ids::DocName::new("n".repeat(1024)),
            parent: Parent::Root,
            kind: DocKind::Document,
            file_type: FileType::Notebook,
            pinned: false,
            deleted: false,
            page_count: 1,
            size_bytes: 1,
            created_ms: None,
            modified_ms: None,
            last_opened_ms: None,
            tags: over.clone(),
            page_tags: vec![],
            state: DocState::Ready,
            is_new: false,
            retry: None,
        };
        let info = doc_info(&row, None, false);
        assert_eq!(get(&info, "tags").split(", ").count(), 64);
        assert!(
            get(&info, "tags")
                .split(", ")
                .all(|t| t.chars().count() == 256)
        );
        assert_eq!(
            get(&info, "name"),
            "n".repeat(1024),
            "a 1,024-character name is kept whole"
        );
        row.tags = exact.clone();
        assert_eq!(get(&doc_info(&row, None, false), "tags"), exact.join(", "));
        let content = Content::parse(
            format!(
                r#"{{"fileType":"epub","documentMetadata":{{"title":"{}","authors":[{}]}},"cPages":{{"pages":[]}}}}"#,
                "t".repeat(1024),
                (0..64).map(|i| format!("\"Author {i}\"")).collect::<Vec<_>>().join(",")
            )
            .as_bytes(),
        )
        .unwrap();
        let info = doc_info(&row, Some(&content), false);
        assert_eq!(get(&info, "title"), "t".repeat(1024), "kept whole");
        assert_eq!(get(&info, "authors").split(", ").count(), 64, "kept whole");
    }

    #[test]
    fn bounded_cuts_at_the_limit_in_characters_and_keeps_shorter_text_whole() {
        assert_eq!(bounded(&"é".repeat(300), 256), "é".repeat(256));
        assert_eq!(bounded(&"é".repeat(256), 256), "é".repeat(256));
        assert_eq!(bounded("Layer 1", 256), "Layer 1");
    }

    #[test]
    fn a_session_override_sets_only_known_fields_and_values() {
        let mut v = SessionView::default();
        apply_session_override(
            &mut v,
            &serde_json::json!({
                "state": "downloading", "downloadDone": 1, "downloadTotal": 3, "messageId": "bogus",
                "findIndex": 2, "findCount": 4, "scanPage": 3, "scanTotal": 10,
                "docInfo": {"approximateTextLayout": "true", "unknownKey": "x"},
                "layers": [{"kind": "text", "name": "", "visible": false, "toggleable": true}, {"kind": "nonsense"}]
            }),
        );
        assert_eq!(v.state, "downloading");
        assert_eq!(v.download, (1, 3));
        assert_eq!(v.message, "", "unknown message ids are ignored");
        assert_eq!(
            (v.find_index, v.find_count, v.find_scanning),
            (Some(2), 4, Some((3, 10)))
        );
        assert_eq!(
            *v.doc_info,
            vec![("approximateTextLayout", "true".to_owned())],
            "unknown keys are dropped"
        );
        assert_eq!(v.layers.len(), 1, "unknown layer kinds are dropped");
        assert_eq!(
            (
                v.layers[0].kind,
                v.layers[0].visible,
                v.layers[0].toggleable
            ),
            ("text", false, true)
        );
        apply_session_override(&mut v, &serde_json::json!({"state": "nonsense"}));
        assert_eq!(v.state, "downloading", "unknown states are ignored");
        // Every message id the real session publishes is accepted, the keyring's and "not paired" included.
        for id in ["keyringLocked", "notPaired", "passwordRejected", ""] {
            apply_session_override(&mut v, &serde_json::json!({"messageId": id}));
            assert_eq!(v.message, id);
        }
        // A "more layers" row keeps its count; other rows carry none.
        apply_session_override(
            &mut v,
            &serde_json::json!({"layers": [{"kind": "more", "count": 3}, {"kind": "layer", "name": "Layer 1", "count": 9}]}),
        );
        assert_eq!(
            v.layers
                .iter()
                .map(|r| (r.kind, r.count))
                .collect::<Vec<_>>(),
            vec![("more", 3), ("layer", 0)]
        );
        // Not an object, or values of the wrong type: nothing changes.
        let before = (v.state, v.download, v.find_count);
        apply_session_override(&mut v, &serde_json::json!(["state", "ready"]));
        apply_session_override(
            &mut v,
            &serde_json::json!({"state": 3, "downloadDone": "1", "findCount": -1, "pageCount": 4_294_967_296_u64}),
        );
        assert_eq!((v.state, v.download, v.find_count), before);
        assert_eq!(v.page_count, 0, "a count past u32 is ignored");
        // findMoves is taken as it is.
        apply_session_override(&mut v, &serde_json::json!({"findMoves": 7}));
        assert_eq!(v.find_moves, 7);
        // findIndex 0 and scanTotal 0 clear the current hit and the scan.
        apply_session_override(
            &mut v,
            &serde_json::json!({"findIndex": 0, "scanPage": 1, "scanTotal": 0}),
        );
        assert_eq!((v.find_index, v.find_scanning), (None, None));
    }

    #[test]
    fn a_session_override_bounds_what_it_keeps() {
        let mut v = SessionView::default();
        let rows: Vec<serde_json::Value> = (0..1000)
            .map(
                |i| serde_json::json!({"kind": "layer", "name": format!("{i}{}", "n".repeat(600))}),
            )
            .collect();
        apply_session_override(
            &mut v,
            &serde_json::json!({
                "layers": rows,
                "docInfo": {"name": "d".repeat(5000)},
                "pageInfo": {"template": "t".repeat(5000)}
            }),
        );
        assert_eq!(
            v.layers.len(),
            MAX_LAYER_ROWS + 5,
            "as many rows as the real session lists: the layers, the cue and four view rows"
        );
        assert!(
            v.layers
                .iter()
                .all(|r| r.name.chars().count() <= MAX_LABEL_CHARS)
        );
        assert_eq!(v.doc_info[0].1.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(v.page_info[0].1.chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn page_text_joins_paragraphs_and_is_capped() {
        use pl_format::rm::file::RmFile;
        // `typed_text_page` (phase A: every paragraph style, inline bold and italic) is the typed-text generator.
        let rm = pl_format::fixtures::typed_text_page(31);
        let file = RmFile::parse(&rm).unwrap();
        let scene = file.scene().unwrap();
        let text = scene.text().unwrap();
        let expected = text
            .paragraphs
            .iter()
            .map(|p| p.runs.iter().map(|r| r.text()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !expected.is_empty() && expected.chars().count() < 2_000,
            "the fixture's text fits"
        );
        assert_eq!(page_text(text), expected);
        // Truncation, through the helper `page_text` uses: a `TextView` cannot be built with more text than a parsed
        // page holds (`SceneView::text` lends `&TextView`; `TextRun` has no public constructor).
        let long = "x".repeat(1_999) + "é" + "tail";
        let capped =
            join_paragraphs([[long.as_str()].into_iter(), ["more"].into_iter()].into_iter());
        assert_eq!(capped.chars().count(), 2_000);
        assert!(
            capped.ends_with('é'),
            "cut on a character boundary, never inside one"
        );
    }

    #[test]
    fn a_page_s_facts_carry_its_text_alternative_and_a_page_without_text_has_none() {
        // The driver fills `SessionView::page_text` from the facts of the page it shows (`load_page`).
        let root = tempfile::tempdir().unwrap();
        let blobs = BlobCache::open(root.path()).unwrap();
        let typed = pl_format::fixtures::typed_text_page(31);
        let blank = pl_format::fixtures::image_page(31);
        for rm in [&typed, &blank] {
            blobs.put_verified(&Hash::of(rm), rm).unwrap();
        }
        let (facts, _) = page_facts(&blobs, Hash::of(&typed)).unwrap();
        assert!(facts.has_text);
        assert!(
            facts
                .text
                .starts_with("Synthetic notebook\nSection\nSubsection\n"),
            "{}",
            facts.text
        );
        let (facts, _) = page_facts(&blobs, Hash::of(&blank)).unwrap();
        assert!(!facts.has_text);
        assert_eq!(facts.text, "");
    }

    #[test]
    fn a_session_override_sets_the_page_text_within_its_cap() {
        let mut v = SessionView::default();
        apply_session_override(
            &mut v,
            &serde_json::json!({ "pageText": "é".repeat(MAX_PAGE_TEXT_CHARS + 5) }),
        );
        assert_eq!(v.page_text.chars().count(), MAX_PAGE_TEXT_CHARS);
        apply_session_override(&mut v, &serde_json::json!({ "pageText": "Synthetic page" }));
        assert_eq!(v.page_text, "Synthetic page");
        apply_session_override(&mut v, &serde_json::json!({ "pageText": 3 }));
        assert_eq!(v.page_text, "Synthetic page", "not a string: ignored");
    }
}
