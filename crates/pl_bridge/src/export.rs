// SPDX-License-Identifier: AGPL-3.0-or-later
//! `ExportController` (contract C7 + CR-E15-1): exports documents to PDF, PNG, SVG or `.rmdoc` off
//! the GUI thread (spec §4.9, §8.10). Thin shell over `logic::export` (Task E15): `start` checks the
//! request and hands it to a run on the runtime's blocking pool, which downloads what is missing,
//! asks for a PDF's password through `passwordNeeded`, plans each document with `ExportPlanner`
//! (typed text laid out by Qt through `ExportLayoutPump`) and draws it with pl-render, all on its
//! one thread: the background pool, which has one thread on a small machine, stays free for the
//! document sessions and the thumbnails (E15 review I10). `drain_gui` shows the run's progress and
//! its end on the GUI thread.
//!
//! Who shows a run (E15 review I1): an export outlives the window that started it, so the window
//! showing it holds a ticket (`claim`, `release`). When that window goes, another one claims the
//! run and finds everything it needs here: the progress, the password question still open
//! (`waitingDoc`) and, at the end, what was written (`result`).
use core::pin::Pin;
use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use crossbeam_channel::RecvTimeoutError;
use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QList, QMap, QMapPair_QString_QVariant, QString, QStringList, QVariant};
use pl_format::ids::DocId;
use pl_render::error::RenderError;
use pl_render::export::{ExportJob, ExportedFile, FileIdentity, export, export_rmdoc};
use pl_render::geom::PdfInfo;
use pl_render::pool::RenderEvent;
use pl_store::blobs::BlobCache;
use pl_store::catalogue::{CatalogueSnapshot, StoreHandle};
use pl_sync::engine::{SyncEvent, SyncNotice};
use zeroize::Zeroizing;

use crate::app_core::render_router::RenderSink;
use crate::app_core::{self, Core};
use crate::logic::SettingsAccess;
use crate::logic::export::{
    ExportPlanner, Format, JOB_BUDGET, Layout, MAX_DOCUMENTS, MAX_PAGES, PlanError, Request,
    RequestError, Shortfall, error_id, fetch_failed_id, finish_id, layout_queue, parse_request,
    sanitize_file_name, target_paths,
};
use crate::logic::session::store_still_ours;
use crate::logic::textstyle::Block;
use crate::notify::{GuiNotifier, GuiSender};

// The parent type of the constructor below (cxx-qt declares it in the bridge; its constructor
// declaration is expanded in this module).
use qobject::QObject;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qstringlist.h");
        /// Qt's string list.
        type QStringList = cxx_qt_lib::QStringList;
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
        include!("cxx-qt-lib/qmap.h");
        /// QVariantMap.
        type QMap_QString_QVariant = cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>;
    }

    unsafe extern "C++Qt" {
        include!("paperline/instance_singleton.h");
        /// `paperline::bridge::ExportControllerBase`: a QObject with Q_OBJECT, derived from
        /// `paperline::InstanceSingleton<ExportController>`.
        #[qobject]
        #[namespace = "paperline::bridge"]
        type ExportControllerBase;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[base = ExportControllerBase]
        #[qproperty(bool, running, READ, NOTIFY)]
        #[qproperty(i32, done, READ, NOTIFY)]
        #[qproperty(i32, total, READ, NOTIFY)]
        // CR-E15-1: the document being exported, and the message id of the last finished export.
        #[qproperty(QString, current_name, cxx_name = "currentName", READ, NOTIFY)]
        #[qproperty(QString, message_id, cxx_name = "messageId", READ, NOTIFY)]
        // E15 fix round 1 (I1, I3, M7). What the last finished export wrote, set before `finished`:
        // `place` (the file, or the folder of several; "" for none), `files`, `documents` (how many
        // of them were written), `requested` (how many were asked for), `shortfall` (fix round 2:
        // the message id of what the written files lack, "" for nothing; an export that also failed
        // or was cancelled says both) and `folder` (fix round 3: where the files were to go, also
        // when none was written).
        #[qproperty(QMap_QString_QVariant, result, READ, NOTIFY)]
        // The ticket of the window that shows the running export (`claim`); 0 while none does.
        #[qproperty(i32, host, READ, NOTIFY)]
        // The document whose password the run waits for, and its name; "" while it waits for none.
        #[qproperty(QString, waiting_doc, cxx_name = "waitingDoc", READ, NOTIFY)]
        #[qproperty(QString, waiting_name, cxx_name = "waitingName", READ, NOTIFY)]
        type ExportController = super::ExportControllerRust;

        /// Exports `doc_ids` as `format` (`pages`: the page numbers, empty for all) into `dest`.
        #[qinvokable]
        fn start(
            self: Pin<&mut ExportController>,
            doc_ids: &QStringList,
            format: &QString,
            pages: &QList_QVariant,
            dest: &QString,
            dpi: i32,
            keep_password: bool,
        );
        /// The user chose the file `dest` in a save dialog. `asked`: the dialog knew this very name,
        /// so it asked before it named a file that exists. Then, if there is a file now, its yes is
        /// kept, for this very file (E15 re-review R1): a ticket for it, 0 for none. The ticket is
        /// the chooser's own: a yes another window got never counts (round 3 review M2).
        #[qinvokable]
        #[cxx_name = "fileChosen"]
        fn file_chosen(self: Pin<&mut ExportController>, dest: &QString, asked: bool) -> i32;
        /// The `start` that follows may replace the file of the yes `ticket` (`fileChosen`; 0: none),
        /// once. Without it an export replaces nothing.
        #[qinvokable]
        #[cxx_name = "mayReplace"]
        fn may_replace(self: Pin<&mut ExportController>, ticket: i32);
        /// A file name for document `doc_id` as `format`: its name in the library made safe, with the
        /// extension (fix round 3, U2).
        #[qinvokable]
        #[cxx_name = "suggestedName"]
        fn suggested_name(self: &ExportController, doc_id: &QString, format: &QString) -> QString;
        /// The folder the last export wrote into, "" when there is none (any more).
        #[qinvokable]
        #[cxx_name = "lastFolder"]
        fn last_folder(self: &ExportController) -> QString;
        /// Stops the running export.
        #[qinvokable]
        fn cancel(self: Pin<&mut ExportController>);
        /// The password of the protected document `doc_id` the export asked for (write-only: it
        /// is kept for this export only and never read back; CR-E15-1, VIEW-11).
        #[qinvokable]
        #[cxx_name = "providePassword"]
        fn provide_password(self: Pin<&mut ExportController>, doc_id: &QString, password: &QString);
        /// Leaves the protected document `doc_id` out of the export (CR-E15-1).
        #[qinvokable]
        #[cxx_name = "skipPassword"]
        fn skip_password(self: Pin<&mut ExportController>, doc_id: &QString);
        /// Makes the caller the window that shows the export (its progress, its questions, its
        /// result), if none does: a ticket, or 0 when another window shows it. Claim before
        /// `start`, or to take over a run whose window went; the end of the export ends the claim.
        #[qinvokable]
        fn claim(self: Pin<&mut ExportController>) -> i32;
        /// Gives the claim `ticket` back: the window goes, and another one may claim the run.
        #[qinvokable]
        fn release(self: Pin<&mut ExportController>, ticket: i32);
        /// The export ended (`message`: a message id).
        #[qsignal]
        fn finished(self: Pin<&mut ExportController>, ok: bool, message: QString);
        /// The export needs the password of document `doc_id`, named `name` (CR-E15-1).
        #[qsignal]
        #[cxx_name = "passwordNeeded"]
        fn password_needed(self: Pin<&mut ExportController>, doc_id: QString, name: QString);
    }

    impl cxx_qt::Threading for ExportController {}
    // The one constructor takes the parent (BridgeInstances passes nullptr). Not
    // `impl cxx_qt::Initialize` (a default constructor): Qt 6.12 builds a default-constructible
    // QML singleton with `new T` and never calls the inherited `InstanceSingleton::create`.
    impl cxx_qt::Constructor<(*mut QObject,), BaseArguments = (*mut QObject,)> for ExportController {}
}

/// How long a run waits for a document's download (spec: a document that is not cached is
/// fetched first, VIEW-02).
const PAYLOAD_WAIT: Duration = Duration::from_secs(600);
/// How long a run waits for a PDF's Info from the render pool.
const INFO_WAIT: Duration = Duration::from_secs(120);
/// How long a run waits for a password before it leaves the document out (nobody may be there to
/// answer: the window that asked was closed).
const PASSWORD_WAIT: Duration = Duration::from_secs(600);
/// How long a run waits for one typed-text block's Qt layout (the brief's 5 s).
const LAYOUT_WAIT: Duration = Duration::from_secs(5);
/// After how many layouts in a row that did not arrive a run stops waiting for more (controller
/// ruling, E15 re-review R4): one can fall on a moment in which the GUI is busy.
const LAYOUT_MISSES: u32 = 3;
/// How long a run waits for template documents, all of them together (controller ruling, E15
/// re-review R5): a template is only the background, and the engine can hold a request back without
/// an answer (an open keyring question). The pages go without the ones that did not come.
const TEMPLATE_WAIT: Duration = Duration::from_secs(30);
/// How often a run that waits for a download looks at the files themselves: the engine's events are
/// hints, and one can be dropped while the GUI is busy.
const RECHECK: Duration = Duration::from_secs(2);
/// How long a run waits for an answer before it asks again: a request can be lost with an engine
/// that was replaced.
const ASK_AGAIN: Duration = Duration::from_secs(30);
/// How many answers in a row that brought no missing file end the wait for a download
/// (`await_files`; a failed one counts twice).
const FRUITLESS: u32 = 4;
/// How often a waiting run looks at its cancel flag.
const TICK: Duration = Duration::from_millis(100);
/// The least time between two progress messages.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// What a run tells the GUI thread.
enum ExportMsg {
    /// Pages exported so far, of how many, and the document being exported.
    Progress { done: i32, total: i32, name: String },
    /// The run waits for the password of `doc` (its id), named `name`.
    NeedPassword { doc: String, name: String },
    /// The run ended.
    Finished(Outcome),
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Outcome {
    /// Every document was exported.
    ok: bool,
    /// The message id.
    message: &'static str,
    written: Written,
}

/// What a run wrote: the files it left on disk, also when it failed or was cancelled later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Written {
    /// The one file, or the folder several are in; `None` without a file.
    place: Option<PathBuf>,
    /// How many files.
    files: usize,
    /// How many documents they are.
    documents: usize,
    /// How many documents were asked for.
    requested: usize,
    /// The strongest thing the written files lack.
    shortfall: Shortfall,
    /// The folder the files were to go to.
    folder: PathBuf,
}

impl Written {
    /// Keeps the folder for the next export's dialog, if something was written there. Not a change
    /// the user made: a settings file that cannot be read is not written over for it (`seed`).
    fn remember(&self) {
        if let (Some(_), Some(folder), Some(core)) =
            (&self.place, self.folder.to_str(), app_core::current())
            && core.settings.get_str(LAST_DIR_KEY).as_deref() != Some(folder)
        {
            let folder = folder.to_owned();
            core.settings
                .seed(move |settings| settings.set_str(LAST_DIR_KEY, &folder));
        }
    }
}

impl Outcome {
    /// An end without a file.
    fn nothing(message: &'static str, requested: usize, folder: PathBuf) -> Outcome {
        Outcome {
            ok: false,
            message,
            written: Written {
                requested,
                folder,
                ..Written::default()
            },
        }
    }
}

/// A password the run waits for.
enum PasswordSlot {
    /// Asked; no answer yet.
    Waiting,
    /// The user's answer (write-only: only the run reads it).
    Given(Zeroizing<String>),
    /// The user left the document out (or the export was cancelled).
    Skipped,
}

