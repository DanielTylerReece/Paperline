// SPDX-License-Identifier: AGPL-3.0-or-later
//! C++-facing core functions: start and stop, window persistence (E10 uses them from
//! `windows.cpp`), the font directory, and the test seams.
use std::time::Duration;

use crate::app_core::{self, Core, CoreConfig, seams};
use crate::logic::SettingsAccess;

#[cxx_qt::bridge]
mod ffi {
    /// What `main.cpp` passes to `core_start`.
    #[namespace = "paperline::bridge"]
    struct CoreStartConfig {
        /// Empty: the real XDG directories; else a root for the XDG directories (tests, `--smoke`).
        root: String,
        /// The bundled fonts directory.
        font_dir: String,
    }

    /// Transport counts for the scenario driver's `result.json` (index CA34; F2c fills the seam).
    #[namespace = "paperline::bridge"]
    struct TransportCountsPod {
        get: u64,
        post_token: u64,
        ws_upgrade: u64,
        other: u64,
    }

    /// What `core_start` returns.
    #[namespace = "paperline::bridge"]
    struct CoreStartResult {
        ok: bool,
        /// Why it failed (error kind only).
        message: String,
        /// Documents to reopen (spec §13.2 step 3), when "Reopen windows" is on.
        reopen: Vec<String>,
    }

    #[namespace = "paperline::bridge"]
    extern "Rust" {
        fn core_start(cfg: &CoreStartConfig) -> CoreStartResult;
        fn core_shutdown();
        fn core_window_geometry(doc_id: &str) -> String;
        fn core_set_window_geometry(doc_id: &str, geometry: &str);
        #[allow(clippy::ptr_arg)]
        fn core_set_open_documents(doc_ids: &Vec<String>);
        fn core_font_dir() -> String;
        fn seam_enabled() -> bool;
        fn seam_library(seed: u64, notebooks: u32, pdfs: u32, epubs: u32, folders: u32) -> bool;
        fn seam_sync_status(json: &str) -> bool;
        fn seam_device(json: &str) -> bool;
        fn seam_settings(json: &str) -> bool;
        fn seam_canvas(json: &str) -> bool;
        fn seam_pairing(json: &str) -> bool;
        fn seam_session_state(doc_id: &str, json: &str) -> bool;
        fn seam_forget_window(doc_id: &str) -> bool;
        fn seam_session(doc_id: &str) -> u64;
        fn seam_encrypted_pdf() -> String;
        /// Export (Task E15): installs a library of three documents as the account's store: the
        /// protected PDF, the typed-text notebook and a plain three-page notebook; their ids, joined
        /// by commas, `""` on failure or without the seams.
        fn seam_export_library() -> String;
        fn seam_device_id() -> String;
        fn seam_transport_counts() -> TransportCountsPod;
        fn seam_account_id() -> String;
        /// Export (Task E15): queues a one-paragraph Body block for the export layout; a handle for
        /// `seam_export_layout_answered`, 0 without the seams.
        fn seam_export_layout_request(paragraph_text: &str) -> u64;
        /// Export (Task E15): whether the layout of the block behind `handle` has arrived.
        fn seam_export_layout_answered(handle: u64) -> bool;
        /// Export (Task E15): whether that layout arrived and said it left text out.
        fn seam_export_layout_truncated(handle: u64) -> bool;
    }
}

use ffi::{CoreStartConfig, CoreStartResult};

/// The settings key of the documents open at exit (CR-E1-11).
pub(crate) const OPEN_DOCUMENTS: &str = "ui.open_documents";

/// A document id in its one text form, lowercase and hyphenated as `uuid::Uuid` displays it (the
/// form every `DocId` takes), so one document never gets two `window.<id>.*` settings keys.
fn is_doc_id(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|id| id.hyphenated().to_string() == s)
}

fn reopen_list(core: &Core) -> Vec<String> {
    if core.settings.get_bool("ui.reopen_windows") == Some(false) {
        return Vec::new();
    }
    core.settings
        .get_str(OPEN_DOCUMENTS)
        .unwrap_or_default()
        .split(',')
        .filter(|s| is_doc_id(s))
        .map(str::to_owned)
        .collect()
}

