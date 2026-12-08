// SPDX-License-Identifier: AGPL-3.0-or-later
//! The behaviour behind `DocumentSession` (Task E10): the open flow (spec VIEW-02, VIEW-11-13, §8.7,
//! §13.1), the page and document info of the inspector (§4.4.5), the layer rows (VIEW-07, VIEW-08)
//! and the Methods-template lookup (CA24).
use pl_format::ids::{DocId, Hash, PageId};
use pl_format::json::{Content, FileType};
use pl_render::error::RenderError;
use pl_render::geom::{PageDescriptor, PdfInfo};
use pl_store::catalogue::{DocRow, DocState, FileRow};
use pl_store::paths::AccountPaths;
use zeroize::Zeroizing;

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
        todo!("E10 step 2")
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

/// The files `files` (a document's rows) hold for opening it at `first_page`; `Err(message id)`
/// for a row state that cannot be opened, or a document without a `.content`.
pub fn needs(
    row_state: &DocState,
    files: &[FileRow],
    first_page: Option<PageId>,
) -> Result<Needs, &'static str> {
    let _ = (row_state, files, first_page);
    todo!("E10 step 2")
}

/// The open state machine (one per session).
pub struct OpenFlow {
    state: OpenState,
}

impl OpenFlow {
    /// Starts opening a document in row state `state`.
    pub fn start(
        state: &DocState,
        file_type: FileType,
        files: &[FileRow],
        first_page: Option<PageId>,
    ) -> (OpenFlow, Vec<OpenCmd>) {
        let _ = (state, file_type, files, first_page);
        todo!("E10 step 2")
    }

    /// The payload download finished.
    pub fn on_payload_ready(&mut self, files: &[FileRow]) -> Vec<OpenCmd> {
        let _ = files;
        todo!("E10 step 2")
    }

    /// The payload download failed (`keyring_unreadable`: the sync notice was `KeyringUnreadable`).
    pub fn on_payload_failed(&mut self, keyring_unreadable: bool) -> Vec<OpenCmd> {
        let _ = keyring_unreadable;
        todo!("E10 step 2")
    }

    /// The PDF's Info answered.
    pub fn on_info(&mut self, info: Result<PdfInfo, RenderError>) -> Vec<OpenCmd> {
        let _ = info;
        todo!("E10 step 2")
    }

    /// The render pool reported that the PDF needs a password.
    pub fn on_needs_password(&mut self) -> Vec<OpenCmd> {
        todo!("E10 step 2")
    }

    /// The user gave a password.
    pub fn submit_password(&mut self, password: Zeroizing<String>) -> Vec<OpenCmd> {
        let _ = password;
        todo!("E10 step 2")
    }

    /// Retries a failed download.
    pub fn retry(&mut self, files: &[FileRow]) -> Vec<OpenCmd> {
        let _ = files;
        todo!("E10 step 2")
    }

    /// Where it stands.
    pub fn state(&self) -> &OpenState {
        &self.state
    }
}

/// The English text of a session message id (`""` for an unknown id).
pub fn message_text(id: &str) -> &'static str {
    let _ = id;
    todo!("E10 step 2")
}

/// The thumbnail URL of page `page` of `doc` with the document's thumbnail revision (CA57).
pub fn page_thumb_url(doc: &DocId, page: &PageId, rev: u32) -> String {
    let _ = (doc, page, rev);
    todo!("E10 step 2")
}

/// The Page tab's values (§4.4.5).
pub fn page_info(
    desc: &PageDescriptor,
    tags: &[String],
    template_hidden: bool,
) -> Vec<(&'static str, String)> {
    let _ = (desc, tags, template_hidden);
    todo!("E10 step 2")
}

/// The Info tab's values (§4.4.5).
pub fn doc_info(
    row: &DocRow,
    content: Option<&Content>,
    has_typed_text: bool,
) -> Vec<(&'static str, String)> {
    let _ = (row, content, has_typed_text);
    todo!("E10 step 2")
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

/// The Layers panel of page `desc` (VIEW-07).
pub fn layer_rows(
    desc: &PageDescriptor,
    layers: &[(String, bool)],
    has_text: bool,
    has_highlights: bool,
    hidden: u8,
) -> Vec<LayerRow> {
    let _ = (desc, layers, has_text, has_highlights, hidden);
    todo!("E10 step 2")
}

/// The `.template` blob of a page whose template is a Methods reference (`<uuid>:p`).
pub fn resolve_methods(
    desc: &PageDescriptor,
    template_doc: impl Fn(&str) -> Option<Hash>,
) -> Option<Hash> {
    let _ = (desc, template_doc);
    todo!("E10 step 2")
}

/// Whether a session or an export may keep its `StoreHandle`: the store is there and still the
/// account it was opened for (B6).
pub fn store_still_ours(
    captured: &AccountPaths,
    now: Option<&AccountPaths>,
    store_present: bool,
) -> bool {
    let _ = (captured, now, store_present);
    todo!("E10 step 2")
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
}