/// How the GUI thread steers one run: its cancel flag, and the passwords it asked for with a
/// condition variable that wakes it on an answer. Each run has its own, so nothing that comes late
/// for an ended run (a store callback, an answer) reaches the next one (E15 review M5).
#[derive(Default)]
struct Control {
    cancel: Arc<AtomicBool>,
    slots: Mutex<HashMap<DocId, PasswordSlot>>,
    answered: Condvar,
}

impl Control {
    /// Stops the run at its next check, and wakes it when it waits for a password.
    fn stop(&self) {
        self.cancel.store(true, Ordering::Release);
        let mut slots = lock(&self.slots);
        for slot in slots.values_mut() {
            if matches!(slot, PasswordSlot::Waiting) {
                *slot = PasswordSlot::Skipped;
            }
        }
        drop(slots);
        self.answered.notify_all();
    }

    /// Answers the question for `doc`'s password; false when the run does not wait for it.
    fn answer(&self, doc: DocId, answer: PasswordSlot) -> bool {
        let mut slots = lock(&self.slots);
        match slots.get_mut(&doc) {
            Some(slot) if matches!(slot, PasswordSlot::Waiting) => *slot = answer,
            _ => return false,
        }
        drop(slots);
        self.answered.notify_all();
        true
    }

    /// Whether the run was told to stop.
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The folder the last export wrote into (additive settings key, fix round 3, U2).
const LAST_DIR_KEY: &str = "export.last_dir";

/// The folder in the settings value `stored`: an absolute path (the file is user-editable) to a
/// folder that is there.
fn usable_folder(stored: Option<String>) -> Option<String> {
    stored.filter(|dir| {
        let dir = Path::new(dir);
        dir.is_absolute() && dir.is_dir()
    })
}

/// A yes of a save dialog: the name it was given for, and the file that had it.
type Yes = (PathBuf, FileIdentity);

/// The yeses of the save dialogs, by ticket, and the one the next export may use.
#[derive(Default)]
struct Agreed {
    last: i32,
    open: BTreeMap<i32, Yes>,
    next: Option<Yes>,
}

impl Agreed {
    /// Most yeses kept without an export: past it the oldest one is forgotten, and its export takes
    /// a free name.
    const OPEN: usize = 64;

    /// The save dialog answered `dest`. Its yes counts only for the file that is there at this moment
    /// (`asked`, and there is one): its ticket, else 0.
    fn chosen(&mut self, dest: PathBuf, asked: bool) -> i32 {
        let Some(file) = asked.then(|| FileIdentity::of(&dest)).flatten() else {
            return 0;
        };
        while self.open.len() >= Agreed::OPEN {
            self.open.pop_first();
        }
        self.last = self.last.checked_add(1).unwrap_or(1);
        self.open.insert(self.last, (dest, file));
        self.last
    }

    /// The next export is the one the yes `ticket` was given for.
    fn present(&mut self, ticket: i32) {
        self.next = self.open.remove(&ticket);
    }

    /// The file an export to `dest` may replace; asked once, for one export.
    fn take(&mut self, dest: &Path) -> Option<FileIdentity> {
        let (name, file) = self.next.take()?;
        (name == dest).then_some(file)
    }
}

/// Rust state behind `ExportController`.
#[derive(Default)]
pub struct ExportControllerRust {
    running: bool,
    done: i32,
    total: i32,
    current_name: QString,
    message_id: QString,
    result: QMap<QMapPair_QString_QVariant>,
    host: i32,
    /// The last ticket `claim` gave.
    last_ticket: i32,
    waiting_doc: QString,
    waiting_name: QString,
    agreed: Agreed,
    notifier: Option<GuiNotifier<ExportMsg>>,
    /// The running export's (or the last one's).
    control: Arc<Control>,
}

impl Drop for ExportControllerRust {
    /// The app quits (the singletons go before `core_shutdown`): a running export stops at its next
    /// page and removes its `.part` files (E15 review I2). `core_shutdown` waits only a moment for
    /// it; then it removes the files of a page that takes longer itself (`export::abandon`).
    fn drop(&mut self) {
        self.control.stop();
    }
}

/// The variant name of a render error (MuPDF's text can carry the file path, spec §13.3: never
/// logged).
fn render_error_kind(error: &RenderError) -> &'static str {
    match error {
        RenderError::MuPdf(_) => "MuPdf",
        RenderError::Password => "Password",
        RenderError::Io(_) => "Io",
        RenderError::Output(_) => "Output",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
        RenderError::Calibration(_) => "Calibration",
    }
}

/// The message id a planning error ends the export with.
fn plan_error_id(error: &PlanError) -> &'static str {
    match error {
        PlanError::NotCached(_) => "notCached",
        PlanError::PageOutOfRange(_) => "pageOutOfRange",
        PlanError::TooLarge => "tooLarge",
        PlanError::Cancelled => "cancelled",
        PlanError::NotFound | PlanError::Unreadable => "failed",
    }
}

/// The document id of a QString (`None` for anything that is not one).
fn doc_of(text: &QString) -> Option<DocId> {
    uuid::Uuid::parse_str(&String::from(text)).ok().map(DocId)
}

/// The arguments `start` was given as `parse_request` takes them. The lists are measured before
/// anything is copied (MAX_DOCUMENTS, MAX_PAGES); a page that is not a whole number is -1, which
/// the request refuses.
fn request_of(
    doc_ids: &QStringList,
    format: &QString,
    pages: &QList<QVariant>,
    dest: &QString,
    dpi: i32,
    keep_password: bool,
) -> Result<Request, RequestError> {
    let ids: &QList<QString> = doc_ids;
    if ids.len() > as_isize(MAX_DOCUMENTS) || pages.len() > as_isize(MAX_PAGES) {
        return Err(RequestError::BadDocument);
    }
    let ids: Vec<String> = ids.iter().map(String::from).collect();
    let pages: Vec<i64> = pages
        .iter()
        .map(|v| {
            v.value::<f64>()
                .filter(|p| p.is_finite() && p.fract() == 0.0 && p.abs() < 9.0e15)
                .map_or(-1, |p| p as i64)
        })
        .collect();
    parse_request(
        &ids,
        &String::from(format),
        &pages,
        &String::from(dest),
        dpi,
        keep_password,
    )
}

fn as_isize(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

impl qobject::ExportController {
    fn start(
        mut self: Pin<&mut Self>,
        doc_ids: &QStringList,
        format: &QString,
        pages: &QList<QVariant>,
        dest: &QString,
        dpi: i32,
        keep_password: bool,
    ) {
        if self.running {
            return;
        }
        let request = match request_of(doc_ids, format, pages, dest, dpi, keep_password) {
            Ok(mut request) => {
                request.replace = self.as_mut().rust_mut().agreed.take(&request.dest);
                request
            }
            Err(error) => {
                self.finish_now(error.message_id());
                return;
            }
        };
        let (Some(core), Some(sender)) = (
            app_core::current(),
            self.notifier.as_ref().map(GuiNotifier::sender),
        ) else {
            self.finish_now("failed");
            return;
        };
        self.as_mut().show_progress(0, 0, String::new());
        self.as_mut().set_message(QString::default());
        self.as_mut().set_result(&Written::default());
        let control = Arc::new(Control::default());
        self.as_mut().rust_mut().control = Arc::clone(&control);
        self.as_mut().rust_mut().running = true;
        self.as_mut().running_changed();
        let (requested, folder) = (request.docs.len(), folder_of(&request));
        let run = Run {
            core: Arc::clone(&core),
            request,
            sender: sender.clone(),
            control,
            ask: ask_engine(&core),
            last_progress: std::cell::Cell::new(None),
            layout_wait: LAYOUT_WAIT,
            missed_layouts: std::cell::Cell::new(0),
            template_wait: std::cell::Cell::new(TEMPLATE_WAIT),
        };
        core.rt.spawn_blocking(move || {
            // A panic in a run must not leave `running` set for good.
            let outcome =
                std::panic::catch_unwind(AssertUnwindSafe(|| run.run())).unwrap_or_else(|_| {
                    tracing::error!("an export run panicked");
                    Outcome::nothing("failed", requested, folder)
                });
            sender.send(ExportMsg::Finished(outcome));
        });
    }

    fn file_chosen(mut self: Pin<&mut Self>, dest: &QString, asked: bool) -> i32 {
        let dest = PathBuf::from(String::from(dest));
        self.as_mut().rust_mut().agreed.chosen(dest, asked)
    }

    fn may_replace(mut self: Pin<&mut Self>, ticket: i32) {
        self.as_mut().rust_mut().agreed.present(ticket);
    }

    fn suggested_name(&self, doc_id: &QString, format: &QString) -> QString {
        let name = doc_of(doc_id)
            .zip(app_core::current().and_then(|core| core.sync.store()))
            .map(|(doc, store)| name_in(&store.snapshot(), doc))
            .unwrap_or_default();
        let extension = Format::parse(&String::from(format)).map_or("pdf", Format::extension);
        QString::from(&format!("{}.{extension}", sanitize_file_name(&name)))
    }

    fn last_folder(&self) -> QString {
        let stored = app_core::current().and_then(|core| core.settings.get_str(LAST_DIR_KEY));
        QString::from(&usable_folder(stored).unwrap_or_default())
    }

    fn cancel(self: Pin<&mut Self>) {
        self.control.stop();
    }

    fn provide_password(self: Pin<&mut Self>, doc_id: &QString, password: &QString) {
        let secret = Zeroizing::new(password.to_string());
        self.answer(doc_id, PasswordSlot::Given(secret));
    }

    fn skip_password(self: Pin<&mut Self>, doc_id: &QString) {
        self.answer(doc_id, PasswordSlot::Skipped);
    }

    /// Answers the run's question for `doc_id`; nothing when the run is not waiting for it.
    fn answer(self: Pin<&mut Self>, doc_id: &QString, answer: PasswordSlot) {
        if let Some(doc) = doc_of(doc_id)
            && self.control.answer(doc, answer)
        {
            self.set_waiting(QString::default(), QString::default());
        }
    }

    fn claim(mut self: Pin<&mut Self>) -> i32 {
        if self.host != 0 {
            return 0;
        }
        // Never 0, also after i32::MAX claims.
        let ticket = self.last_ticket.checked_add(1).unwrap_or(1);
        self.as_mut().rust_mut().last_ticket = ticket;
        self.set_host(ticket);
        ticket
    }

    fn release(self: Pin<&mut Self>, ticket: i32) {
        if ticket != 0 && self.host == ticket {
            self.set_host(0);
        }
    }

    /// Ends an export that never started (a refused request): `finished` at once.
    fn finish_now(self: Pin<&mut Self>, message: &'static str) {
        self.finish(&Outcome::nothing(message, 0, PathBuf::new()));
    }

    /// Shows how an export ended: `result` and `messageId` first, then `finished`, then the claim of
    /// the window that showed it ends.
    fn finish(mut self: Pin<&mut Self>, outcome: &Outcome) {
        self.as_mut()
            .set_waiting(QString::default(), QString::default());
        outcome.written.remember();
        self.as_mut().set_result(&outcome.written);
        self.as_mut().set_message(QString::from(outcome.message));
        self.as_mut()
            .finished(outcome.ok, QString::from(outcome.message));
        self.set_host(0);
    }

    fn set_result(mut self: Pin<&mut Self>, written: &Written) {
        let count = |n: usize| QVariant::from(&i32::try_from(n).unwrap_or(i32::MAX));
        let place = written.place.as_deref().map(|p| p.to_string_lossy());
        let mut map = QMap::<QMapPair_QString_QVariant>::default();
        map.insert(
            QString::from("place"),
            QVariant::from(&QString::from(&*place.unwrap_or_default())),
        );
        map.insert(QString::from("files"), count(written.files));
        map.insert(QString::from("documents"), count(written.documents));
        map.insert(QString::from("requested"), count(written.requested));
        map.insert(
            QString::from("folder"),
            QVariant::from(&QString::from(&*written.folder.to_string_lossy())),
        );
        let shortfall = match written.shortfall {
            Shortfall::Nothing => "",
            what => finish_id(what),
        };
        map.insert(
            QString::from("shortfall"),
            QVariant::from(&QString::from(shortfall)),
        );
        self.as_mut().rust_mut().result = map;
        self.result_changed();
    }

    fn set_host(mut self: Pin<&mut Self>, ticket: i32) {
        if self.host != ticket {
            self.as_mut().rust_mut().host = ticket;
            self.host_changed();
        }
    }

    /// The document whose password the run waits for, and its name (`""`: none).
    fn set_waiting(mut self: Pin<&mut Self>, doc: QString, name: QString) {
        if self.waiting_name != name {
            self.as_mut().rust_mut().waiting_name = name;
            self.as_mut().waiting_name_changed();
        }
        if self.waiting_doc != doc {
            self.as_mut().rust_mut().waiting_doc = doc;
            self.waiting_doc_changed();
        }
    }

    fn set_message(mut self: Pin<&mut Self>, message: QString) {
        if self.message_id != message {
            self.as_mut().rust_mut().message_id = message;
            self.message_id_changed();
        }
    }

    fn show_progress(mut self: Pin<&mut Self>, done: i32, total: i32, name: String) {
        if self.done != done {
            self.as_mut().rust_mut().done = done;
            self.as_mut().done_changed();
        }
        if self.total != total {
            self.as_mut().rust_mut().total = total;
            self.as_mut().total_changed();
        }
        let name = QString::from(&name);
        if self.current_name != name {
            self.as_mut().rust_mut().current_name = name;
            self.as_mut().current_name_changed();
        }
    }

    /// Shows what the run sent (queued by the notifier's waker): progress, password questions
    /// and the end, in the order sent.
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        if let Some(notifier) = self.notifier.as_ref() {
            notifier.drain_into(&mut messages);
        }
        for message in messages {
            match message {
                ExportMsg::Progress { done, total, name } => {
                    self.as_mut().show_progress(done, total, name);
                }
                ExportMsg::NeedPassword { doc, name } => {
                    let (doc, name) = (QString::from(&doc), QString::from(&name));
                    self.as_mut().set_waiting(doc.clone(), name.clone());
                    self.as_mut().password_needed(doc, name);
                }
                ExportMsg::Finished(outcome) => {
                    self.as_mut().rust_mut().running = false;
                    self.as_mut().running_changed();
                    self.as_mut().finish(&outcome);
                }
            }
        }
    }
}