fn core_start(cfg: &CoreStartConfig) -> CoreStartResult {
    if let Some(core) = app_core::current() {
        return CoreStartResult {
            ok: true,
            message: String::new(),
            reopen: reopen_list(&core),
        };
    }
    let root: Option<std::path::PathBuf> = (!cfg.root.is_empty()).then(|| cfg.root.clone().into());
    let config = CoreConfig {
        memory_keyring: root.is_some(),
        root,
        font_dir: cfg.font_dir.clone().into(),
    };
    match Core::start(config) {
        Ok(core) => {
            let reopen = reopen_list(&core);
            pl_render::export::resume();
            app_core::install(core);
            CoreStartResult {
                ok: true,
                message: String::new(),
                reopen,
            }
        }
        Err(error) => CoreStartResult {
            ok: false,
            message: error.kind(),
            reopen: Vec::new(),
        },
    }
}

pub(crate) fn core_shutdown() {
    if let Some(core) = app_core::take() {
        core.shutdown(Duration::from_millis(500));
        // An export that still draws goes on until the process ends: its files go now (E15).
        pl_render::export::abandon();
    }
}

fn core_window_geometry(doc_id: &str) -> String {
    let Some(core) = app_core::current() else {
        return String::new();
    };
    if !is_doc_id(doc_id) {
        return String::new();
    }
    core.settings
        .get_str(&format!("window.{doc_id}.geometry"))
        .unwrap_or_default()
}

fn core_set_window_geometry(doc_id: &str, geometry: &str) {
    if let Some(core) = app_core::current()
        && is_doc_id(doc_id)
    {
        core.settings
            .set_str(&format!("window.{doc_id}.geometry"), geometry);
    }
}

#[allow(clippy::ptr_arg)]
fn core_set_open_documents(doc_ids: &Vec<String>) {
    if let Some(core) = app_core::current() {
        let list: Vec<&str> = doc_ids
            .iter()
            .map(String::as_str)
            .filter(|s| is_doc_id(s))
            .collect();
        core.settings.set_str(OPEN_DOCUMENTS, &list.join(","));
    }
}

fn core_font_dir() -> String {
    app_core::current()
        .map(|c| c.font_dir.display().to_string())
        .unwrap_or_default()
}

fn seam_enabled() -> bool {
    cfg!(feature = "test-seams")
}

#[cfg(feature = "test-seams")]
fn seam_library(seed: u64, notebooks: u32, pdfs: u32, epubs: u32, folders: u32) -> bool {
    let Some(core) = app_core::current() else {
        return false;
    };
    let shape = pl_format::fixtures::LibraryShape {
        notebooks,
        pdfs,
        epubs,
        folders,
    };
    match seams::install_library(&core, seed, shape) {
        Ok(()) => true,
        Err(step) => {
            eprintln!("seam_library failed at: {step}");
            false
        }
    }
}

#[cfg(not(feature = "test-seams"))]
fn seam_library(_seed: u64, _notebooks: u32, _pdfs: u32, _epubs: u32, _folders: u32) -> bool {
    false
}

fn seam_sync_status(json: &str) -> bool {
    seams::set_override(seams::Which::Sync, json)
}

fn seam_device(json: &str) -> bool {
    seams::set_override(seams::Which::Device, json)
}

fn seam_settings(json: &str) -> bool {
    seams::set_override(seams::Which::Settings, json)
}

fn seam_canvas(json: &str) -> bool {
    seams::set_override(seams::Which::Canvas, json)
}

fn seam_pairing(json: &str) -> bool {
    seams::set_override(seams::Which::Pairing, json)
}

/// Overrides the `DocumentSession` view of document `doc_id` with a JSON object (CR-E14-2); `""` clears it. `false`
/// without the seams, for an id that is not a document id, for text that is not a JSON object, or when too many
/// documents are overridden.
fn seam_session_state(doc_id: &str, json: &str) -> bool {
    if !cfg!(feature = "test-seams") {
        return false;
    }
    let Ok(id) = uuid::Uuid::parse_str(doc_id) else {
        return false;
    };
    let doc = id.hyphenated().to_string();
    if json.is_empty() {
        return seams::set_session_override(&doc, None);
    }
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(value @ serde_json::Value::Object(_)) => seams::set_session_override(&doc, Some(value)),
        _ => false,
    }
}

