// SPDX-License-Identifier: AGPL-3.0-or-later
//! C++-facing core functions: start and stop, window persistence (E10 uses them from
//! `windows.cpp`), the font directory, the performance marks (F2a) and the test seams.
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

    /// The latest occurrence of a mark (`perf_last`).
    #[namespace = "paperline::bridge"]
    struct PerfLast {
        t_ns: u64,
        arg: i64,
        seen: bool,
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
        /// Performance marks (Task F2a): opens the PAPERLINE_PERF_MARKS sink once and records `main`; true when on.
        fn perf_init() -> bool;
        fn perf_enabled() -> bool;
        /// Records mark `mark` (a `logic::perf::Mark` code; an unknown code records nothing) with `arg`.
        fn perf_mark(mark: u8, arg: i64);
        fn perf_frame(window: u32, sync_ns: u32, gui_ns: u32, render_ns: u32);
        fn perf_last(mark: u8) -> PerfLast;
        /// Counts `count` records the caller dropped before they reached the sink (the next `dropped` line carries
        /// them).
        fn perf_count_dropped(count: u32);
        /// Writes everything queued within `timeout_ms` in total; false when marks are off, the writer did not answer
        /// in time, or it stopped on a write error (the file is incomplete).
        fn perf_flush(timeout_ms: u32) -> bool;
        /// Nanoseconds on the marks clock; 0 when marks are off.
        fn perf_now_ns() -> u64;
        fn seam_enabled() -> bool;
        fn seam_library(seed: u64, notebooks: u32, pdfs: u32, epubs: u32, folders: u32) -> bool;
        fn seam_sync_status(json: &str) -> bool;
        fn seam_device(json: &str) -> bool;
        fn seam_settings(json: &str) -> bool;
        fn seam_canvas(json: &str) -> bool;
        fn seam_pairing(json: &str) -> bool;
        fn seam_session_state(doc_id: &str, json: &str) -> bool;
        fn seam_forget_window(doc_id: &str) -> bool;
        /// G95: parks the settings actor until `seam_settle_settings`, so the changes queued after
        /// it wait as they do when the actor runs late; whether it is parked.
        fn seam_hold_settings() -> bool;
        /// G95: lets a parked settings actor go on, then waits until the settings hold every
        /// change queued before the call; whether they do.
        fn seam_settle_settings() -> bool;
        /// The folder the tablet's backups go to while `tablet.backup_dir` is not set (G39: QML
        /// tests put synthetic backups where the list looks); `""` without the seams or a core.
        fn seam_backup_root() -> String;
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
        /// Screen versus export (Task E16, spec §8.10, §15.6): page `page` (0-based) of session `session_id` drawn on
        /// the CPU as an export draws it, `width_px` wide, as RGBA8 rows (the height follows the page's aspect
        /// ratio). Empty on any error, for an approximated render, and without the seams.
        fn seam_render_page_cpu(session_id: u64, page: u32, width_px: u32) -> Vec<u8>;
        /// The mean SSIM (pl-render's golden measure, on luminance) of two RGBA8 rasters of `width × height`; −1 when
        /// either does not hold `width × height × 4` bytes.
        fn seam_ssim(a: &[u8], b: &[u8], width: u32, height: u32) -> f64;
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
            // F-CR4 (Task F2c): `seam_account_id` hears every Paired event of this core.
            #[cfg(feature = "test-seams")]
            seams::watch_account(&core);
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

fn perf_init() -> bool {
    app_core::perf::init()
}

fn perf_enabled() -> bool {
    app_core::perf::enabled()
}

fn perf_mark(mark: u8, arg: i64) {
    if let Some(m) = crate::logic::perf::Mark::from_code(mark) {
        app_core::perf::mark(m, arg);
    }
}

fn perf_frame(window: u32, sync_ns: u32, gui_ns: u32, render_ns: u32) {
    app_core::perf::frame(window, sync_ns, gui_ns, render_ns);
}

fn perf_count_dropped(count: u32) {
    app_core::perf::count_dropped(u64::from(count));
}

fn perf_last(mark: u8) -> ffi::PerfLast {
    match crate::logic::perf::Mark::from_code(mark).and_then(app_core::perf::last) {
        Some((t_ns, arg)) => ffi::PerfLast {
            t_ns,
            arg,
            seen: true,
        },
        None => ffi::PerfLast {
            t_ns: 0,
            arg: 0,
            seen: false,
        },
    }
}

fn perf_flush(timeout_ms: u32) -> bool {
    app_core::perf::flush(Duration::from_millis(u64::from(timeout_ms)))
}

fn perf_now_ns() -> u64 {
    app_core::perf::now_ns()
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
/// until the settings took what was written before, and checks the result.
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

/// The settings hold behind `seam_hold_settings` and `seam_settle_settings` (G95), over a slot the
/// caller passes, so its unit tests need no core and keep a slot of their own.
#[cfg(any(test, feature = "test-seams"))]
mod settings_hold {
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use crossbeam_channel::Sender;

    use crate::app_core::settings_actor::SettingsHandle;

    /// Longest the actor stays parked without a settle: a test that failed while holding it does
    /// not stall the settings of the tests after it for good.
    pub(super) const MAX: Duration = Duration::from_secs(10);
    /// Longest a hold waits for the actor to take it.
    const WITHIN: Duration = Duration::from_secs(2);
    /// Longest a settle waits for the settings to hold what was queued before it.
    const SETTLE: Duration = Duration::from_secs(5);

    /// The release of the hold a test took: dropping it lets the actor go on.
    pub(super) type Slot = Mutex<Option<Sender<()>>>;

    /// Parks the actor of `settings` (`SettingsHandle::hold`, at most `MAX`) and keeps the release
    /// in `slot`. `false` without settings, while `slot` keeps a release (until `settle`, also
    /// after `MAX` let the actor go), or when the actor did not take the hold within `WITHIN`.
    pub(super) fn hold(settings: Option<&SettingsHandle>, slot: &Slot) -> bool {
        let Some(settings) = settings else {
            return false;
        };
        let mut kept = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.is_some() {
            return false;
        }
        *kept = settings.hold(MAX, WITHIN);
        kept.is_some()
    }

    /// Drops the release kept in `slot`, so a parked actor goes on, then waits at most `SETTLE`
    /// until `settings` hold every change queued before the call (the barrier; saves nothing).
    /// `false` without settings, or when they did not answer in time.
    pub(super) fn settle(settings: Option<&SettingsHandle>, slot: &Slot) -> bool {
        // First, also without settings: a release left in `slot` would refuse every later hold.
        drop(slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        settings.is_some_and(|settings| settings.barrier(SETTLE))
    }
}

/// The release of the settings actor `seam_hold_settings` parked.
#[cfg(feature = "test-seams")]
static SETTINGS_HOLD: settings_hold::Slot = std::sync::Mutex::new(None);

/// Parks the settings actor inside a change until `seam_settle_settings` (or 10 s) and returns once
/// it is parked: every change queued before is in the settings, every change queued after waits. A
/// QML test makes with it the order a loaded machine produces when the actor runs behind the GUI
/// thread (G95). `false` without the seams or a core, after another hold until a settle, or when the
/// actor did not take the change within 2 s (it then goes on at once when it does).
#[cfg(feature = "test-seams")]
fn seam_hold_settings() -> bool {
    let core = app_core::current();
    settings_hold::hold(core.as_ref().map(|c| &c.settings), &SETTINGS_HOLD)
}

#[cfg(not(feature = "test-seams"))]
fn seam_hold_settings() -> bool {
    false
}

/// Lets the settings actor go on if `seam_hold_settings` parked it, then waits at most 5 s until
/// the settings hold every change queued before this call (the actor's barrier; saves nothing). A
/// QML test that reopens a window waits with it for what the window reads (G95). `false` without
/// the seams or a core, or when the actor did not answer in time.
#[cfg(feature = "test-seams")]
fn seam_settle_settings() -> bool {
    let core = app_core::current();
    settings_hold::settle(core.as_ref().map(|c| &c.settings), &SETTINGS_HOLD)
}

#[cfg(not(feature = "test-seams"))]
fn seam_settle_settings() -> bool {
    false
}

#[cfg(test)]
mod settings_hold_tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::settings_hold::{Slot, hold, settle};
    use crate::app_core::settings_actor::SettingsHandle;
    use crate::logic::SettingsAccess;

    const WAIT: Duration = Duration::from_secs(5);

    /// N2 (G95 review): with no core a settle still lets the hold go, so the actor goes on and the
    /// next hold is taken.
    #[test]
    fn a_settle_with_no_core_lets_the_hold_go() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let slot: Slot = Mutex::new(None);
        assert!(hold(Some(&h), &slot));
        h.set_str("ui.theme", "dark");
        assert!(!settle(None, &slot), "no core: nothing to wait for");
        assert!(
            slot.lock().unwrap().is_none(),
            "the release is dropped all the same"
        );
        assert!(h.barrier(WAIT), "the actor went on");
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        assert!(hold(Some(&h), &slot), "a new hold is taken");
        assert!(settle(Some(&h), &slot));
        h.stop();
    }

    #[test]
    fn one_hold_at_a_time_and_none_without_a_core() {
        let dir = tempfile::tempdir().unwrap();
        let h = SettingsHandle::start(dir.path().join("settings.toml"));
        let slot: Slot = Mutex::new(None);
        assert!(!hold(None, &slot), "no core");
        assert!(slot.lock().unwrap().is_none());
        assert!(hold(Some(&h), &slot));
        assert!(!hold(Some(&h), &slot), "held already");
        h.set_str("ui.theme", "dark");
        assert!(settle(Some(&h), &slot), "the settings took the write");
        assert_eq!(h.get_str("ui.theme").as_deref(), Some("dark"));
        assert!(
            settle(Some(&h), &slot),
            "a settle without a hold is a barrier"
        );
        assert!(hold(Some(&h), &slot), "taken again once settled");
        assert!(settle(Some(&h), &slot));
        h.stop();
    }
}

#[cfg(feature = "test-seams")]
fn seam_backup_root() -> String {
    app_core::current()
        .map(|core| {
            crate::device::default_backup_dir(&core.paths)
                .display()
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(not(feature = "test-seams"))]
fn seam_backup_root() -> String {
    String::new()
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

// F-CR4 (index CA34; Task F2c): what the scenario driver's `result.json` reports, in test-seams builds; without the
// feature they return "" and zeros.
#[cfg(feature = "test-seams")]
fn seam_device_id() -> String {
    seams::device_id(app_core::current().as_deref())
}

#[cfg(not(feature = "test-seams"))]
fn seam_device_id() -> String {
    String::new()
}

#[cfg(feature = "test-seams")]
fn seam_transport_counts() -> ffi::TransportCountsPod {
    let c = seams::transport_counts(app_core::current().as_deref());
    ffi::TransportCountsPod {
        get: c.get,
        post_token: c.post_token,
        ws_upgrade: c.ws_upgrade,
        other: c.other,
    }
}

#[cfg(not(feature = "test-seams"))]
fn seam_transport_counts() -> ffi::TransportCountsPod {
    ffi::TransportCountsPod {
        get: 0,
        post_token: 0,
        ws_upgrade: 0,
        other: 0,
    }
}

#[cfg(feature = "test-seams")]
fn seam_account_id() -> String {
    seams::account_id()
}

#[cfg(not(feature = "test-seams"))]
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

/// The screen-versus-export golden's CPU render (Task E16): page `page` of session `session_id` as an export draws
/// it, from the inputs the screen draws it with (`render_session_page`). Empty on any error and for an approximated
/// render (CA48: a golden render is never approximated).
#[cfg(feature = "test-seams")]
fn seam_render_page_cpu(session_id: u64, page: u32, width_px: u32) -> Vec<u8> {
    let Some(core) = app_core::current() else {
        return Vec::new();
    };
    match render_session_page(&core, session_id, page, width_px) {
        Ok(image) if !image.approximated => image.data,
        Ok(_) => {
            eprintln!("seam_render_page_cpu: the render was approximated");
            Vec::new()
        }
        Err(step) => {
            eprintln!("seam_render_page_cpu failed at: {step}");
            Vec::new()
        }
    }
}

#[cfg(not(feature = "test-seams"))]
fn seam_render_page_cpu(_session_id: u64, _page: u32, _width_px: u32) -> Vec<u8> {
    Vec::new()
}

/// The widest render the golden asks for (a page cropped from a window a few thousand pixels wide).
#[cfg(feature = "test-seams")]
const SEAM_RENDER_MAX_WIDTH: u32 = 8_192;
/// The image bytes one seam render reads, at most.
#[cfg(feature = "test-seams")]
const SEAM_RENDER_MAX_IMAGE_BYTES: usize = 64 << 20;

/// Page `page` (0-based) of session `session_id` as an `ExportPage` built from what its canvas draws it with: the
/// session's page descriptor and `.rm`, its Methods template or the built-in one the descriptor names (E11's choice),
/// the typed-text lines and anchors its canvas laid out (E12: `SessionLink::text_lines`), the images the page places
/// and the hidden template bit; drawn by `render_page_cpu` at `width_px`.
#[cfg(feature = "test-seams")]
fn render_session_page(
    core: &Core,
    session_id: u64,
    page: u32,
    width_px: u32,
) -> Result<pl_render::export::RgbaImage, String> {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, PoisonError};

    use pl_render::export::{ExportPage, render_page_cpu};
    use pl_render::geom::{Background, TemplateRef};
    use pl_render::template_draw::builtin_template;

    if width_px == 0 || width_px > SEAM_RENDER_MAX_WIDTH {
        return Err(format!("a width of {width_px} px"));
    }
    let link = core.sessions.get(session_id).ok_or("no such session")?;
    let blobs = core.sync.blobs().ok_or("no blob cache")?;
    let store = core.sync.store().ok_or("no store")?;
    let desc = usize::try_from(page)
        .ok()
        .and_then(|p| link.pages.load().get(p).cloned())
        .ok_or("no such page")?;
    let rm_bytes: Option<Arc<[u8]>> = match desc.rm {
        Some(hash) => {
            let bytes = blobs
                .get(&hash)
                .map_err(|_| "read the .rm")?
                .ok_or("the .rm is not cached")?;
            Some(Arc::from(&bytes[..]))
        }
        None => None,
    };
    let template: Option<Arc<[pl_format::template::TemplatePrim]>> = match &desc.background {
        Background::Template(TemplateRef::Builtin(name)) => Some(Arc::from(builtin_template(
            name,
            desc.geometry.width,
            desc.geometry.height,
        ))),
        Background::Template(TemplateRef::Methods(_)) => link
            .methods
            .load()
            .get(&page)
            .map(|prims| Arc::from(prims.as_slice())),
        Background::None | Background::Pdf { .. } => None,
    };
    // An empty template draws nothing (a page too small, or past the whole-or-nothing budget).
    let template = template.filter(|prims| !prims.is_empty());
    let (text, anchors) = link
        .text_lines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&page)
        .map(|(lines, anchors)| (lines.as_ref().clone(), anchors.as_ref().clone()))
        .unwrap_or_default();
    let files = store.files_of(link.doc).map_err(|_| "list the files")?;
    let mut images = Vec::new();
    let mut image_bytes = 0usize;
    for asset in rm_bytes
        .as_deref()
        .map(crate::logic::thumbs::placed_assets)
        .unwrap_or_default()
    {
        let Some(file) = crate::logic::canvas::asset_file(&files, &asset) else {
            continue;
        };
        let bytes = blobs
            .get(&file.hash)
            .map_err(|_| "read an image")?
            .ok_or("an image is not cached")?;
        image_bytes = image_bytes.saturating_add(bytes.len());
        if image_bytes > SEAM_RENDER_MAX_IMAGE_BYTES {
            return Err("the page's images are over the seam's budget".to_owned());
        }
        images.push((asset, Arc::<[u8]>::from(&bytes[..])));
    }
    let source_pdf = files
        .iter()
        .find(|f| f.name.ends_with(".pdf") && !f.name.contains('/'))
        .map(|f| blobs.path_of(&f.hash));
    let hidden = link.hidden.load(Ordering::Acquire);
    let export = ExportPage {
        desc,
        rm_bytes,
        template,
        text,
        hide_template: hidden & crate::app_core::session_link::HIDE_TEMPLATE != 0,
        anchors,
        images,
    };
    render_page_cpu(
        &export,
        &core.pens,
        &core.fonts,
        source_pdf.as_deref(),
        width_px,
    )
    .map_err(|_| "render the page".to_owned())
}

/// pl-render's golden SSIM of two RGBA8 rasters of `width × height`; −1 when either holds another number of bytes
/// (or none).
#[cfg(feature = "test-seams")]
fn seam_ssim(a: &[u8], b: &[u8], width: u32, height: u32) -> f64 {
    let Some(len) = usize::try_from(width)
        .ok()
        .zip(usize::try_from(height).ok())
        .and_then(|(w, h)| w.checked_mul(h))
        .and_then(|n| n.checked_mul(4))
    else {
        return -1.0;
    };
    if len == 0 || a.len() != len || b.len() != len {
        return -1.0;
    }
    let image = |data: &[u8]| pl_render::export::RgbaImage {
        width,
        height,
        data: data.to_vec(),
        approximated: false,
    };
    pl_render::golden::ssim(&image(a), &image(b))
}

#[cfg(not(feature = "test-seams"))]
fn seam_ssim(_a: &[u8], _b: &[u8], _width: u32, _height: u32) -> f64 {
    -1.0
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

    #[cfg(feature = "test-seams")]
    #[test]
    fn the_seam_ssim_scores_two_rasters_and_refuses_another_size() {
        let a: Vec<u8> = (0..32 * 32_u32)
            .flat_map(|i| {
                let v = u8::try_from(i * 7 % 256).unwrap();
                [v, v, v, 255]
            })
            .collect();
        assert!((seam_ssim(&a, &a, 32, 32) - 1.0).abs() < 1e-9);
        let inverted: Vec<u8> = a
            .chunks(4)
            .flat_map(|p| [255 - p[0], 255 - p[1], 255 - p[2], 255])
            .collect();
        assert!(seam_ssim(&a, &inverted, 32, 32) < 0.5);
        assert_eq!(seam_ssim(&a, &a[..4], 32, 32), -1.0);
        assert_eq!(seam_ssim(&a, &a, 32, 31), -1.0);
        assert_eq!(seam_ssim(&[], &[], 0, 0), -1.0);
        assert_eq!(seam_ssim(&a, &a, u32::MAX, u32::MAX), -1.0);
    }

    #[cfg(feature = "test-seams")]
    #[test]
    fn a_session_page_renders_on_the_cpu_from_the_sessions_own_inputs() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let shape = pl_format::fixtures::LibraryShape {
            notebooks: 1,
            pdfs: 0,
            epubs: 0,
            folders: 0,
        };
        seams::install_library(&core, 11, shape).unwrap();
        let doc = core.sync.store().unwrap().snapshot().docs[0].id;
        let id = seams::install_session(&core, &doc.0.hyphenated().to_string()).unwrap();
        let image = render_session_page(&core, id, 0, 300).unwrap();
        assert_eq!(image.width, 300);
        assert!(image.height > 300, "a notebook page is taller than wide");
        assert_eq!(image.data.len(), (image.width * image.height * 4) as usize);
        assert!(!image.approximated);
        assert!(
            image.data.chunks(4).any(|p| p[0] < 200),
            "the page's ink is drawn"
        );
        assert!(
            render_session_page(&core, id, 99, 300).is_err(),
            "no such page"
        );
        assert!(render_session_page(&core, id, 0, 0).is_err());
        assert!(render_session_page(&core, id, 0, SEAM_RENDER_MAX_WIDTH + 1).is_err());
        assert!(render_session_page(&core, u64::MAX, 0, 300).is_err());
        core.shutdown(Duration::from_millis(500));
    }
}