impl cxx_qt::Constructor<(*mut QObject,)> for qobject::ExportController {
    type NewArguments = ();
    type BaseArguments = (*mut QObject,);
    type InitializeArguments = ();

    fn route_arguments(
        parent: (*mut QObject,),
    ) -> (
        Self::NewArguments,
        Self::BaseArguments,
        Self::InitializeArguments,
    ) {
        ((), parent, ())
    }

    fn new((): ()) -> ExportControllerRust {
        ExportControllerRust::default()
    }

    /// Runs once, right after construction: the notifier the runs report through.
    fn initialize(mut self: Pin<&mut Self>, (): ()) {
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread.queue(|object| object.drain_gui()).is_ok()
        }));
        self.as_mut().rust_mut().notifier = Some(notifier);
    }
}

// --- The run (the runtime's blocking pool) ---

/// Asks for the download of a document's payload; false when nobody can download it.
type Ask = Box<dyn Fn(DocId) -> bool + Send>;

/// The running sync engine's `fetch_payload` (the whole document).
fn ask_engine(core: &Arc<Core>) -> Ask {
    let core = Arc::downgrade(core);
    Box::new(move |doc| {
        let handle = core.upgrade().and_then(|core| core.sync.handle());
        handle.is_some_and(|handle| {
            handle.fetch_payload(doc, Vec::new());
            true
        })
    })
}

/// One export: everything it needs, moved to its thread.
struct Run {
    core: Arc<Core>,
    request: Request,
    sender: GuiSender<ExportMsg>,
    control: Arc<Control>,
    ask: Ask,
    /// When the last progress message went (at most one per [`PROGRESS_EVERY`], so the GUI's ready
    /// list never fills and `Finished` is never the message it drops).
    last_progress: std::cell::Cell<Option<Instant>>,
    /// How many typed-text layouts in a row did not arrive in time: at [`LAYOUT_MISSES`] the rest of
    /// the run does not wait for any.
    missed_layouts: std::cell::Cell<u32>,
    /// [`LAYOUT_WAIT`] (tests wait less).
    layout_wait: Duration,
    /// What is left of [`TEMPLATE_WAIT`].
    template_wait: std::cell::Cell<Duration>,
}

/// What the run's subscriptions share with it: the store went away (B6), the run ended (the
/// subscriptions then drop themselves), and the document whose download it waits for.
#[derive(Default)]
struct RunFlags {
    store_gone: AtomicBool,
    ended: AtomicBool,
    fetching: Mutex<Option<DocId>>,
}

/// The engine's answers about the document the run waits for: whether a download of it ended well.
struct Answers {
    flags: Arc<RunFlags>,
    events: crossbeam_channel::Receiver<(DocId, bool)>,
}

/// Why the files a run waited for did not come.
#[derive(Debug, PartialEq, Eq)]
enum FetchEnd {
    /// The export was cancelled.
    Cancelled,
    /// They cannot be downloaded (now).
    Failed,
    /// The catalogue says no (a message id).
    Plan(&'static str),
}

/// Waits until `missing` (how many files are still to come) is 0, at most `wait`. An answer is a
/// reason to look, never the result (E15 review I7): the engine also answers for a document
/// window's own request, which asks for a few pages only, holds the export's back while that one
/// runs, and may drop it for the window's next one. So the run asks again while files are missing,
/// and gives up after [`FRUITLESS`] answers in a row that brought none.
fn await_files(
    doc: DocId,
    missing: &dyn Fn() -> Result<usize, &'static str>,
    ask: &dyn Fn(DocId) -> bool,
    answers: &Answers,
    control: &Control,
    wait: Duration,
) -> Result<(), FetchEnd> {
    let deadline = Instant::now() + wait;
    *lock(&answers.flags.fetching) = Some(doc);
    let mut left = missing().map_err(FetchEnd::Plan)?;
    let mut fruitless = 0;
    while left > 0 {
        // What was answered before the question is not about it.
        while answers.events.try_recv().is_ok() {}
        if !ask(doc) {
            return Err(FetchEnd::Failed);
        }
        let asked = Instant::now();
        let mut looked = asked;
        let strikes = loop {
            if control.stopped() {
                return Err(FetchEnd::Cancelled);
            }
            match answers.events.recv_timeout(TICK) {
                Ok((of, ok)) if of == doc => break if ok { 1 } else { 2 },
                Err(RecvTimeoutError::Disconnected) => return Err(FetchEnd::Failed),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            }
            if Instant::now() >= deadline {
                return Err(FetchEnd::Failed);
            }
            if looked.elapsed() >= RECHECK {
                looked = Instant::now();
                if missing().map_err(FetchEnd::Plan)? == 0 {
                    return Ok(());
                }
            }
            if asked.elapsed() >= ASK_AGAIN {
                break 0;
            }
        };
        let now = missing().map_err(FetchEnd::Plan)?;
        if now < left {
            fruitless = 0;
        } else {
            fruitless += strikes;
            if fruitless >= FRUITLESS {
                return Err(FetchEnd::Failed);
            }
        }
        left = now;
    }
    Ok(())
}

/// Routes one document's render events to the run (the PDF's Info).
struct ChannelSink(crossbeam_channel::Sender<RenderEvent>);

impl RenderSink for ChannelSink {
    fn on_render(&self, event: RenderEvent) {
        let _ = self.0.send(event);
    }
}

/// Why a PDF's Info could not be had.
enum InfoError {
    /// The PDF needs a (different) password.
    Password,
    /// It failed with this message id (or was cancelled: `cancelled`).
    Failed(&'static str),
}

/// Ends the run's subscriptions however it returns.
struct EndGuard(Arc<RunFlags>);

impl Drop for EndGuard {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::Release);
    }
}

/// The folder the files of `request` go to: the one chosen for several documents, the one of the
/// chosen file for one.
fn folder_of(request: &Request) -> PathBuf {
    let several = request.docs.len() > 1;
    let folder = if several {
        Some(request.dest.as_path())
    } else {
        request.dest.parent()
    };
    folder.unwrap_or(&request.dest).to_path_buf()
}

/// The name of `doc` in `snapshot` (`""` when it is not there).
fn name_in(snapshot: &CatalogueSnapshot, doc: DocId) -> String {
    snapshot
        .docs
        .binary_search_by(|d| d.id.cmp(&doc))
        .ok()
        .and_then(|i| snapshot.docs.get(i))
        .map(|d| d.name.as_str().to_owned())
        .unwrap_or_default()
}

/// The cached path of `doc`'s own PDF (a PDF document, or an EPUB's generated PDF), if it has one.
fn pdf_path(store: &StoreHandle, blobs: &BlobCache, doc: DocId) -> Option<PathBuf> {
    store
        .files_of(doc)
        .ok()?
        .into_iter()
        .find(|f| !f.name.contains('/') && f.name.ends_with(".pdf"))
        .map(|f| blobs.path_of(&f.hash))
}