/// Forgets the saved window state of document `doc_id` (its geometry and panel states, E10's
/// `window.<id>.*` keys): each holds `""`, which `WindowManager` and `DocumentSession` read as
/// never saved. Test seams only: a QML test leaves the windows it opened as it found them. Waits
/// for the settings queue to drain first (a full queue drops an update) and checks the result.
/// `false` without the seams, for an id that is not a document id, or when the settings did not
/// answer in time (2 s per wait) or do not hold `""`.
#[cfg(feature = "test-seams")]
fn seam_forget_window(doc_id: &str) -> bool {
    const KEYS: [&str; 3] = ["geometry", "tray", "inspector"];
    let Some(core) = app_core::current() else {
        return false;
    };
    if !is_doc_id(doc_id) || !core.settings.barrier(Duration::from_secs(2)) {
        return false;
    }
    for what in KEYS {
        core.settings
            .set_str(&format!("window.{doc_id}.{what}"), "");
    }
    core.settings.barrier(Duration::from_secs(2))
        && KEYS.iter().all(|what| {
            core.settings
                .get_str(&format!("window.{doc_id}.{what}"))
                .unwrap_or_default()
                .is_empty()
        })
}

#[cfg(not(feature = "test-seams"))]
fn seam_forget_window(_doc_id: &str) -> bool {
    false
}

#[cfg(feature = "test-seams")]
fn seam_session(doc_id: &str) -> u64 {
    let Some(core) = app_core::current() else {
        return 0;
    };
    seams::install_session(&core, doc_id).unwrap_or_else(|step| {
        eprintln!("seam_session failed at: {step}");
        0
    })
}

#[cfg(not(feature = "test-seams"))]
fn seam_session(_doc_id: &str) -> u64 {
    0
}

/// Installs a library of one password-protected PDF (`seams::ENCRYPTED_PDF`, password
/// `seams::SEAM_PDF_PASSWORD`) as the account's store; its document id, `""` on failure. Neither
/// the id nor the password is logged.
#[cfg(feature = "test-seams")]
fn seam_encrypted_pdf() -> String {
    let Some(core) = app_core::current() else {
        return String::new();
    };
    seams::install_encrypted_pdf(&core).unwrap_or_else(|step| {
        eprintln!("seam_encrypted_pdf failed at: {step}");
        String::new()
    })
}

#[cfg(not(feature = "test-seams"))]
fn seam_encrypted_pdf() -> String {
    String::new()
}

#[cfg(feature = "test-seams")]
fn seam_export_library() -> String {
    let Some(core) = app_core::current() else {
        return String::new();
    };
    seams::install_export_library(&core).map_or_else(
        |step| {
            eprintln!("seam_export_library failed at: {step}");
            String::new()
        },
        |ids| ids.join(","),
    )
}

#[cfg(not(feature = "test-seams"))]
fn seam_export_library() -> String {
    String::new()
}

// Reserved for the scenario driver (index CA34): Task F2c fills these three for test-seams builds. Until then,
// and always without the feature, they return "" and zeros.
fn seam_device_id() -> String {
    String::new()
}

fn seam_transport_counts() -> ffi::TransportCountsPod {
    ffi::TransportCountsPod {
        get: 0,
        post_token: 0,
        ws_upgrade: 0,
        other: 0,
    }
}

fn seam_account_id() -> String {
    String::new()
}

/// The export layout requests the seams made (Task E15): handle -> the reply channel and, once the
/// reply came, whether it was truncated. At most `MAX_SEAM_EXPORT` (the oldest handle dropped first).
#[cfg(feature = "test-seams")]
type SeamExports = std::collections::BTreeMap<
    u64,
    (
        crossbeam_channel::Receiver<crate::logic::export::Layout>,
        Option<bool>,
    ),
>;

#[cfg(feature = "test-seams")]
static SEAM_EXPORT: std::sync::Mutex<(u64, SeamExports)> =
    std::sync::Mutex::new((0, std::collections::BTreeMap::new()));

#[cfg(feature = "test-seams")]
const MAX_SEAM_EXPORT: usize = 64;