impl Run {
    /// Exports every document of the request; how it ended and what it wrote.
    fn run(self) -> Outcome {
        let core = Arc::clone(&self.core);
        let (Some(captured), Some(store), Some(blobs)) = (
            core.sync.account_paths(),
            core.sync.store(),
            core.sync.blobs(),
        ) else {
            return Outcome::nothing("failed", self.request.docs.len(), folder_of(&self.request));
        };
        let flags = Arc::new(RunFlags::default());
        let _end = EndGuard(Arc::clone(&flags));
        // B6: the run drops its StoreHandle when the store goes away or changes account; the
        // decision is E10's tested store_still_ours.
        let watch = Arc::downgrade(&flags);
        let control = Arc::clone(&self.control);
        let hub: Weak<Core> = Arc::downgrade(&core);
        core.sync.on_store_while(Box::new(move |store| {
            let (Some(flags), Some(core)) = (watch.upgrade(), hub.upgrade()) else {
                return false;
            };
            if flags.ended.load(Ordering::Acquire) {
                return false;
            }
            if store_still_ours(
                &captured,
                core.sync.account_paths().as_ref(),
                store.is_some(),
            ) {
                return true;
            }
            flags.store_gone.store(true, Ordering::Release);
            control.stop();
            false
        }));
        // The engine's answers about the document the run waits for.
        let (payload_tx, events) = crossbeam_channel::unbounded::<(DocId, bool)>();
        let listen = Arc::downgrade(&flags);
        core.sync.on_event_while(Box::new(move |event| {
            let Some(flags) = listen.upgrade() else {
                return false;
            };
            if flags.ended.load(Ordering::Acquire) {
                return false;
            }
            let answer = match event {
                SyncEvent::PayloadReady(doc) => Some((*doc, true)),
                SyncEvent::PayloadFailed(doc) => Some((*doc, false)),
                _ => None,
            };
            if let Some(answer) = answer
                && *lock(&flags.fetching) == Some(answer.0)
            {
                let _ = payload_tx.send(answer);
            }
            true
        }));
        let answers = Answers {
            flags: Arc::clone(&flags),
            events,
        };

        let snapshot = store.snapshot();
        let names: Vec<(DocId, String)> = self
            .request
            .docs
            .iter()
            .map(|d| (*d, name_in(&snapshot, *d)))
            .collect();
        drop(snapshot);
        let targets = target_paths(&self.request, &names);
        let planner = ExportPlanner::new(store.clone(), Arc::clone(&blobs), (*core.fonts).clone())
            .limited(Arc::clone(&self.control.cancel), JOB_BUDGET);
        let mut counts: Vec<Option<u32>> = Vec::with_capacity(self.request.docs.len());
        for doc in &self.request.docs {
            if self.control.stopped() {
                break;
            }
            counts.push(self.unit_count(&planner, *doc));
        }
        let mut progress = Progress {
            done: 0,
            total: counts.iter().map(|c| c.unwrap_or(0)).sum(),
        };
        let mut files: Vec<ExportedFile> = Vec::new();
        let mut shortfall = Shortfall::Nothing;
        let mut documents = 0;
        let mut first_error: Option<&'static str> = None;
        let mut stopped = false;
        for (((doc, dest), (_, name)), count) in targets.into_iter().zip(&names).zip(counts) {
            if self.control.stopped() {
                stopped = true;
                break;
            }
            self.send_progress(&progress, name);
            // A document whose `.content` was not downloaded is counted once `document` fetched it.
            let counted = count.is_some();
            match self.document(
                &planner,
                &store,
                &blobs,
                (doc, name, dest, counted),
                &answers,
                &mut progress,
            ) {
                Ok((mut written, lacks)) => {
                    files.append(&mut written);
                    shortfall = shortfall.max(lacks);
                    documents += 1;
                }
                Err("cancelled") => {
                    stopped = true;
                    break;
                }
                // A document left out without a password is the user's own choice: a real failure
                // is told before it.
                Err(id) => match first_error {
                    None | Some("passwordNeeded") => first_error = Some(id),
                    Some(_) => {}
                },
            }
        }
        self.progress_message(&progress, "", true);
        // The catalogue and the blob cache are let go before the run says it ended.
        drop(planner);
        drop(store);
        drop(blobs);
        let (ok, message) = if flags.store_gone.load(Ordering::Acquire) {
            (false, "storeGone")
        } else if stopped || self.control.stopped() {
            (false, "cancelled")
        } else {
            match first_error {
                Some(id) => (false, id),
                None => (true, finish_id(shortfall)),
            }
        };
        Outcome {
            ok,
            message,
            written: self.written(&files, documents, shortfall),
        }
    }

    /// What `files`, `documents` of the request, amount to: the one file, or the folder they are in
    /// (the one chosen for several documents, also when only one of them was written; the one beside
    /// the chosen name for a page set).
    fn written(&self, files: &[ExportedFile], documents: usize, shortfall: Shortfall) -> Written {
        let several = self.request.docs.len() > 1;
        let place = match files {
            [] => None,
            [_, ..] if several => Some(self.request.dest.clone()),
            [one] => Some(one.path.clone()),
            [first, ..] => first.path.parent().map(Path::to_path_buf),
        };
        Written {
            place,
            files: files.len(),
            documents,
            requested: self.request.docs.len(),
            shortfall,
            folder: folder_of(&self.request),
        }
    }

    /// How many progress units `doc` counts for: its selected pages (one `.rmdoc` counts 1);
    /// `None` while its `.content` is not downloaded.
    fn unit_count(&self, planner: &ExportPlanner, doc: DocId) -> Option<u32> {
        if self.request.format == Format::Rmdoc {
            return Some(1);
        }
        if let Some(pages) = &self.request.pages {
            return Some(u32::try_from(pages.len()).unwrap_or(u32::MAX));
        }
        planner.page_count(doc, None).ok()
    }

    /// Sends the progress, at most once per [`PROGRESS_EVERY`] unless `force`d (the last one).
    fn send_progress(&self, progress: &Progress, name: &str) {
        self.progress_message(progress, name, false);
    }

    fn progress_message(&self, progress: &Progress, name: &str, force: bool) {
        if !force
            && self
                .last_progress
                .get()
                .is_some_and(|t| t.elapsed() < PROGRESS_EVERY)
        {
            return;
        }
        self.last_progress.set(Some(Instant::now()));
        self.sender.send(ExportMsg::Progress {
            done: i32::try_from(progress.done).unwrap_or(i32::MAX),
            total: i32::try_from(progress.total).unwrap_or(i32::MAX),
            name: name.to_owned(),
        });
    }