/// Queues `paragraph_text` as one Body paragraph for the export layout (`logic::export::layout_queue`,
/// read by `ExportLayoutPump`) and returns a handle (never 0) for `seam_export_layout_answered`.
#[cfg(feature = "test-seams")]
fn seam_export_layout_request(paragraph_text: &str) -> u64 {
    use crate::logic::textstyle::{Block, DEFAULT_WIDTH, ParagraphBlock, StyleCode};
    let block = Block {
        x: -DEFAULT_WIDTH / 2.0,
        y: 234.0,
        width: DEFAULT_WIDTH,
        content_hash: paragraph_text.len() as u64,
        paragraphs: vec![ParagraphBlock {
            code: StyleCode::Body,
            level: 0,
            checked: false,
            runs: vec![(paragraph_text.to_owned(), false, false)],
        }],
        anchors: Vec::new(),
        truncated: false,
    };
    let reply = crate::logic::export::layout_queue().request(block);
    let mut seams = SEAM_EXPORT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    seams.0 += 1;
    let handle = seams.0;
    seams.1.insert(handle, (reply, None));
    while seams.1.len() > MAX_SEAM_EXPORT {
        seams.1.pop_first();
    }
    handle
}

#[cfg(not(feature = "test-seams"))]
fn seam_export_layout_request(_paragraph_text: &str) -> u64 {
    0
}

/// The layout of the block behind `handle`: `None` until it arrives (and for an unknown handle),
/// then whether it left text out.
#[cfg(feature = "test-seams")]
fn seam_export_layout(handle: u64) -> Option<bool> {
    let mut seams = SEAM_EXPORT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (reply, truncated) = seams.1.get_mut(&handle)?;
    if truncated.is_none() {
        *truncated = reply.try_recv().ok().map(|layout| layout.truncated);
    }
    *truncated
}

#[cfg(not(feature = "test-seams"))]
fn seam_export_layout(_handle: u64) -> Option<bool> {
    None
}

/// Whether the layout of the block behind `handle` arrived (false for an unknown handle).
fn seam_export_layout_answered(handle: u64) -> bool {
    seam_export_layout(handle).is_some()
}

/// Whether the layout of the block behind `handle` arrived and left text out.
fn seam_export_layout_truncated(handle: u64) -> bool {
    seam_export_layout(handle) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Contract C0's vector document id.
    const DOC_TEST: &str = "11111111-2222-4333-8444-555555555555";

    fn core(root: &std::path::Path) -> Arc<Core> {
        Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
            memory_keyring: true,
        })
        .unwrap()
    }

    #[test]
    fn a_doc_id_is_a_uuid_and_nothing_else() {
        assert!(is_doc_id(DOC_TEST));
        for bad in [
            "../x",
            "",
            "a,b",
            // Other forms uuid parses: simple, braced, URN, upper case.
            "11111111222243338444555555555555",
            "{11111111-2222-4333-8444-555555555555}",
            "urn:uuid:11111111-2222-4333-8444-555555555555",
            "AAAAAAAA-2222-4333-8444-555555555555",
        ] {
            assert!(!is_doc_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_failed_start_reports_only_the_kind_and_installs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // A data root that is a regular file: the core cannot start there.
        let file = dir.path().join("private-data-root");
        std::fs::write(&file, b"not a directory").unwrap();
        let started = core_start(&CoreStartConfig {
            root: file.display().to_string(),
            font_dir: "/nonexistent-paperline-fonts".to_owned(),
        });
        assert!(!started.ok);
        assert_eq!(started.message, "io: AlreadyExists");
        assert!(
            !started.message.contains("private-data-root") && !started.message.contains('/'),
            "no path in {:?}",
            started.message
        );
        assert!(started.reopen.is_empty());
        assert!(app_core::current().is_none(), "nothing installed");
    }

    #[test]
    fn reopen_lists_the_saved_documents_unless_the_setting_is_off() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        assert!(
            reopen_list(&core).is_empty(),
            "nothing saved: nothing to reopen"
        );
        core.settings
            .set_str(OPEN_DOCUMENTS, &format!("{DOC_TEST},junk"));
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert_eq!(
            reopen_list(&core),
            vec![DOC_TEST.to_owned()],
            "only document ids"
        );
        core.settings.set_bool("ui.reopen_windows", false);
        assert!(core.settings.barrier(Duration::from_secs(2)));
        assert!(
            reopen_list(&core).is_empty(),
            "\"Reopen windows\" off: nothing"
        );
        core.shutdown(Duration::from_millis(500));
    }
}