    /// Exports one document (`(id, name, destination, already counted in the progress)`); the
    /// files written and what they lack, or the message id it failed with (`cancelled` stops the
    /// run).
    fn document(
        &self,
        planner: &ExportPlanner,
        store: &StoreHandle,
        blobs: &BlobCache,
        (doc, name, dest, counted): (DocId, &str, PathBuf, bool),
        answers: &Answers,
        progress: &mut Progress,
    ) -> Result<(Vec<ExportedFile>, Shortfall), &'static str> {
        if self.request.format == Format::Rmdoc {
            let file = self.bundle(planner, (doc, name, dest), answers, progress)?;
            return Ok((vec![file], Shortfall::Nothing));
        }
        // VIEW-02: a document that is not downloaded is fetched first.
        let missing = || {
            planner
                .missing_files(doc)
                .map(|m| m.len())
                .map_err(|e| plan_error_id(&e))
        };
        if missing()? > 0 {
            self.fetch(doc, &missing, answers, PAYLOAD_WAIT)?;
        }
        if !counted {
            progress.total = progress
                .total
                .saturating_add(planner.page_count(doc, None).unwrap_or(0));
            self.send_progress(progress, name);
        }
        self.fetch_templates(planner, doc, answers)?;
        let (info, password) = match pdf_path(store, blobs, doc) {
            Some(path) => self.pdf_info(doc, name, path)?,
            None => (None, None),
        };
        let layouts = |block: Block| self.layout(block);
        // What an earlier document that failed left behind is not this one's.
        planner.take_shortfall();
        let job = planner
            .job(doc, &self.request, dest, info.as_ref(), password, &layouts)
            .map_err(|e| plan_error_id(&e))?;
        let planned = planner.take_shortfall();
        let files = self.draw(&job, progress, name)?;
        if files.is_empty() {
            // pl-render writes nothing for a document without pages (an EPUB never opened on the
            // tablet has none, spec §8.7): never "Exported" with no file.
            tracing::warn!("a document with no pages to export was left out");
            return Err("failed");
        }
        // A page lacks something, or was not drawn exactly: never plain "Exported" (I9).
        let lacks = files.iter().map(Shortfall::from).fold(planned, Ord::max);
        Ok((files, lacks))
    }

    /// Exports document `doc` as a `.rmdoc`: every file it has is fetched first, not only the ones a
    /// drawing needs (E15 review I6).
    fn bundle(
        &self,
        planner: &ExportPlanner,
        (doc, name, dest): (DocId, &str, PathBuf),
        answers: &Answers,
        progress: &mut Progress,
    ) -> Result<ExportedFile, &'static str> {
        let missing = || match planner.rmdoc_files(doc) {
            Ok(_) => Ok(0),
            Err(PlanError::NotCached(files)) => Ok(files.len()),
            Err(e) => Err(plan_error_id(&e)),
        };
        if missing()? > 0 {
            self.fetch(doc, &missing, answers, PAYLOAD_WAIT)?;
        }
        let files = planner.rmdoc_files(doc).map_err(|e| plan_error_id(&e))?;
        // Only a single document's file was chosen in a save dialog; nothing in a folder is ever
        // replaced (E15 review C1).
        let agreed = self.request.replace;
        let replace = agreed.filter(|_| self.request.docs.len() == 1);
        let path = unpanicked(|| export_rmdoc(&files, &dest, replace))
            .map_err(|e| self.render_failure(&e))?;
        progress.done = progress.done.saturating_add(1);
        self.send_progress(progress, name);
        Ok(ExportedFile {
            path,
            approximated: false,
            incomplete: false,
        })
    }

    /// Fetches the template documents `doc`'s pages name and the library has not downloaded: nothing
    /// else in the app asks for them. One that does not come is left out (the pages that miss it
    /// make the export end with `templateLeftOut`), and so are all the others once the run waited
    /// [`TEMPLATE_WAIT`] for templates.
    fn fetch_templates(
        &self,
        planner: &ExportPlanner,
        doc: DocId,
        answers: &Answers,
    ) -> Result<(), &'static str> {
        let pages = self.request.pages.as_deref();
        let wanted = planner
            .missing_templates(doc, pages)
            .map_err(|e| plan_error_id(&e))?;
        for template in wanted {
            let missing = || {
                planner
                    .missing_templates(doc, pages)
                    .map(|left| usize::from(left.contains(&template)))
                    .map_err(|e| plan_error_id(&e))
            };
            let left = self.template_wait.get();
            if left.is_zero() {
                tracing::info!("templates did not arrive in time for an export");
                break;
            }
            let started = Instant::now();
            let fetched = self.fetch(template, &missing, answers, left);
            self.template_wait
                .set(left.saturating_sub(started.elapsed()));
            match fetched {
                Ok(()) => {}
                Err("cancelled") => return Err("cancelled"),
                Err(_) => tracing::info!("a template could not be downloaded for an export"),
            }
        }
        Ok(())
    }

    /// Draws `job` on this thread, reporting each page. MuPDF's shared state is ready: the core
    /// started its render pool first, which prepares it before any thread uses it (G15).
    fn draw(
        &self,
        job: &ExportJob,
        progress: &mut Progress,
        name: &str,
    ) -> Result<Vec<ExportedFile>, &'static str> {
        let base = progress.done;
        let total = progress.total;
        let pages = u32::try_from(job.pages.len()).unwrap_or(u32::MAX);
        let report = |done: u32, _of: u32| {
            let so_far = Progress {
                done: base.saturating_add(done),
                total,
            };
            self.send_progress(&so_far, name);
        };
        let drawn = unpanicked(|| export(job, &self.core.pens, &report, &self.control.cancel));
        progress.done = base.saturating_add(pages);
        drawn.map_err(|e| self.render_failure(&e))
    }

    /// The message id of a failed export call, logged by its kind only.
    fn render_failure(&self, error: &RenderError) -> &'static str {
        let id = error_id(error);
        if id != "cancelled" {
            tracing::warn!(
                kind = render_error_kind(error),
                id,
                "a document could not be exported"
            );
        }
        id
    }

    /// Downloads what `missing` counts of `doc` ([`await_files`], at most `wait`); the message id
    /// when it does not come.
    fn fetch(
        &self,
        doc: DocId,
        missing: &dyn Fn() -> Result<usize, &'static str>,
        answers: &Answers,
        wait: Duration,
    ) -> Result<(), &'static str> {
        let ended = await_files(doc, missing, &self.ask, answers, &self.control, wait);
        match ended {
            Ok(()) => Ok(()),
            Err(FetchEnd::Cancelled) => Err("cancelled"),
            Err(FetchEnd::Plan(id)) => Err(id),
            Err(FetchEnd::Failed) => {
                // B6f: while the keyring cannot be read, the failure says so (CA57).
                let keyring = self
                    .core
                    .sync
                    .handle()
                    .is_some_and(|h| h.status().notice == Some(SyncNotice::KeyringUnreadable));
                Err(fetch_failed_id(keyring))
            }
        }
    }

    /// The Info and the password of PDF-backed document `doc`: an open window's (CR-E15-2), else
    /// read by the render pool with the password the user gives when it asks (one retry).
    #[allow(clippy::type_complexity)]
    fn pdf_info(
        &self,
        doc: DocId,
        name: &str,
        path: PathBuf,
    ) -> Result<(Option<PdfInfo>, Option<Zeroizing<String>>), &'static str> {
        if let Some((info, password)) = self.core.sessions.by_doc(doc).and_then(|link| link.pdf()) {
            return Ok((Some((*info).clone()), password));
        }
        match self.read_info(path.clone(), None) {
            Ok(info) => return Ok((Some(info), None)),
            Err(InfoError::Failed(id)) => return Err(id),
            Err(InfoError::Password) => {}
        }
        let Some(password) = self.ask_password(doc, name) else {
            return Err(if self.control.stopped() {
                "cancelled"
            } else {
                "passwordNeeded"
            });
        };
        match self.read_info(path, Some(password.clone())) {
            Ok(info) => Ok((Some(info), Some(password))),
            Err(InfoError::Password) => Err("wrongPassword"),
            Err(InfoError::Failed(id)) => Err(id),
        }
    }

    /// Opens `path` on the render pool under a fresh key and waits for its Info.
    fn read_info(
        &self,
        path: PathBuf,
        password: Option<Zeroizing<String>>,
    ) -> Result<PdfInfo, InfoError> {
        let render = &self.core.render;
        let key = render.next_key();
        let (tx, events) = crossbeam_channel::unbounded();
        let sink: Arc<dyn RenderSink> = Arc::new(ChannelSink(tx));
        render.route(key, Arc::downgrade(&sink));
        let asked = render.with_pool(|pool| {
            pool.open(key, path, password);
            pool.request_info(key);
        });
        let deadline = Instant::now() + INFO_WAIT;
        let result = loop {
            if asked.is_none() {
                break Err(InfoError::Failed("failed"));
            }
            if self.control.stopped() {
                break Err(InfoError::Failed("cancelled"));
            }
            match events.recv_timeout(TICK) {
                Ok(RenderEvent::Info { info: Ok(info), .. }) => break Ok(info),
                Ok(RenderEvent::Info {
                    info: Err(RenderError::Password),
                    ..
                })
                | Ok(RenderEvent::NeedsPassword { .. }) => break Err(InfoError::Password),
                Ok(RenderEvent::Info { info: Err(e), .. }) => {
                    break Err(InfoError::Failed(self.render_failure(&e)));
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= deadline {
                        tracing::warn!("a PDF's page boxes did not arrive in time for an export");
                        break Err(InfoError::Failed("failed"));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break Err(InfoError::Failed("failed")),
            }
        };
        render.with_pool(|pool| pool.close(key));
        render.unroute(key);
        result
    }

    /// Asks the GUI for `doc`'s password and waits for the answer: the password, or `None` when the
    /// user left the document out, the export was cancelled or nobody answered in time.
    fn ask_password(&self, doc: DocId, name: &str) -> Option<Zeroizing<String>> {
        let control = &self.control;
        lock(&control.slots).insert(doc, PasswordSlot::Waiting);
        self.sender.send(ExportMsg::NeedPassword {
            doc: doc.0.hyphenated().to_string(),
            name: name.to_owned(),
        });
        let deadline = Instant::now() + PASSWORD_WAIT;
        let mut slots = lock(&control.slots);
        loop {
            match slots.get(&doc) {
                Some(PasswordSlot::Waiting) => {}
                Some(PasswordSlot::Given(_)) => {
                    return match slots.remove(&doc) {
                        Some(PasswordSlot::Given(password)) => Some(password),
                        _ => None,
                    };
                }
                Some(PasswordSlot::Skipped) | None => {
                    slots.remove(&doc);
                    return None;
                }
            }
            if self.control.stopped() || Instant::now() >= deadline {
                slots.remove(&doc);
                return None;
            }
            slots = control
                .answered
                .wait_timeout(slots, TICK)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
    }

    /// The Qt layout of `block`, through the GUI thread's `ExportLayoutPump` (at most
    /// [`LAYOUT_WAIT`]). A layout that does not arrive in time (the GUI was busy) costs its page its
    /// typed text (`textSkipped`); after [`LAYOUT_MISSES`] of them in a row the GUI lays out nothing
    /// any more, and the rest of the run does not wait.
    fn layout(&self, block: Block) -> Option<Layout> {
        let missed = self.missed_layouts.get();
        if missed >= LAYOUT_MISSES || self.control.stopped() {
            return None;
        }
        let reply = layout_queue().request(block);
        let deadline = Instant::now() + self.layout_wait;
        loop {
            match reply.recv_timeout(TICK) {
                Ok(layout) => {
                    self.missed_layouts.set(0);
                    return Some(layout);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if self.control.stopped() {
                        return None;
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                }
            }
        }
        self.missed_layouts.set(missed + 1);
        tracing::warn!(
            in_a_row = missed + 1,
            "a typed-text layout did not arrive in time; its page goes without typed text"
        );
        None
    }
}

/// Runs a pl-render call; a panic in it fails this document only.
fn unpanicked<T>(f: impl FnOnce() -> Result<T, RenderError>) -> Result<T, RenderError> {
    std::panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        tracing::error!("an export job panicked");
        Err(RenderError::MuPdf("the export job did not finish".into()))
    })
}

/// Pages (units) exported so far, of how many.
struct Progress {
    done: u32,
    total: u32,
}

#[cfg(test)]
mod tests {
    //! The run without Qt: `Run::run` against a real core (render pool, sync hub, background and
    //! blocking pools) and synthetic catalogues installed as the account's store (the test seams'
    //! recipe, as E10's session tests). Every document is synthetic; nothing reaches a network.
    use super::*;
    use crate::app_core::CoreConfig;
    use crossbeam_channel::Receiver;
    use pl_format::fixtures::{FixtureDoc, PageSpec};
    use pl_format::ids::Hash;
    use pl_format::index::Schema;
    use pl_format::json::{Content, Metadata};
    use pl_store::catalogue::{
        ContentRows, DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow,
    };
    use pl_store::paths::{AccountKey, AccountPaths};

    const PASSWORD: &str = "open-sesame";
    const WAIT: Duration = Duration::from_secs(60);

    fn core(root: &std::path::Path) -> Arc<Core> {
        Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"),
            memory_keyring: true,
        })
        .unwrap()
    }

    /// Installs `docs` as account `account`'s store (the files of `uncached` listed, not stored).
    fn install(
        core: &Arc<Core>,
        account: &str,
        docs: &[FixtureDoc],
        uncached: &[DocId],
    ) -> AccountPaths {
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://export", account));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let mut upserts = Vec::new();
        for doc in docs {
            let cache = !uncached.contains(&doc.id);
            let mut files = Vec::new();
            let (mut metadata, mut content) = (None, None);
            for (name, bytes) in &doc.files {
                let hash = Hash::of(bytes);
                if cache {
                    blobs.put_verified(&hash, bytes).unwrap();
                }
                if name.ends_with(".metadata") {
                    metadata = Some(MetadataRows::from(&Metadata::parse(bytes).unwrap()));
                } else if name.ends_with(".content") {
                    content = Some(ContentRows::from(&Content::parse(bytes).unwrap()));
                }
                files.push(FileRow {
                    name: name.clone(),
                    hash,
                    size: bytes.len() as u64,
                    cached: cache,
                });
            }
            upserts.push(DocUpsert {
                id: doc.id,
                index_hash: pl_format::fixtures::doc_index(doc, Schema::V3).0,
                files,
                metadata,
                content,
                state: DocState::Ready,
                retry: None,
            });
        }
        store
            .apply_generation(GenerationChange {
                root: RootRow {
                    hash: None,
                    generation: 1,
                    schema: 3,
                    fetched_ms: 1,
                },
                upserts,
                removed: vec![],
            })
            .unwrap();
        // The store and its account paths are the hub's at once; subscribers hear of it from the
        // hub's pump.
        core.sync
            .install_seam_store(store, Arc::new(blobs), paths.clone());
        paths
    }

    fn notebook(seed: u64, pages: u32, text: bool) -> FixtureDoc {
        pl_format::fixtures::notebook(
            seed,
            pages,
            &PageSpec {
                strokes: 2,
                points_per_stroke: 8,
                layers: 1,
                text,
                template: "P Lines medium",
            },
        )
    }

    fn encrypted(seed: u64) -> FixtureDoc {
        pl_format::fixtures::pdf_shell(seed, pl_testkit::pdf::encrypted_pdf(PASSWORD, seed), 2, &[])
    }

    /// A run of `request`, the notifier its messages arrive on, and what steers it.
    fn run_of(
        core: &Arc<Core>,
        request: Request,
    ) -> (Run, GuiNotifier<ExportMsg>, Receiver<()>, Arc<Control>) {
        let (tx, wake) = crossbeam_channel::unbounded();
        let notifier = GuiNotifier::new(Box::new(move || tx.send(()).is_ok()));
        let control = Arc::new(Control::default());
        let run = Run {
            core: Arc::clone(core),
            request,
            sender: notifier.sender(),
            control: Arc::clone(&control),
            ask: ask_engine(core),
            last_progress: std::cell::Cell::new(None),
            layout_wait: LAYOUT_WAIT,
            missed_layouts: std::cell::Cell::new(0),
            template_wait: std::cell::Cell::new(TEMPLATE_WAIT),
        };
        (run, notifier, wake, control)
    }

    /// Runs `run` to its end: `(ok, message id)`.
    fn end(run: Run) -> (bool, &'static str) {
        let outcome = run.run();
        (outcome.ok, outcome.message)
    }

    fn request(docs: &[DocId], format: Format, pages: Option<Vec<u32>>, dest: PathBuf) -> Request {
        Request {
            docs: docs.to_vec(),
            format,
            pages,
            dpi: crate::logic::export::DEFAULT_DPI,
            keep_password: true,
            // What the save dialog's yes gives: the file that is there now.
            replace: FileIdentity::of(&dest),
            dest,
        }
    }

    /// Lays out every block the export queue gets (what ExportLayoutPump does on the GUI thread)
    /// with one empty layout (`truncated`: one that left text out), until `stop` is set.
    fn fake_pump(stop: Arc<AtomicBool>, truncated: bool) -> std::thread::JoinHandle<usize> {
        std::thread::spawn(move || {
            let mut laid = 0;
            while !stop.load(Ordering::Acquire) {
                match layout_queue().take() {
                    Some((id, _block)) => {
                        layout_queue().submit(id, Vec::new(), Vec::new(), truncated);
                        laid += 1;
                    }
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            laid
        })
    }

    #[test]
    fn a_cached_notebook_exports_to_one_pdf() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(81, 3, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let dest = root.path().join("notes.pdf");
        let (run, notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        assert_eq!(end(run), (true, "exported"));
        assert!(std::fs::read(&dest).unwrap().starts_with(b"%PDF"));
        // Progress reached the whole document.
        let mut messages = Vec::new();
        notifier.drain_into(&mut messages);
        let last = messages.iter().rev().find_map(|m| match m {
            ExportMsg::Progress { done, total, .. } => Some((*done, *total)),
            _ => None,
        });
        assert_eq!(last, Some((3, 3)));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn several_documents_go_into_the_folder_as_png_pages() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (a, b) = (notebook(82, 2, false), notebook(83, 1, false));
        install(&core, "mine", &[a.clone(), b.clone()], &[]);
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(&[a.id, b.id], Format::Png, None, out.clone()),
        );
        assert_eq!(end(run), (true, "exported"));
        let mut written: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        written.sort();
        assert_eq!(written.len(), 3, "one PNG per page: {written:?}");
        assert!(written.iter().all(|n| n.ends_with(".png")));
        core.shutdown(Duration::from_millis(500));
    }

    /// The names in `dir`, sorted.
    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// The document's name in the library.
    fn name_of(core: &Core, doc: DocId) -> String {
        name_in(&core.sync.store().unwrap().snapshot(), doc)
    }

    #[test]
    fn a_folder_export_never_replaces_a_file_that_is_there() {
        // E15 review C1: nobody was asked about the files in the folder.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (a, b) = (notebook(101, 1, false), notebook(102, 1, false));
        install(&core, "mine", &[a.clone(), b.clone()], &[]);
        let (name_a, name_b) = (name_of(&core, a.id), name_of(&core, b.id));
        for format in [Format::Pdf, Format::Rmdoc, Format::Png] {
            let out = root.path().join(format.as_str());
            std::fs::create_dir(&out).unwrap();
            let ext = format.extension();
            let page = if format == Format::Png { "-001" } else { "" };
            let mine = out.join(format!("{name_a}{page}.{ext}"));
            std::fs::write(&mine, b"the user's own file").unwrap();
            let (run, _notifier, _wake, _) =
                run_of(&core, request(&[a.id, b.id], format, None, out.clone()));
            assert_eq!(end(run), (true, "exported"));
            assert!(
                std::fs::read(&mine).unwrap() == b"the user's own file",
                "{format:?}"
            );
            let mut want = vec![
                format!("{name_a}{page}.{ext}"),
                format!("{name_a} (2){page}.{ext}"),
                format!("{name_b}{page}.{ext}"),
            ];
            want.sort();
            assert_eq!(names(&out), want);
        }
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_single_document_replaces_only_the_file_the_save_dialog_named() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(103, 2, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        // PNG: the dialog asked about notes.png; the pages are notes-001.png and notes-002.png.
        std::fs::write(out.join("notes-001.png"), b"the user's own file").unwrap();
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(&[doc.id], Format::Png, None, out.join("notes.png")),
        );
        assert_eq!(end(run), (true, "exported"));
        assert_eq!(
            names(&out),
            ["notes (2)-001.png", "notes (2)-002.png", "notes-001.png"]
        );
        assert!(std::fs::read(out.join("notes-001.png")).unwrap() == b"the user's own file");
        // PDF and .rmdoc: the file the dialog asked about is replaced.
        for (format, magic) in [(Format::Pdf, &b"%PDF"[..]), (Format::Rmdoc, &b"PK"[..])] {
            let dest = root.path().join(format!("one.{}", format.extension()));
            std::fs::write(&dest, b"an earlier export").unwrap();
            let (run, _notifier, _wake, _) =
                run_of(&core, request(&[doc.id], format, None, dest.clone()));
            assert_eq!(end(run), (true, "exported"));
            assert!(std::fs::read(&dest).unwrap().starts_with(magic));
            // Not one that came, or was swapped for it, after the dialog (E15 re-review R1).
            let late = root.path().join(format!("late.{}", format.extension()));
            let came_later = request(&[doc.id], format, None, late.clone());
            std::fs::write(&late, b"the user's own file").unwrap();
            let swapped = request(&[doc.id], format, None, late.clone());
            for request in [came_later, swapped] {
                let other = root.path().join("other");
                std::fs::write(&other, b"another file").unwrap();
                std::fs::rename(&other, &late).unwrap();
                let (run, _notifier, _wake, _) = run_of(&core, request);
                assert_eq!(end(run), (true, "exported"));
                assert!(std::fs::read(&late).unwrap() == b"another file");
            }
            assert!(
                root.path()
                    .join(format!("late (3).{}", format.extension()))
                    .exists()
            );
        }
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_yes_counts_once_for_the_name_and_the_file_it_was_given_for() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.pdf"), dir.path().join("b.pdf"));
        std::fs::write(&a, b"a").unwrap();
        let mut agreed = Agreed::default();
        let yes = agreed.chosen(a.clone(), true);
        assert_ne!(yes, 0);
        assert_eq!(agreed.chosen(b.clone(), true), 0, "no file to ask about");
        assert_eq!(agreed.chosen(a.clone(), false), 0, "another name was asked");
        assert_eq!(agreed.take(&a), None, "a yes nobody presented");
        agreed.present(yes);
        assert_eq!(agreed.take(&a), FileIdentity::of(&a));
        assert_eq!(agreed.take(&a), None, "for one export");
        agreed.present(yes);
        assert_eq!(agreed.take(&a), None, "and one ticket");
        // For the name it was given for.
        let yes = agreed.chosen(a.clone(), true);
        agreed.present(yes);
        assert_eq!(agreed.take(&b), None);
        assert_eq!(agreed.take(&a), None, "the next export starts anew");
        // Two windows, one name, another file in between: each has its own yes (M2).
        let first = agreed.chosen(a.clone(), true);
        let before = FileIdentity::of(&a);
        std::fs::write(&b, b"b").unwrap();
        std::fs::rename(&b, &a).unwrap();
        let second = agreed.chosen(a.clone(), true);
        agreed.present(first);
        assert_eq!(agreed.take(&a), before);
        agreed.present(0);
        assert_eq!(agreed.take(&a), None, "a window without a yes");
        agreed.present(second);
        assert_eq!(agreed.take(&a), FileIdentity::of(&a));
        assert!(agreed.open.is_empty());
        // Choices that never became an export do not pile up.
        let oldest = agreed.chosen(a.clone(), true);
        for _ in 0..Agreed::OPEN {
            agreed.chosen(a.clone(), true);
        }
        assert_eq!(agreed.open.len(), Agreed::OPEN);
        agreed.present(oldest);
        assert_eq!(agreed.take(&a), None);
    }

    #[test]
    fn a_destination_that_cannot_be_written_says_so() {
        // Fix round 3, U3: not a plain "Export failed".
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (a, b) = (notebook(130, 1, false), notebook(131, 1, false));
        install(&core, "mine", &[a.clone(), b.clone()], &[]);
        let file = root.path().join("file");
        std::fs::write(&file, b"not a folder").unwrap();
        for format in [Format::Pdf, Format::Png, Format::Svg, Format::Rmdoc] {
            for folder in [root.path().join("gone"), file.clone()] {
                for (docs, dest) in [
                    (vec![a.id], folder.join("n.x")),
                    (vec![a.id, b.id], folder.clone()),
                ] {
                    let outcome = run_of(&core, request(&docs, format, None, dest)).0.run();
                    assert_eq!((outcome.ok, outcome.message), (false, "cannotWrite"));
                    assert_eq!(outcome.written.folder, folder);
                    assert_eq!(outcome.written.place, None);
                }
            }
        }
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_folder_of_the_last_export_is_kept_for_the_next_one() {
        // Fix round 3, U2.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        app_core::install(Arc::clone(&core));
        let stored = || {
            assert!(core.settings.barrier(Duration::from_secs(5)));
            core.settings.get_str(LAST_DIR_KEY)
        };
        let doc = notebook(132, 1, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let out = root.path().join("out");
        let export = || {
            let request = request(&[doc.id], Format::Svg, None, out.join("n.svg"));
            run_of(&core, request).0.run().written.remember();
        };
        export();
        assert_eq!(stored(), None, "nothing was written there");
        std::fs::create_dir(&out).unwrap();
        export();
        assert_eq!(stored().as_deref(), out.to_str());
        assert_eq!(usable_folder(stored()).as_deref(), out.to_str());
        std::fs::remove_dir_all(&out).unwrap();
        assert_eq!(usable_folder(stored()), None, "the folder is gone");
        assert_eq!(usable_folder(Some("relative".to_owned())), None);
        assert_eq!(usable_folder(None), None);
        crate::ffi_core::core_shutdown();
        pl_render::export::resume();
    }

    #[test]
    fn an_rmdoc_holds_the_cached_files() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(84, 2, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let dest = root.path().join("notes.rmdoc");
        let (run, _notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Rmdoc, None, dest.clone()));
        assert_eq!(end(run), (true, "exported"));
        assert!(std::fs::read(&dest).unwrap().starts_with(b"PK"));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn typed_text_is_laid_out_by_the_pump_and_left_out_without_one() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(85, 2, true);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let stop = Arc::new(AtomicBool::new(false));
        let pump = fake_pump(Arc::clone(&stop), false);
        let dest = root.path().join("typed.pdf");
        let (run, _notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        assert_eq!(end(run), (true, "exported"));
        stop.store(true, Ordering::Release);
        assert_eq!(pump.join().unwrap(), 2, "one block per typed page");
        // Nobody lays anything out: the pages go without their text, and the result says so.
        let (mut run, _notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        run.layout_wait = Duration::from_millis(200);
        assert_eq!(end(run), (true, "textSkipped"));
        core.shutdown(Duration::from_millis(500));
    }

    /// Exports a typed notebook of `answers.len()` pages while a pump answers the n-th layout request
    /// only if `answers[n]`; the message id, and how many requests there were.
    fn with_answers(seed: u64, answers: &'static [bool]) -> (&'static str, usize) {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pages = u32::try_from(answers.len()).unwrap();
        let doc = notebook(seed, pages, true);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let stop = Arc::new(AtomicBool::new(false));
        let pump = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut asked = 0;
                while !stop.load(Ordering::Acquire) {
                    if let Some((id, _block)) = layout_queue().take() {
                        if answers[asked] {
                            layout_queue().submit(id, Vec::new(), Vec::new(), false);
                        }
                        asked += 1;
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                asked
            })
        };
        let (mut run, _notifier, _wake, _) = run_of(
            &core,
            request(&[doc.id], Format::Svg, None, root.path().join("typed.svg")),
        );
        run.layout_wait = Duration::from_millis(400);
        let (ok, message) = end(run);
        assert!(ok);
        stop.store(true, Ordering::Release);
        let asked = pump.join().unwrap();
        core.shutdown(Duration::from_millis(500));
        (message, asked)
    }

    #[test]
    fn a_run_gives_up_on_layouts_only_after_three_misses_in_a_row() {
        // E15 re-review R4: a busy moment of the GUI costs the pages it fell on, not the rest.
        assert_eq!(
            with_answers(122, &[false, false, true, false, false, true, true]),
            ("textSkipped", 7),
            "every page is asked for"
        );
        assert_eq!(
            with_answers(123, &[true, false, false, false, true, true]),
            ("textSkipped", 4),
            "nobody lays out any more: the rest does not wait"
        );
    }

    #[test]
    fn templates_that_do_not_come_hold_an_export_up_once_and_shortly() {
        // E15 re-review R5: an engine that holds the request back and answers nothing.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let template = |seed| {
            let mut doc = notebook(seed, 1, false);
            let name = format!("{}.template", doc.id.0);
            let json = format!(r#"{{"items":[],"seed":{seed}}}"#);
            doc.files.push((name, json.into_bytes()));
            doc
        };
        let templates = [template(124), template(125), template(126)];
        let pages = [0, 1, 2].map(|i| {
            // `PageSpec::template` is `&'static str`: the test leaks three short names.
            let name: &'static str = Box::leak(format!("{}:p", templates[i].id.0).into_boxed_str());
            let spec = PageSpec {
                strokes: 1,
                points_per_stroke: 4,
                layers: 1,
                text: false,
                template: name,
            };
            pl_format::fixtures::notebook(127 + i as u64, 1, &spec)
        });
        let docs: Vec<FixtureDoc> = templates.iter().chain(&pages).cloned().collect();
        install(&core, "mine", &docs, &[0, 1, 2].map(|i| templates[i].id));
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let (mut run, _notifier, _wake, _) = run_of(
            &core,
            request(
                &pages.each_ref().map(|d| d.id),
                Format::Pdf,
                None,
                out.clone(),
            ),
        );
        let asked = Arc::new(Mutex::new(Vec::new()));
        run.ask = {
            let asked = Arc::clone(&asked);
            Box::new(move |doc| {
                lock(&asked).push(doc);
                true
            })
        };
        run.template_wait.set(Duration::from_millis(600));
        let (tx, ended) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || tx.send(end(run)));
        assert_eq!(
            ended.recv_timeout(Duration::from_secs(20)),
            Ok((true, "templateLeftOut")),
            "the documents are complete, only their backgrounds are missing"
        );
        assert_eq!(names(&out).len(), 3);
        assert_eq!(
            *lock(&asked),
            [templates[0].id],
            "the time is the run's, not each template's"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_protected_pdf_asks_for_its_password_and_keeps_it() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = encrypted(86);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let dest = root.path().join("protected.pdf");
        let (run, notifier, wake, control) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        let running = std::thread::spawn(move || end(run));
        let asked = wait_for_question(&notifier, &wake);
        assert_eq!(asked, doc.id.0.hyphenated().to_string());
        assert!(control.answer(doc.id, given(PASSWORD)));
        assert_eq!(running.join().unwrap(), (true, "exported"));
        let bytes = std::fs::read(&dest).unwrap();
        assert!(
            bytes.windows(8).any(|w| w == b"/Encrypt"),
            "keep password protection (EXP-03)"
        );
        core.shutdown(Duration::from_millis(500));
    }

    fn given(password: &str) -> PasswordSlot {
        PasswordSlot::Given(Zeroizing::new(password.to_owned()))
    }

    #[test]
    fn a_wrong_password_says_so() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = encrypted(105);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let dest = root.path().join("protected.pdf");
        let (run, notifier, wake, control) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        let running = std::thread::spawn(move || end(run));
        wait_for_question(&notifier, &wake);
        assert!(control.answer(doc.id, given("not-it")));
        assert_eq!(running.join().unwrap(), (false, "wrongPassword"));
        assert!(!dest.exists());
        // Nobody waits any more: a late answer goes nowhere.
        assert!(!control.answer(doc.id, given(PASSWORD)));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_result_names_what_was_written() {
        // E15 review I3 and M7: the file, or the folder and the counts, as the run wrote them.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let (a, b) = (notebook(106, 2, false), notebook(107, 1, false));
        let missing = notebook(108, 1, false);
        install(
            &core,
            "mine",
            &[a.clone(), b.clone(), missing.clone()],
            &[missing.id],
        );
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let many = root.path().join("many");
        std::fs::create_dir(&many).unwrap();
        let run = |docs: &[DocId], format, dest: PathBuf| {
            let outcome = run_of(&core, request(docs, format, None, dest)).0.run();
            (outcome.message, outcome.written)
        };
        let written = |place: PathBuf, files, documents, requested| Written {
            place: Some(place),
            files,
            documents,
            requested,
            shortfall: Shortfall::Nothing,
            folder: if requested > 1 {
                many.clone()
            } else {
                out.clone()
            },
        };
        let one = out.join("one.pdf");
        assert_eq!(
            run(&[a.id], Format::Pdf, one.clone()),
            ("exported", written(one, 1, 1, 1))
        );
        // Two pages: files beside the chosen name, which is none of them.
        assert_eq!(
            run(&[a.id], Format::Png, out.join("pages.png")),
            ("exported", written(out.clone(), 2, 1, 1))
        );
        // One page: its own file, under the name it really got.
        std::fs::write(out.join("single-001.png"), b"mine").unwrap();
        assert_eq!(
            run(&[b.id], Format::Png, out.join("single.png")),
            ("exported", written(out.join("single (2)-001.png"), 1, 1, 1))
        );
        // One of three documents fails: the other two are written, and counted.
        assert_eq!(
            run(&[a.id, missing.id, b.id], Format::Pdf, many.clone()),
            ("notCached", written(many.clone(), 2, 2, 3))
        );
        assert_eq!(names(&many).len(), 2);
        // One file of several documents is still the folder's, not a single document's.
        let (_, one_of_two) = run(&[missing.id, b.id], Format::Rmdoc, many.clone());
        assert_eq!(one_of_two, written(many.clone(), 1, 1, 2));
        // Nothing written: no place.
        let (message, none) = run(&[missing.id], Format::Pdf, out.join("none.pdf"));
        assert_eq!(message, "notCached");
        assert_eq!((none.place, none.files, none.documents), (None, 0, 0));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn quitting_mid_export_stops_it_and_leaves_no_part_file() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(109, 80, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let (run, _notifier, _wake, control) = run_of(
            &core,
            request(&[doc.id], Format::Png, None, out.join("notes.png")),
        );
        let mut controller = ExportControllerRust::default();
        controller.control = control;
        let (tx, ended) = crossbeam_channel::bounded(1);
        core.rt.spawn_blocking(move || {
            let _ = tx.send(end(run));
        });
        let deadline = Instant::now() + WAIT;
        while !names(&out).iter().any(|n| n.ends_with(".part")) {
            assert!(Instant::now() < deadline, "no page was written");
            std::thread::sleep(Duration::from_millis(1));
        }
        // What main.cpp does: the singletons go, then the core stops.
        drop(controller);
        core.shutdown(Duration::from_millis(500));
        assert_eq!(
            ended.recv_timeout(WAIT).unwrap(),
            (false, "cancelled"),
            "the run stopped at a page boundary"
        );
        assert_eq!(names(&out), Vec::<String>::new());
    }

    #[test]
    fn quitting_during_a_long_page_leaves_no_file_and_keeps_finished_ones() {
        // E15 re-review R2: a page at 600 dpi takes longer than the moment core_shutdown waits.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        app_core::install(Arc::clone(&core));
        let doc = notebook(116, 12, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let out = root.path().join("out");
        std::fs::create_dir(&out).unwrap();
        // A finished export.
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(
                &[doc.id],
                Format::Svg,
                Some(vec![0, 1]),
                out.join("done.svg"),
            ),
        );
        assert_eq!(end(run), (true, "exported"));
        let done = ["done-001.svg", "done-002.svg"];
        assert_eq!(names(&out), done);
        // One that is at its second page.
        let mut long = request(&[doc.id], Format::Png, None, out.join("notes.png"));
        long.dpi = crate::logic::export::MAX_DPI;
        let (run, _notifier, _wake, control) = run_of(&core, long);
        let mut controller = ExportControllerRust::default();
        controller.control = control;
        let (tx, ended) = crossbeam_channel::bounded(1);
        core.rt.spawn_blocking(move || {
            let _ = tx.send(end(run));
        });
        let deadline = Instant::now() + WAIT;
        while !out.join("notes-002.png.part").exists() {
            assert!(Instant::now() < deadline, "no second page");
            std::thread::sleep(Duration::from_millis(1));
        }
        // What main.cpp does: the singletons go, then the core stops, then the process ends.
        drop(controller);
        crate::ffi_core::core_shutdown();
        assert_eq!(names(&out), done, "at the end of the process");
        assert_eq!(ended.recv_timeout(WAIT).unwrap(), (false, "cancelled"));
        assert_eq!(names(&out), done);
        // Other tests of this process (plain `cargo test`) export too.
        pl_render::export::resume();
    }

    #[test]
    fn a_skipped_password_leaves_the_document_out() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = encrypted(87);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let dest = root.path().join("protected.pdf");
        let (run, notifier, wake, control) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        let running = std::thread::spawn(move || end(run));
        wait_for_question(&notifier, &wake);
        assert!(control.answer(doc.id, PasswordSlot::Skipped));
        assert_eq!(running.join().unwrap(), (false, "passwordNeeded"));
        assert!(!dest.exists());
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn losing_the_store_mid_export_ends_it_and_lets_the_store_go() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = encrypted(88);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let (run, notifier, wake, _) = run_of(
            &core,
            request(&[doc.id], Format::Pdf, None, root.path().join("x.pdf")),
        );
        let running = std::thread::spawn(move || end(run));
        // The run waits for a password; the account changes (B6).
        wait_for_question(&notifier, &wake);
        install(&core, "other", &[], &[]);
        assert_eq!(running.join().unwrap(), (false, "storeGone"));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_cancelled_export_finishes_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(89, 2, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(&[doc.id], Format::Pdf, None, root.path().join("x.pdf")),
        );
        run.control.stop();
        assert_eq!(end(run), (false, "cancelled"));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn failures_have_their_ids() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        // No store at all.
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(
                &[DocId(uuid::Uuid::from_u128(1))],
                Format::Pdf,
                None,
                root.path().join("x.pdf"),
            ),
        );
        assert_eq!(end(run), (false, "failed"));
        let (cached, missing) = (notebook(90, 2, false), notebook(91, 2, false));
        install(
            &core,
            "mine",
            &[cached.clone(), missing.clone()],
            &[missing.id],
        );
        // A page past the end.
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(
                &[cached.id],
                Format::Pdf,
                Some(vec![7]),
                root.path().join("x.pdf"),
            ),
        );
        assert_eq!(end(run), (false, "pageOutOfRange"));
        // Not downloaded, and no sync engine to download it.
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(&[missing.id], Format::Pdf, None, root.path().join("y.pdf")),
        );
        assert_eq!(end(run), (false, "notCached"));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_request_is_measured_before_it_is_copied() {
        let id = QString::from("11111111-2222-4333-8444-555555555555");
        let ids = QStringList::from(&id);
        let page = |v: f64| QVariant::from(&v);
        let mut pages: QList<QVariant> = QList::default();
        pages.append(page(2.0));
        pages.append(page(0.0));
        let ok = request_of(
            &ids,
            &QString::from("pdf"),
            &pages,
            &QString::from("/nonexistent/out.pdf"),
            0,
            true,
        )
        .unwrap();
        assert_eq!(ok.pages, Some(vec![0, 2]));
        pages.append(page(1.5));
        assert_eq!(
            request_of(
                &ids,
                &QString::from("pdf"),
                &pages,
                &QString::from("/nonexistent/out.pdf"),
                0,
                true,
            ),
            Err(RequestError::BadDocument),
            "a page that is not a whole number"
        );
    }

    /// Puts the files of `doc` that `which` names in the cache, as if they had been downloaded.
    fn download(core: &Core, doc: &FixtureDoc, which: impl Fn(&str) -> bool) {
        let blobs = core.sync.blobs().unwrap();
        for (_, bytes) in doc.files.iter().filter(|(name, _)| which(name)) {
            blobs.put_verified(&Hash::of(bytes), bytes).unwrap();
        }
    }

    #[test]
    fn a_partial_download_is_not_taken_for_the_whole_document() {
        // E15 review I7: a document window's own request, for its first page, is answered while the
        // export's is held back.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(110, 3, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[doc.id]);
        let dest = root.path().join("notes.pdf");
        let (mut run, _notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Pdf, None, dest.clone()));
        let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        run.ask = {
            let (core, doc, asks) = (Arc::clone(&core), doc.clone(), Arc::clone(&asks));
            let first = doc
                .files
                .iter()
                .find(|(name, _)| name.ends_with(".rm"))
                .unwrap()
                .0
                .clone();
            Box::new(move |asked| {
                assert_eq!(asked, doc.id);
                let whole = asks.fetch_add(1, Ordering::AcqRel) > 0;
                download(&core, &doc, |name| {
                    whole || !name.ends_with(".rm") || name == first
                });
                core.sync.inject_event(SyncEvent::PayloadReady(asked));
                true
            })
        };
        assert_eq!(end(run), (true, "exported"));
        assert_eq!(asks.load(Ordering::Acquire), 2, "asked again for the rest");
        assert!(dest.exists());
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_download_ends_with_the_files_never_with_an_answer() {
        let doc = DocId(uuid::Uuid::from_u128(7));
        let other = DocId(uuid::Uuid::from_u128(8));
        let wait = Duration::from_secs(20);
        // Runs one wait: `steps[n]` is what the n-th question brings (files that came, the engine's
        // answer); past the end the last step repeats. The result and how often it asked.
        let play = |files: usize, steps: &[(usize, Option<bool>)]| {
            let (tx, events) = crossbeam_channel::unbounded();
            let answers = Answers {
                flags: Arc::default(),
                events,
            };
            // Old answers, from before the first question.
            tx.send((doc, false)).unwrap();
            tx.send((doc, false)).unwrap();
            let (left, asks) = (std::cell::Cell::new(files), std::cell::Cell::new(0));
            let ask = |asked: DocId| {
                assert_eq!(asked, doc);
                let (came, answer) = steps[asks.get().min(steps.len() - 1)];
                asks.set(asks.get() + 1);
                left.set(left.get() - came);
                tx.send((other, false)).unwrap();
                if let Some(ok) = answer {
                    tx.send((doc, ok)).unwrap();
                }
                true
            };
            let missing = || Ok(left.get());
            let control = Control::default();
            let ended = await_files(doc, &missing, &ask, &answers, &control, wait);
            (ended, asks.get())
        };
        assert_eq!(play(0, &[(0, None)]), (Ok(()), 0), "nothing to wait for");
        assert_eq!(play(3, &[(3, Some(true))]), (Ok(()), 1));
        assert_eq!(
            play(3, &[(1, Some(true)), (2, Some(true))]),
            (Ok(()), 2),
            "a partial answer"
        );
        assert_eq!(
            play(3, &[(0, Some(false)), (3, Some(true))]),
            (Ok(()), 2),
            "the window's own request failed, the export's did not"
        );
        assert_eq!(
            play(3, &[(1, Some(false))]).0,
            Ok(()),
            "every failure brought files: it goes on"
        );
        assert_eq!(
            play(3, &[(0, Some(false))]),
            (Err(FetchEnd::Failed), 2),
            "twice in a row without a file"
        );
        assert_eq!(
            play(3, &[(0, Some(true))]),
            (Err(FetchEnd::Failed), 4),
            "\"ready\" without the files is not trusted for ever"
        );
        assert_eq!(
            play(3, &[(3, None)]),
            (Ok(()), 1),
            "an answer that was dropped: the files are looked at"
        );
        // Nobody to ask, a cancelled export, a catalogue that cannot be read.
        let (_tx, events) = crossbeam_channel::unbounded();
        let answers = Answers {
            flags: Arc::default(),
            events,
        };
        let control = Control::default();
        let one = || Ok(1);
        assert_eq!(
            await_files(doc, &one, &|_| false, &answers, &control, wait),
            Err(FetchEnd::Failed)
        );
        assert_eq!(
            await_files(doc, &|| Err("failed"), &|_| true, &answers, &control, wait),
            Err(FetchEnd::Plan("failed"))
        );
        control.stop();
        assert_eq!(
            await_files(doc, &one, &|_| true, &answers, &control, wait),
            Err(FetchEnd::Cancelled)
        );
        // The limit on the whole wait.
        let control = Control::default();
        assert_eq!(
            await_files(
                doc,
                &one,
                &|_| true,
                &answers,
                &control,
                Duration::from_millis(1)
            ),
            Err(FetchEnd::Failed)
        );
    }

    #[test]
    fn an_rmdoc_fetches_files_a_drawing_does_not_need() {
        // E15 review I6: only the .pagedata is missing, which no drawing reads.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let mut doc = notebook(111, 1, false);
        let pagedata = format!("{}.pagedata", doc.id.0);
        let preview = format!("{}.thumbnails/0.jpg", doc.id.0);
        doc.files.push((pagedata.clone(), b"Blank\n".to_vec()));
        doc.files.push((preview.clone(), b"preview".to_vec()));
        install(&core, "mine", std::slice::from_ref(&doc), &[doc.id]);
        download(&core, &doc, |name| name != pagedata && name != preview);
        let dest = root.path().join("notes.rmdoc");
        let (mut run, _notifier, _wake, _) =
            run_of(&core, request(&[doc.id], Format::Rmdoc, None, dest.clone()));
        run.ask = {
            let (core, doc, pagedata) = (Arc::clone(&core), doc.clone(), pagedata.clone());
            Box::new(move |asked| {
                download(&core, &doc, |name| name == pagedata);
                core.sync.inject_event(SyncEvent::PayloadReady(asked));
                true
            })
        };
        assert_eq!(end(run), (true, "exported"));
        let bundle = pl_format::rmdoc::read_rmdoc(&std::fs::read(&dest).unwrap()).unwrap();
        let names: Vec<&String> = bundle.iter().map(|(name, _)| name).collect();
        assert!(names.contains(&&pagedata), "{names:?}");
        assert!(
            !names.contains(&&preview),
            "previews are left out: {names:?}"
        );
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn an_export_leaves_the_background_pool_to_the_sessions() {
        // E15 review I10: below 8 cores that pool has one thread, which document sessions need.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(112, 2, false);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let (release, held) = crossbeam_channel::bounded::<()>(0);
        for _ in 0..core.background.current_num_threads() {
            let held = held.clone();
            core.background.spawn(move || {
                let _ = held.recv();
            });
        }
        let (tx, ended) = crossbeam_channel::bounded(1);
        let runs: Vec<Run> = [
            (Format::Pdf, "a.pdf"),
            (Format::Png, "a.png"),
            (Format::Rmdoc, "a.rmdoc"),
        ]
        .into_iter()
        .map(|(format, name)| {
            run_of(
                &core,
                request(&[doc.id], format, None, root.path().join(name)),
            )
            .0
        })
        .collect();
        std::thread::spawn(move || {
            for run in runs {
                let _ = tx.send(end(run));
            }
        });
        for _ in 0..3 {
            assert_eq!(
                ended.recv_timeout(Duration::from_secs(20)),
                Ok((true, "exported")),
                "an export waits for the background pool"
            );
        }
        drop(release);
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_template_is_fetched_and_one_that_does_not_come_is_said() {
        // E15 review I9: nothing else in the app downloads a template document.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let mut template = notebook(113, 1, false);
        template.files.push((
            format!("{}.template", template.id.0),
            br#"{"items":[{"type":"path","data":["M",0,100,"L",1404,100]}]}"#.to_vec(),
        ));
        // `PageSpec::template` is `&'static str`: the test leaks one short name.
        let name: &'static str = Box::leak(format!("{}:p", template.id.0).into_boxed_str());
        let page = pl_format::fixtures::notebook(
            114,
            1,
            &PageSpec {
                strokes: 1,
                points_per_stroke: 4,
                layers: 1,
                text: false,
                template: name,
            },
        );
        install(
            &core,
            "mine",
            &[template.clone(), page.clone()],
            &[template.id],
        );
        let export = |ask: Option<Ask>| {
            let (mut run, _notifier, _wake, _) = run_of(
                &core,
                request(&[page.id], Format::Pdf, None, root.path().join("x.pdf")),
            );
            if let Some(ask) = ask {
                run.ask = ask;
            }
            end(run)
        };
        assert_eq!(
            export(None),
            (true, "templateLeftOut"),
            "no engine: the page goes without its template, and the result says so"
        );
        let ask: Ask = {
            let (core, template) = (Arc::clone(&core), template.clone());
            Box::new(move |asked| {
                assert_eq!(asked, template.id, "the template document, nothing else");
                download(&core, &template, |_| true);
                core.sync.inject_event(SyncEvent::PayloadReady(asked));
                true
            })
        };
        assert_eq!(export(Some(ask)), (true, "exported"));
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn text_the_layout_cut_is_said() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(115, 1, true);
        install(&core, "mine", std::slice::from_ref(&doc), &[]);
        let stop = Arc::new(AtomicBool::new(false));
        let pump = fake_pump(Arc::clone(&stop), true);
        let (run, _notifier, _wake, _) = run_of(
            &core,
            request(&[doc.id], Format::Pdf, None, root.path().join("x.pdf")),
        );
        assert_eq!(end(run), (true, "incomplete"));
        stop.store(true, Ordering::Release);
        assert_eq!(pump.join().unwrap(), 1);
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn the_strongest_result_of_several_documents_wins() {
        // E15 re-review R3: whatever the order of the documents.
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let page = |seed, text, template| {
            pl_format::fixtures::notebook(
                seed,
                1,
                &PageSpec {
                    strokes: 1,
                    points_per_stroke: 4,
                    layers: 1,
                    text,
                    template,
                },
            )
        };
        let (plain, planner, typed) = (
            page(117, false, "Blank"),
            page(118, false, "P Isometric"),
            page(119, true, "Blank"),
        );
        let missing = page(120, false, "Blank");
        let protected = encrypted(121);
        let docs = [&plain, &planner, &typed, &missing, &protected].map(Clone::clone);
        install(&core, "mine", &docs, &[missing.id]);
        let stop = Arc::new(AtomicBool::new(false));
        let pump = fake_pump(Arc::clone(&stop), true);
        let export = |docs: &[DocId]| {
            let out = tempfile::tempdir_in(root.path()).unwrap();
            let (run, notifier, wake, control) = run_of(
                &core,
                request(docs, Format::Svg, None, out.path().to_owned()),
            );
            let asks = docs.contains(&protected.id);
            let running = std::thread::spawn(move || run.run());
            if asks {
                wait_for_question(&notifier, &wake);
                assert!(control.answer(protected.id, PasswordSlot::Skipped));
            }
            let outcome = running.join().unwrap();
            let written = outcome.written;
            assert_eq!(written.place.as_deref(), Some(out.path()));
            (
                outcome.ok,
                outcome.message,
                written.documents,
                written.shortfall,
            )
        };
        let (a, b, c, d, e) = (plain.id, planner.id, typed.id, missing.id, protected.id);
        assert_eq!(
            export(&[a, b]),
            (true, "templateLeftOut", 2, Shortfall::TemplateLeftOut)
        );
        for docs in [[a, b, c], [c, b, a]] {
            assert_eq!(
                export(&docs),
                (true, "incomplete", 3, Shortfall::Incomplete)
            );
        }
        // A document that failed, or was left out, is told first; what the others lack is kept too.
        assert_eq!(
            export(&[c, d]),
            (false, "notCached", 1, Shortfall::Incomplete)
        );
        assert_eq!(
            export(&[b, e]),
            (false, "passwordNeeded", 1, Shortfall::TemplateLeftOut)
        );
        for docs in [[a, d, e], [e, a, d]] {
            assert_eq!(
                export(&docs),
                (false, "notCached", 1, Shortfall::Nothing),
                "a failure is told before a document left out on purpose"
            );
        }
        stop.store(true, Ordering::Release);
        pump.join().unwrap();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn planning_errors_have_their_message_ids() {
        for (error, id) in [
            (PlanError::NotFound, "failed"),
            (PlanError::NotCached(vec![]), "notCached"),
            (PlanError::Unreadable, "failed"),
            (PlanError::PageOutOfRange(3), "pageOutOfRange"),
            (PlanError::TooLarge, "tooLarge"),
            (PlanError::Cancelled, "cancelled"),
        ] {
            assert_eq!(plan_error_id(&error), id, "{error:?}");
        }
    }

    /// Waits for the run's password question; the document id asked about.
    fn wait_for_question(notifier: &GuiNotifier<ExportMsg>, wake: &Receiver<()>) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let mut messages = Vec::new();
            notifier.drain_into(&mut messages);
            for message in messages {
                if let ExportMsg::NeedPassword { doc, .. } = message {
                    return doc;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(wake.recv_timeout(left).is_ok(), "no password question");
        }
    }
}
