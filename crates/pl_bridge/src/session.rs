// SPDX-License-Identifier: AGPL-3.0-or-later
//! `DocumentSession` (contract C7 + CR-E1-8 + CR-E1-19): one open document, created per window by
//! `WindowManager`. A thin shell over `logic::session`: its `SessionDriver` runs on the background
//! pool, one call at a time in submission order (`SerialJobs`), never locked on the GUI thread;
//! each call's commands go to the render pool and the sync engine, its page descriptions, Info,
//! Methods templates and find highlights to the `SessionLink` the canvas reads, and its view to the
//! GUI through the session's notifier.
use core::pin::Pin;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QList, QMap, QMapPair_QString_QVariant, QString, QVariant};
use pl_format::ids::DocId;
use pl_render::geom::DocKey;
use pl_render::pool::RenderEvent;
use pl_store::paths::AccountPaths;
use pl_sync::engine::{SyncEvent, SyncNotice};
use zeroize::Zeroizing;

use crate::app_core::render_router::RenderSink;
use crate::app_core::session_link::{self, SessionLink};
use crate::app_core::{self, Core};
use crate::logic::SettingsAccess;
use crate::logic::session::{
    self as logic, DriverCmd, LayerRow, PoolCmd, SerialJobs, SessionDriver, SessionView,
};
use crate::notify::{GuiNotifier, GuiSender};

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qlist.h");
        /// QVariantList.
        type QList_QVariant = cxx_qt_lib::QList<cxx_qt_lib::QVariant>;
        include!("cxx-qt-lib/qmap.h");
        /// QVariantMap.
        type QMap_QString_QVariant = cxx_qt_lib::QMap<cxx_qt_lib::QMapPair_QString_QVariant>;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qml_uncreatable]
        #[qproperty(u64, session_id, cxx_name = "sessionId", READ, NOTIFY)]
        #[qproperty(QString, doc_id, cxx_name = "docId", READ, NOTIFY)]
        #[qproperty(QString, title, READ, NOTIFY)]
        #[qproperty(QString, parent_name, cxx_name = "parentName", READ, NOTIFY)]
        #[qproperty(i32, page_count, cxx_name = "pageCount", READ, NOTIFY)]
        #[qproperty(i32, current_page, cxx_name = "currentPage", READ, NOTIFY)]
        #[qproperty(QString, status_text, cxx_name = "statusText", READ, NOTIFY)]
        #[qproperty(QString, message_id, cxx_name = "messageId", READ, NOTIFY)]
        #[qproperty(QString, state, READ, NOTIFY)]
        #[qproperty(i32, download_done, cxx_name = "downloadDone", READ, NOTIFY)]
        #[qproperty(i32, download_total, cxx_name = "downloadTotal", READ, NOTIFY)]
        #[qproperty(QString, find_text, cxx_name = "findText", READ, NOTIFY)]
        #[qproperty(bool, find_page_only, cxx_name = "findPageOnly", READ, NOTIFY)]
        #[qproperty(i32, find_count, cxx_name = "findCount", READ, NOTIFY)]
        #[qproperty(i32, find_index, cxx_name = "findIndex", READ, NOTIFY)]
        #[qproperty(QString, find_scanning, cxx_name = "findScanning", READ, NOTIFY)]
        // A page had more matches than shown (C4 round 2); a `//` comment, so it documents nothing else.
        #[qproperty(bool, find_truncated, cxx_name = "findTruncated", READ, NOTIFY)]
        // The current hit (E14): its page (0-based) and its place among that page's hits, the index of its quad in
        // the canvas's find quads or of its typed-text hit; -1 without one. findHitOrdinalChanged is also emitted
        // when findNext/findPrev moves to the same hit again (one hit), so the canvas shows it again.
        #[qproperty(i32, find_hit_page, cxx_name = "findHitPage", READ, NOTIFY)]
        #[qproperty(i32, find_hit_ordinal, cxx_name = "findHitOrdinal", READ, NOTIFY)]
        #[qproperty(QList_QVariant, layers, READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, page_info, cxx_name = "pageInfo", READ, NOTIFY)]
        #[qproperty(QMap_QString_QVariant, doc_info, cxx_name = "docInfo", READ, NOTIFY)]
        #[qproperty(bool, has_typed_text, cxx_name = "hasTypedText", READ, NOTIFY)]
        #[qproperty(bool, template_hidden, cxx_name = "templateHidden", READ, NOTIFY)]
        #[qproperty(QString, tray_state, cxx_name = "trayState", READ, WRITE = set_tray_state, NOTIFY)]
        #[qproperty(QString, inspector_state, cxx_name = "inspectorState", READ, WRITE = set_inspector_state, NOTIFY)]
        // CR-E1-19: the document's thumbnail revision (CA57), so QML evaluates `thumbSource` again
        // when a page thumbnail that waited for the payload or the Info can be requested again.
        #[qproperty(i32, thumb_revision, cxx_name = "thumbRevision", READ, NOTIFY)]
        // CR-E16-1: the current page's typed text as plain text (at most 2,000 characters; "" without typed text),
        // the canvas's text alternative (spec §4.11).
        #[qproperty(QString, page_text, cxx_name = "pageText", READ, NOTIFY)]
        type DocumentSession = super::DocumentSessionRust;

        /// Setter of `trayState`.
        #[cxx_name = "setTrayState"]
        fn set_tray_state(self: Pin<&mut DocumentSession>, value: QString);
        /// Setter of `inspectorState`.
        #[cxx_name = "setInspectorState"]
        fn set_inspector_state(self: Pin<&mut DocumentSession>, value: QString);

        /// Opens a document of the library.
        #[qinvokable]
        fn open(self: Pin<&mut DocumentSession>, doc_id: &QString);
        /// Shows page `n` (0-based).
        #[qinvokable]
        #[cxx_name = "goToPage"]
        fn go_to_page(self: Pin<&mut DocumentSession>, n: i32);
        /// The password of a protected PDF (cleared from the field by the caller).
        #[qinvokable]
        #[cxx_name = "submitPassword"]
        fn submit_password(self: Pin<&mut DocumentSession>, text: &QString);
        /// Starts a search (`page_only`: the current page only).
        #[qinvokable]
        fn find(self: Pin<&mut DocumentSession>, text: &QString, page_only: bool);
        /// The next hit.
        #[qinvokable]
        #[cxx_name = "findNext"]
        fn find_next(self: Pin<&mut DocumentSession>);
        /// The previous hit.
        #[qinvokable]
        #[cxx_name = "findPrev"]
        fn find_prev(self: Pin<&mut DocumentSession>);
        /// Ends the search.
        #[qinvokable]
        #[cxx_name = "closeFind"]
        fn close_find(self: Pin<&mut DocumentSession>);
        /// Shows or hides layer `index`.
        #[qinvokable]
        #[cxx_name = "setLayerVisible"]
        fn set_layer_visible(self: Pin<&mut DocumentSession>, index: i32, on: bool);
        /// Hides or shows the page template.
        #[qinvokable]
        #[cxx_name = "setTemplateHidden"]
        fn set_template_hidden(self: Pin<&mut DocumentSession>, on: bool);
        /// The thumbnail URL of `page` (`image://thumb/...`, CA29).
        #[qinvokable]
        #[cxx_name = "thumbSource"]
        fn thumb_source(self: &DocumentSession, page: i32) -> QString;
        /// Retries a failed open or download.
        #[qinvokable]
        fn retry(self: Pin<&mut DocumentSession>);
        /// Closes the session.
        #[qinvokable]
        fn close(self: Pin<&mut DocumentSession>);
        /// The current page changed.
        #[qsignal]
        #[cxx_name = "pageChanged"]
        fn page_changed(self: Pin<&mut DocumentSession>);
        /// A short notice (`action`: an optional action id).
        #[qsignal]
        fn toast(self: Pin<&mut DocumentSession>, text: QString, action: QString);
        /// The first page can be drawn.
        #[qsignal]
        #[cxx_name = "renderReady"]
        fn render_ready(self: Pin<&mut DocumentSession>);
        /// The window should close (the document went away).
        #[qsignal]
        #[cxx_name = "closeRequested"]
        fn close_requested(self: Pin<&mut DocumentSession>);
    }

    impl cxx_qt::Threading for DocumentSession {}
    impl cxx_qt::Initialize for DocumentSession {}
}

// The canvas reads the bits the logic sets: the two definitions must agree.
const _: () = assert!(
    session_link::HIDE_TEMPLATE == logic::HIDE_TEMPLATE
        && session_link::HIDE_TEXT == logic::HIDE_TEXT
        && session_link::HIDE_HIGHLIGHTS == logic::HIDE_HIGHLIGHTS
);

/// How often a running find checks for searches the pool dropped (VIEW-15; index deviation
/// "scans pages directly").
const FIND_RESEND_EVERY: Duration = Duration::from_secs(2);

/// How long a session of a paired account waits for the account's store, from its creation,
/// before it says why it cannot show the document: the sync hub probes for a new engine's store
/// for 10 s (`sync_hub::PROBE_FOR`); this adds a margin. A store that comes later still opens the
/// document.
const STORE_GRACE: Duration = Duration::from_secs(12);

/// The last known pairing state (CR-E1-11; E4 writes it): with no account known, a session
/// without a store says at once that Paperline is not paired.
const PAIRED_KEY: &str = "sync.paired";

/// How a session without a store waits for one.
#[derive(Clone, Copy)]
struct StoreWait {
    /// From the session's creation until it says why there is no document.
    grace: Duration,
    /// Whether the keyring has answered and can be read (the app: [`core_keyring_ready`]).
    keyring_ok: fn(&Core) -> bool,
}

/// The app's wait: [`STORE_GRACE`], and the keyring as the core knows it.
const APP_STORE_WAIT: StoreWait = StoreWait {
    grace: STORE_GRACE,
    keyring_ok: core_keyring_ready,
};

/// Whether the keyring can give the account's store: it has `answered` (`SecretsSlot`), and the
/// sync engine's `notice` is not B6f's `KeyringUnreadable` (which SyncStatus shows with the same
/// `keyringLocked` text).
fn keyring_ready(answered: bool, notice: Option<&SyncNotice>) -> bool {
    answered && notice != Some(&SyncNotice::KeyringUnreadable)
}

/// [`keyring_ready`] for the core: its keyring slot and its sync engine's current notice.
fn core_keyring_ready(core: &Core) -> bool {
    let status = core.sync.handle().map(|h| h.status());
    keyring_ready(
        core.secrets.get().is_some(),
        status.as_ref().and_then(|s| s.notice.as_ref()),
    )
}

/// What a paired session shows when its grace is over and still no store came: the keyring's
/// message while it has not answered or cannot be read (that is what holds the store back), else
/// "Unable to view".
fn no_store_message(keyring_ok: bool) -> &'static str {
    if keyring_ok {
        "unreadable"
    } else {
        "keyringLocked"
    }
}

/// What the workers send the GUI thread.
enum SessMsg {
    /// The driver's view after a call.
    View(Box<SessionView>),
    /// The canvas asked for a frame (`SessionLink::wake`).
    RenderReady,
    /// A thumbnail revision went up (`crate::thumbs::on_revision`).
    Thumbs,
    /// A find moved to a hit on this page (0-based), for page request `seq`.
    Page(u32, u64),
    /// A short notice: a message id of `logic::session::message_text`.
    Toast(&'static str),
}

/// Rust state behind `DocumentSession`.
#[derive(Default)]
pub struct DocumentSessionRust {
    session_id: u64,
    doc_id: QString,
    title: QString,
    parent_name: QString,
    page_count: i32,
    current_page: i32,
    status_text: QString,
    message_id: QString,
    state: QString,
    download_done: i32,
    download_total: i32,
    find_text: QString,
    find_page_only: bool,
    find_count: i32,
    find_index: i32,
    find_scanning: QString,
    find_truncated: bool,
    find_hit_page: i32,
    find_hit_ordinal: i32,
    layers: QList<QVariant>,
    page_info: QMap<QMapPair_QString_QVariant>,
    doc_info: QMap<QMapPair_QString_QVariant>,
    has_typed_text: bool,
    template_hidden: bool,
    tray_state: QString,
    inspector_state: QString,
    thumb_revision: i32,
    page_text: QString,
    // --- private ---
    core: Weak<Core>,
    notifier: Option<GuiNotifier<SessMsg>>,
    /// The session's shared state (its driver, its canvas link, its job queue); `None` until
    /// `open`.
    ctx: Option<Arc<Ctx>>,
    /// The view last applied (its rows and maps are compared by pointer before they are rebuilt).
    view: SessionView,
    /// The running find's re-send interval and its stop flag.
    find_timer: Option<(tokio::task::JoinHandle<()>, Arc<AtomicBool>)>,
    /// Bumped by every page request of the GUI (`goToPage`, `findNext`, `findPrev`): a find's move
    /// to a hit is shown only if no later request came, so the page never jumps back.
    page_seq: u64,
    /// Test seam (CR-E14-2): the driver's newest view as it came, before the override, and whether
    /// the view shown now has one.
    #[cfg(feature = "test-seams")]
    driver_view: SessionView,
    #[cfg(feature = "test-seams")]
    overridden: bool,
}

/// One session's shared state: what its pool jobs, its render sink and its subscriptions use.
/// Every driver call runs on the session's own [`SerialJobs`] queue, so the teardown that
/// `close` queues runs after every call queued before it.
struct Ctx {
    core: Weak<Core>,
    session_id: u64,
    doc: DocId,
    key: DocKey,
    link: Arc<SessionLink>,
    /// The driver: made once the account's store exists, dropped by the teardown or a store loss.
    driver: Mutex<Option<SessionDriver>>,
    sender: GuiSender<SessMsg>,
    jobs: SerialJobs,
    /// Set by `close`: a call still queued does nothing, and nothing reaches the render pool.
    closed: AtomicBool,
    /// The driver is gone (closed, or the store went): the find's re-send interval stops.
    driver_gone: AtomicBool,
    /// The account the driver was made for; `None` while the session waits for a store.
    captured: Mutex<Option<AccountPaths>>,
    /// The render sink, kept alive here (the router holds a `Weak`).
    sink: Mutex<Option<Arc<dyn RenderSink>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn qstring(s: &str) -> QString {
    QString::from(s)
}

fn to_i32(n: u32) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Milliseconds on a monotonic clock (the find's re-send stamps).
fn now_ms() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A string map for QML (outside strings pass unchanged: QML shows them as plain text).
fn string_map(pairs: &[(&'static str, String)]) -> QMap<QMapPair_QString_QVariant> {
    let mut map = QMap::<QMapPair_QString_QVariant>::default();
    for (key, value) in pairs {
        map.insert(qstring(key), QVariant::from(&qstring(value)));
    }
    map
}

/// The layer rows as `{kind, name, visible, toggleable, count}` maps (`count`: how many layers a
/// `more` row stands for, 0 otherwise).
fn layer_list(rows: &[LayerRow]) -> QList<QVariant> {
    let mut list = QList::<QVariant>::default();
    for row in rows {
        let mut item = QMap::<QMapPair_QString_QVariant>::default();
        item.insert(qstring("kind"), QVariant::from(&qstring(row.kind)));
        item.insert(qstring("name"), QVariant::from(&qstring(&row.name)));
        item.insert(qstring("visible"), QVariant::from(&row.visible));
        item.insert(qstring("toggleable"), QVariant::from(&row.toggleable));
        item.insert(qstring("count"), QVariant::from(&to_i32(row.count)));
        list.append(QVariant::from(&item));
    }
    list
}

impl Ctx {
    /// Starts a session for `doc`: its canvas link, render routing and subscriptions. The driver
    /// is made on `pool` once the account's store exists: at once when it does, else when it
    /// appears (at start-up the store opens after the keyring answers, so a reopened window
    /// waits for it instead of failing). Meanwhile the window never stays `loading` for ever: with
    /// no account known (`sync.paired` not set) it says at once that Paperline is not paired, and
    /// with one, once `wait.grace` from now is over with no store, it shows the keyring's message
    /// if the keyring has not answered or cannot be read, else "Unable to view". Either way a
    /// store that appears later still opens the document.
    fn start(
        core: &Arc<Core>,
        pool: Arc<rayon::ThreadPool>,
        session_id: u64,
        doc: DocId,
        sender: GuiSender<SessMsg>,
        wait: StoreWait,
    ) -> Arc<Ctx> {
        let key = core.render.next_key();
        let link = Arc::new(SessionLink::new(session_id, doc, key));
        core.sessions.register(session_id, &link);
        {
            let wake = sender.clone();
            *lock(&link.wake_canvas) = Some(Box::new(move || wake.send(SessMsg::RenderReady)));
        }
        let ctx = Arc::new(Ctx {
            core: Arc::downgrade(core),
            session_id,
            doc,
            key,
            link,
            driver: Mutex::new(None),
            sender,
            jobs: SerialJobs::new(pool),
            closed: AtomicBool::new(false),
            driver_gone: AtomicBool::new(false),
            captured: Mutex::new(None),
            sink: Mutex::new(None),
        });
        let sink: Arc<dyn RenderSink> = Arc::new(Sink(Arc::downgrade(&ctx)));
        core.render.route(key, Arc::downgrade(&sink));
        *lock(&ctx.sink) = Some(sink);
        // Payload answers for this document (B6f: a failure while the keyring cannot be read is
        // named, CA57). Each subscription ends itself once the session is closed (M4).
        let events = Arc::downgrade(&ctx);
        core.sync.on_event_while(Box::new(move |event| {
            let Some(ctx) = events
                .upgrade()
                .filter(|c| !c.closed.load(Ordering::Acquire))
            else {
                return false;
            };
            ctx.on_sync_event(event);
            true
        }));
        let stores = Arc::downgrade(&ctx);
        core.sync.on_store_while(Box::new(move |store| {
            let Some(ctx) = stores
                .upgrade()
                .filter(|c| !c.closed.load(Ordering::Acquire))
            else {
                return false;
            };
            ctx.on_store(store.is_some());
            true
        }));
        // CA57: page thumbnails that waited are requested again with a new revision.
        crate::thumbs::start(core);
        let alive = Arc::downgrade(&ctx);
        crate::thumbs::on_revision(Box::new(move || {
            match alive
                .upgrade()
                .filter(|c| !c.closed.load(Ordering::Acquire))
            {
                Some(ctx) => {
                    ctx.sender.send(SessMsg::Thumbs);
                    true
                }
                None => false,
            }
        }));
        if lock(&ctx.captured).is_none() {
            if core.settings.get_bool(PAIRED_KEY) == Some(true) {
                let waiting = Arc::downgrade(&ctx);
                core.rt.spawn(async move {
                    tokio::time::sleep(wait.grace).await;
                    if let Some(ctx) = waiting.upgrade() {
                        ctx.no_store(move |core| no_store_message((wait.keyring_ok)(core)));
                    }
                });
            } else {
                ctx.no_store(|_| "notPaired");
            }
        }
        ctx
    }

    /// No store came: the window shows `message(core)` (a `message_text` id) as an error, unless
    /// a store has come meanwhile (checked on the queue, after the job that made the driver from
    /// it).
    fn no_store(self: &Arc<Self>, message: impl FnOnce(&Core) -> &'static str + Send + 'static) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            if ctx.closed.load(Ordering::Acquire) || lock(&ctx.captured).is_some() {
                return;
            }
            let Some(core) = ctx.core.upgrade() else {
                return;
            };
            ctx.sender.send(SessMsg::View(Box::new(SessionView {
                state: "error",
                message: message(&core),
                ..SessionView::default()
            })));
        }));
    }

    /// A payload event of this document.
    fn on_sync_event(self: &Arc<Self>, event: &SyncEvent) {
        match event {
            SyncEvent::PayloadReady(doc) if *doc == self.doc => self.run(|d| d.on_payload(true)),
            SyncEvent::PayloadFailed(doc) if *doc == self.doc => {
                let keyring = self
                    .core
                    .upgrade()
                    .and_then(|core| core.sync.handle())
                    .is_some_and(|h| h.status().notice == Some(SyncNotice::KeyringUnreadable));
                self.run(move |d| d.on_payload_failed(keyring));
            }
            _ => {}
        }
    }

    /// The account's store appeared, went or changed (pump thread; at once on subscription). Before
    /// a driver exists the session waits for a store; afterwards (B6) the driver is dropped as soon
    /// as the store is not the one it was made for.
    fn on_store(self: &Arc<Self>, present: bool) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let now = core.sync.account_paths();
        let mut captured = lock(&self.captured);
        match (captured.as_ref(), now) {
            (None, Some(paths)) if present => {
                *captured = Some(paths.clone());
                drop(captured);
                self.make_driver(paths);
            }
            (None, _) => {}
            (Some(mine), now) => {
                if !logic::store_still_ours(mine, now.as_ref(), present) {
                    drop(captured);
                    self.lose_store();
                }
            }
        }
    }

    /// Makes the driver on the queue and opens the document, if the store is still the account's
    /// (an account switch can land between the store's appearance and this job: the store
    /// subscription then handles it, M5).
    fn make_driver(self: &Arc<Self>, captured: AccountPaths) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            if ctx.closed.load(Ordering::Acquire) {
                return;
            }
            let Some(core) = ctx.core.upgrade() else {
                return;
            };
            let (store, blobs) = (core.sync.store(), core.sync.blobs());
            let ours = logic::store_still_ours(
                &captured,
                core.sync.account_paths().as_ref(),
                store.is_some(),
            );
            let (true, Some(store), Some(blobs)) = (ours, store, blobs) else {
                return;
            };
            *lock(&ctx.driver) = Some(SessionDriver::new(
                ctx.doc,
                ctx.key,
                store,
                blobs,
                Arc::clone(&core.interactive),
            ));
            ctx.run_now(SessionDriver::open, true);
        }));
    }

    /// Runs `f` on the driver: on the queue, after every call submitted before it.
    fn run(
        self: &Arc<Self>,
        f: impl FnOnce(&mut SessionDriver) -> Vec<DriverCmd> + Send + 'static,
    ) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || ctx.run_now(f, true)));
    }

    /// A driver call: executes what it asks for, publishes its pages and highlights and (with
    /// `send_view`) sends its view. Nothing once the session is closed or the driver is gone.
    fn run_now(
        self: &Arc<Self>,
        f: impl FnOnce(&mut SessionDriver) -> Vec<DriverCmd>,
        send_view: bool,
    ) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut guard = lock(&self.driver);
        let Some(driver) = guard.as_mut() else {
            return;
        };
        let cmds = f(driver);
        self.execute(driver, cmds);
        self.publish(driver);
        if send_view {
            self.sender.send(SessMsg::View(Box::new(driver.view())));
        }
    }

    /// Runs the driver's commands against the sync engine and the render pool.
    fn execute(self: &Arc<Self>, driver: &mut SessionDriver, cmds: Vec<DriverCmd>) {
        let mut queue: VecDeque<DriverCmd> = cmds.into();
        while let Some(cmd) = queue.pop_front() {
            match cmd {
                DriverCmd::Fetch(pages) => {
                    match self.core.upgrade().and_then(|core| core.sync.handle()) {
                        Some(handle) => handle.fetch_payload(self.doc, pages),
                        // No sync engine (not paired): nothing can download the file.
                        None => queue.extend(driver.on_payload(false)),
                    }
                }
                DriverCmd::Pool(cmd) => self.pool(cmd),
                DriverCmd::ScanText => self.run(SessionDriver::scan_text),
                DriverCmd::RecordOpen(open) => self.run(move |d| {
                    // The local open record (LIB-16), in a call of its own: it waits on the
                    // catalogue's writer. Run only while the driver (and so its store) is alive.
                    match open
                        .store
                        .record_local_open(open.doc, open.page, open.at_ms)
                    {
                        Ok(()) => d.on_open_recorded(),
                        Err(_) => tracing::warn!("the local open record could not be written"),
                    }
                    Vec::new()
                }),
            }
        }
    }

    /// One render-pool call under the session's key; none once the session is closed.
    fn pool(&self, cmd: PoolCmd) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let key = self.key;
        core.render.with_pool(|pool| match cmd {
            PoolCmd::Open { path, password } => pool.open(key, path, password),
            PoolCmd::Close => pool.close(key),
            PoolCmd::Info => pool.request_info(key),
            PoolCmd::Search {
                page,
                needle,
                epoch,
            } => pool.request_search(key, page, needle, epoch),
        });
    }

    /// Hands the canvas what changed: the Info before the pages (CA43: no PDF-backed page without
    /// its Info), the Methods templates, the find highlights. The current page is the GUI's
    /// (`show_page`), so a driver call that lags behind never moves the canvas back.
    fn publish(&self, driver: &SessionDriver) {
        let link = &self.link;
        let mut changed = false;
        let pages = driver.descriptors();
        if !Arc::ptr_eq(&pages, &link.pages.load()) {
            // CR-E15-2: an export of this open document uses the password it opened with.
            link.publish_pdf(driver.pdf_info().map(Arc::new), driver.password());
            link.methods.store(driver.methods());
            link.pages.store(pages);
            changed = true;
        }
        let quads = driver.find_quads();
        if !Arc::ptr_eq(&quads, &link.find.load()) {
            link.find.store(quads);
            changed = true;
        }
        let hits = driver.find_text_hits();
        if !Arc::ptr_eq(&hits, &link.text_hits.load()) {
            link.text_hits.store(hits);
            changed = true;
        }
        if changed && let Some(canvas) = link.canvas() {
            canvas.pages_changed();
        }
    }

    /// Takes the driver away (its `StoreHandle`, its password) and closes the document in the pool.
    /// The canvas sees no page first, then no Info (CA43: never PDF-backed pages without Info).
    fn drop_driver(&self) {
        self.driver_gone.store(true, Ordering::Release);
        let driver = lock(&self.driver).take();
        drop(driver);
        if let Some(core) = self.core.upgrade() {
            core.render.unroute(self.key);
            core.render.with_pool(|pool| pool.close(self.key));
        }
        let link = &self.link;
        link.pages.store(Arc::new(Vec::new()));
        link.clear_pdf();
        link.find.store(Arc::default());
        link.text_hits.store(Arc::default());
        if let Some(canvas) = link.canvas() {
            canvas.pages_changed();
        }
    }

    /// The account's store went away or changed (B6): the driver is dropped, the document closed
    /// in the pool, and the window shows "Unable to view".
    fn lose_store(self: &Arc<Self>) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            if ctx.closed.load(Ordering::Acquire) {
                return;
            }
            let view = lock(&ctx.driver).as_ref().map(SessionDriver::view);
            ctx.drop_driver();
            let view = view.unwrap_or_default();
            ctx.sender.send(SessMsg::View(Box::new(SessionView {
                state: "error",
                message: "unreadable",
                title: view.title,
                parent_name: view.parent_name,
                doc_info: view.doc_info,
                ..SessionView::default()
            })));
        }));
    }

    /// Ends the session: every call still queued does nothing, and the teardown runs after them on
    /// the same queue (no `Open` can follow the `Close`): the driver, with its store and password,
    /// is dropped, the pool's workers drop the document and their copies of its password, and the
    /// session leaves the registry.
    fn close(self: &Arc<Self>) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.driver_gone.store(true, Ordering::Release);
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            ctx.drop_driver();
            *lock(&ctx.link.wake_canvas) = None;
            if let Some(core) = ctx.core.upgrade() {
                core.sessions.remove(ctx.session_id);
            }
            *lock(&ctx.sink) = None;
        }));
    }

    /// Retries a failed download. A refetch goes through the mirror's own retry (B4), which
    /// downloads the payload and answers with a payload event, so it is not also fetched; a
    /// retry that only reopens a cached PDF asks the mirror for nothing. With no sync engine the
    /// download fails at once and a toast says the Retry could not start.
    fn retry(self: &Arc<Self>) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            ctx.run_now(
                |d| {
                    let mut cmds = d.retry();
                    let refetch = cmds.iter().any(|c| matches!(c, DriverCmd::Fetch(_)));
                    if !refetch {
                        return cmds;
                    }
                    cmds.retain(|c| !matches!(c, DriverCmd::Fetch(_)));
                    match ctx.core.upgrade().and_then(|core| core.sync.handle()) {
                        Some(handle) => handle.retry(ctx.doc),
                        None => {
                            ctx.sender.send(SessMsg::Toast("downloadFailed"));
                            cmds.extend(d.on_payload(false));
                        }
                    }
                    cmds
                },
                true,
            );
        }));
    }

    /// One tick of the find's re-send interval: what the pool dropped is sent again. It sends no
    /// view (nothing it changes is shown) and says when the find no longer scans.
    fn reissue(self: &Arc<Self>, now: u64, moved: bool, stop: Arc<AtomicBool>) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            ctx.run_now(
                |d| {
                    let cmds = d.reissue_find(now, moved);
                    if d.find_scanning().is_none() {
                        stop.store(true, Ordering::Release);
                    }
                    cmds
                },
                false,
            );
        }));
    }
}

/// The session's render sink: the open and find answers go to the driver, the rest to the canvas.
struct Sink(Weak<Ctx>);

impl RenderSink for Sink {
    fn on_render(&self, event: RenderEvent) {
        let Some(ctx) = self
            .0
            .upgrade()
            .filter(|c| !c.closed.load(Ordering::Acquire))
        else {
            return;
        };
        match event {
            RenderEvent::Info { .. }
            | RenderEvent::NeedsPassword { .. }
            | RenderEvent::SearchHits { .. } => ctx.run(move |d| d.on_render(event)),
            RenderEvent::PageError { page, .. } => {
                // A search's error cannot be told from a tile's: the driver counts it for a search
                // in flight on that page, the canvas shows it.
                ctx.run(move |d| d.on_page_error(page));
                if let Some(canvas) = ctx.link.canvas() {
                    canvas.on_render(event);
                }
            }
            RenderEvent::Tile { .. } | RenderEvent::Text { .. } | RenderEvent::Links { .. } => {
                if let Some(canvas) = ctx.link.canvas() {
                    canvas.on_render(event);
                }
            }
        }
    }
}

impl qobject::DocumentSession {
    fn set_tray_state(mut self: Pin<&mut Self>, value: QString) {
        if self.tray_state != value {
            self.persist("tray", &value);
            self.as_mut().rust_mut().tray_state = value;
            self.tray_state_changed();
        }
    }

    fn set_inspector_state(mut self: Pin<&mut Self>, value: QString) {
        if self.inspector_state != value {
            self.persist("inspector", &value);
            self.as_mut().rust_mut().inspector_state = value;
            self.inspector_state_changed();
        }
    }

    /// Saves a panel state as `window.<doc id>.<what>` (§4.4.6).
    fn persist(&self, what: &str, value: &QString) {
        let (Some(core), Some(ctx)) = (self.core.upgrade(), self.ctx.as_ref()) else {
            return;
        };
        let key = format!("window.{}.{what}", ctx.doc.0.hyphenated());
        core.settings.set_str(&key, &value.to_string());
    }

    fn open(mut self: Pin<&mut Self>, doc_id: &QString) {
        if self.ctx.is_some() {
            return;
        }
        if self.doc_id != *doc_id {
            self.as_mut().rust_mut().doc_id = doc_id.clone();
            self.as_mut().doc_id_changed();
        }
        let text = doc_id.to_string();
        let sender = self.notifier.as_ref().map(GuiNotifier::sender);
        let (Some(core), Some(sender), Ok(uuid)) =
            (self.core.upgrade(), sender, uuid::Uuid::parse_str(&text))
        else {
            self.as_mut().apply_view(SessionView {
                state: "error",
                message: "unreadable",
                ..SessionView::default()
            });
            return;
        };
        let doc = DocId(uuid);
        // The panel states this window had (§4.4.6), set without saving them again.
        for (what, is_tray) in [("tray", true), ("inspector", false)] {
            let key = format!("window.{}.{what}", doc.0.hyphenated());
            if let Some(saved) = core.settings.get_str(&key) {
                let mut rust = self.as_mut().rust_mut();
                if is_tray {
                    rust.tray_state = qstring(&saved);
                } else {
                    rust.inspector_state = qstring(&saved);
                }
            }
        }
        self.as_mut().tray_state_changed();
        self.as_mut().inspector_state_changed();
        // Loading until the driver's first view (which waits for the account's store, I2).
        self.as_mut().apply_view(SessionView {
            state: "loading",
            ..SessionView::default()
        });
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            self.session_id,
            doc,
            sender,
            APP_STORE_WAIT,
        );
        // Test seam (CR-E14-2): a change of the overrides wakes the drain, which shows the
        // document's override (or, once cleared, the session's own view again).
        #[cfg(feature = "test-seams")]
        {
            let weak = Arc::downgrade(&ctx);
            crate::app_core::seams::on_override_while(Box::new(move || {
                weak.upgrade()
                    .filter(|c| !c.closed.load(Ordering::Acquire))
                    .map(|c| c.sender.poke())
                    .is_some()
            }));
        }
        self.as_mut().rust_mut().ctx = Some(ctx);
    }

    fn go_to_page(mut self: Pin<&mut Self>, n: i32) {
        let last = (self.page_count - 1).max(0);
        let n = n.clamp(0, last);
        if n == self.current_page {
            return;
        }
        self.as_mut().rust_mut().page_seq += 1;
        self.as_mut().show_page(n);
        let page = u32::try_from(n).unwrap_or(0);
        if let Some(ctx) = &self.ctx {
            ctx.run(move |d| {
                d.go_to_page(page);
                Vec::new()
            });
        }
    }

    /// Shows page `n`: `currentPage`, `pageChanged` and the canvas's current page.
    fn show_page(mut self: Pin<&mut Self>, n: i32) {
        if n == self.current_page {
            return;
        }
        self.as_mut().rust_mut().current_page = n;
        self.as_mut().current_page_changed();
        self.as_mut().page_changed();
        if let Some(ctx) = &self.ctx {
            ctx.link
                .current_page
                .store(u32::try_from(n).unwrap_or(0), Ordering::Release);
        }
    }

    fn submit_password(self: Pin<&mut Self>, text: &QString) {
        let password = Zeroizing::new(text.to_string());
        if let Some(ctx) = &self.ctx {
            ctx.run(move |d| d.submit_password(password));
        }
    }

    fn find(mut self: Pin<&mut Self>, text: &QString, page_only: bool) {
        self.as_mut().stop_find_timer();
        if self.find_text != *text {
            self.as_mut().rust_mut().find_text = text.clone();
            self.as_mut().find_text_changed();
        }
        if self.find_page_only != page_only {
            self.as_mut().rust_mut().find_page_only = page_only;
            self.as_mut().find_page_only_changed();
        }
        let (Some(ctx), Some(core)) = (self.ctx.clone(), self.core.upgrade()) else {
            return;
        };
        let needle = text.to_string();
        let empty = needle.is_empty();
        ctx.run(move |d| d.find(&needle, page_only));
        if empty {
            return;
        }
        // Searches can vanish without an answer (a full Prefetch lane, `MemoryMode::Pressure`):
        // every 2 s the driver sends again what waited 10 s, and everything in flight after a
        // memory-mode change. The interval ends with the find (a tick sees no scan left), on
        // `closeFind`, a new find, a store loss or when the session goes (M2).
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&ctx);
        let stopped = Arc::clone(&stop);
        let mut seen = core.render.mode_changes();
        let task = core.rt.spawn(async move {
            let mut interval = tokio::time::interval(FIND_RESEND_EVERY);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            interval.tick().await;
            loop {
                interval.tick().await;
                let Some(ctx) = weak.upgrade() else {
                    return;
                };
                if stopped.load(Ordering::Acquire) || ctx.driver_gone.load(Ordering::Acquire) {
                    return;
                }
                let Some(core) = ctx.core.upgrade() else {
                    return;
                };
                let changes = core.render.mode_changes();
                let moved = changes != seen;
                seen = changes;
                ctx.reissue(now_ms(), moved, Arc::clone(&stopped));
            }
        });
        self.as_mut().rust_mut().find_timer = Some((task, stop));
    }

    fn stop_find_timer(mut self: Pin<&mut Self>) {
        if let Some((task, stop)) = self.as_mut().rust_mut().find_timer.take() {
            stop.store(true, Ordering::Release);
            task.abort();
        }
    }

    fn find_next(self: Pin<&mut Self>) {
        self.move_to_hit(true);
    }

    fn find_prev(self: Pin<&mut Self>) {
        self.move_to_hit(false);
    }

    /// Moves to the next (or previous) hit; its page is shown unless a later page request came.
    fn move_to_hit(mut self: Pin<&mut Self>, forward: bool) {
        self.as_mut().rust_mut().page_seq += 1;
        let seq = self.page_seq;
        let Some(ctx) = self.ctx.clone() else {
            return;
        };
        let sender = ctx.sender.clone();
        ctx.run(move |d| {
            let page = if forward {
                d.find_next()
            } else {
                d.find_prev()
            };
            if let Some(page) = page {
                sender.send(SessMsg::Page(page, seq));
            }
            Vec::new()
        });
    }

    fn close_find(mut self: Pin<&mut Self>) {
        self.as_mut().stop_find_timer();
        if !self.find_text.is_empty() {
            self.as_mut().rust_mut().find_text = QString::default();
            self.as_mut().find_text_changed();
        }
        if let Some(ctx) = &self.ctx {
            ctx.link.find.store(Arc::default());
            ctx.link.text_hits.store(Arc::default());
            if let Some(canvas) = ctx.link.canvas() {
                canvas.pages_changed();
            }
            ctx.run(|d| {
                d.close_find();
                Vec::new()
            });
        }
    }

    fn set_layer_visible(self: Pin<&mut Self>, index: i32, on: bool) {
        let Some(ctx) = self.ctx.clone() else {
            return;
        };
        let hidden = ctx.link.hidden.load(Ordering::Acquire);
        if let Some(bits) = logic::toggle_layer(&self.view.layers, index, on, hidden) {
            self.set_hidden(&ctx, bits);
        }
    }

    fn set_template_hidden(self: Pin<&mut Self>, on: bool) {
        let Some(ctx) = self.ctx.clone() else {
            return;
        };
        let hidden = ctx.link.hidden.load(Ordering::Acquire);
        let bits = if on {
            hidden | logic::HIDE_TEMPLATE
        } else {
            hidden & !logic::HIDE_TEMPLATE
        };
        self.set_hidden(&ctx, bits);
    }

    /// New view-local `HIDE_*` bits: the canvas redraws, the driver lists the layers again.
    fn set_hidden(mut self: Pin<&mut Self>, ctx: &Arc<Ctx>, bits: u8) {
        if ctx.link.hidden.swap(bits, Ordering::AcqRel) == bits {
            return;
        }
        let template = bits & logic::HIDE_TEMPLATE != 0;
        if self.template_hidden != template {
            self.as_mut().rust_mut().template_hidden = template;
            self.as_mut().template_hidden_changed();
        }
        if let Some(canvas) = ctx.link.canvas() {
            canvas.pages_changed();
        }
        ctx.run(move |d| {
            d.set_hidden(bits);
            Vec::new()
        });
    }

    fn thumb_source(&self, page: i32) -> QString {
        let (Some(ctx), Ok(index)) = (&self.ctx, usize::try_from(page)) else {
            return QString::default();
        };
        let pages = ctx.link.pages.load();
        let Some(desc) = pages.get(index) else {
            return QString::default();
        };
        qstring(&logic::page_thumb_url(
            &ctx.doc,
            &desc.page,
            crate::thumbs::revision(&ctx.doc),
        ))
    }

    fn retry(self: Pin<&mut Self>) {
        if let Some(ctx) = &self.ctx {
            ctx.retry();
        }
    }

    fn close(self: Pin<&mut Self>) {
        self.close_requested();
    }

    /// Applies what the workers sent since the last frame (GUI thread).
    fn drain_gui(mut self: Pin<&mut Self>) {
        let mut messages = Vec::new();
        match &self.notifier {
            Some(notifier) => notifier.drain_into(&mut messages),
            None => return,
        }
        let (mut view, mut ready, mut thumbs, mut page) = (None, false, false, None);
        let mut toasts = Vec::new();
        for message in messages {
            match message {
                SessMsg::View(v) => view = Some(v),
                SessMsg::RenderReady => ready = true,
                SessMsg::Thumbs => thumbs = true,
                // Only the move of the latest page request; an older one would jump back.
                SessMsg::Page(p, seq) if seq == self.page_seq => page = Some(p),
                SessMsg::Page(..) => {}
                SessMsg::Toast(id) => toasts.push(id),
            }
        }
        let (shown, seam_page) = self.as_mut().shown_view(view.map(|v| *v));
        if let Some(view) = shown {
            self.as_mut().apply_view(view);
        }
        if let Some(page) = page {
            self.as_mut().show_page(to_i32(page));
        }
        if let Some(page) = seam_page {
            let last = (self.page_count - 1).max(0);
            self.as_mut().show_page(to_i32(page).min(last));
        }
        if thumbs {
            let revision = self
                .ctx
                .as_ref()
                .map_or(0, |ctx| to_i32(crate::thumbs::revision(&ctx.doc)));
            if revision != self.thumb_revision {
                self.as_mut().rust_mut().thumb_revision = revision;
                self.as_mut().thumb_revision_changed();
            }
        }
        if ready {
            self.as_mut().render_ready();
        }
        for id in toasts {
            self.as_mut()
                .toast(qstring(logic::message_text(id)), QString::default());
        }
    }

    /// The view to show: the newest one the driver sent, as it is. With the test seams, a
    /// document's override goes on top of the driver's newest view (also when a change of the
    /// overrides woke the drain without one), and the view is shown again once the override is
    /// cleared; the second value is the override's `currentPage`, if it names one (CR-E14-2).
    #[cfg(feature = "test-seams")]
    fn shown_view(
        mut self: Pin<&mut Self>,
        newest: Option<SessionView>,
    ) -> (Option<SessionView>, Option<u32>) {
        if let Some(view) = &newest {
            self.as_mut().rust_mut().driver_view = view.clone();
        }
        let seam = self.ctx.as_ref().and_then(|ctx| {
            crate::app_core::seams::session_override(&ctx.doc.0.hyphenated().to_string())
        });
        let was = std::mem::replace(&mut self.as_mut().rust_mut().overridden, seam.is_some());
        match seam {
            Some(json) => {
                let mut view = self.driver_view.clone();
                logic::apply_session_override(&mut view, &json);
                let page = json
                    .get("currentPage")
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
                (Some(view), page)
            }
            None if was => (Some(self.driver_view.clone()), None),
            None => (newest, None),
        }
    }

    /// The view to show: the newest one the driver sent, as it is (no test seams).
    #[cfg(not(feature = "test-seams"))]
    fn shown_view(
        self: Pin<&mut Self>,
        newest: Option<SessionView>,
    ) -> (Option<SessionView>, Option<u32>) {
        (newest, None)
    }

    /// Sets every property the view changes and emits its signal. The info maps and the layer rows
    /// are compared by pointer: the driver shares them until what they show changes (I5).
    fn apply_view(mut self: Pin<&mut Self>, view: SessionView) {
        let state = qstring(view.state);
        if self.state != state {
            self.as_mut().rust_mut().state = state;
            self.as_mut().state_changed();
        }
        let message = qstring(view.message);
        if self.message_id != message {
            self.as_mut().rust_mut().message_id = message;
            self.as_mut().message_id_changed();
        }
        let status = qstring(&logic::status_text(&view));
        if self.status_text != status {
            self.as_mut().rust_mut().status_text = status;
            self.as_mut().status_text_changed();
        }
        if view.title != self.view.title {
            self.as_mut().rust_mut().title = qstring(&view.title);
            self.as_mut().title_changed();
        }
        if view.parent_name != self.view.parent_name {
            self.as_mut().rust_mut().parent_name = qstring(&view.parent_name);
            self.as_mut().parent_name_changed();
        }
        let count = to_i32(view.page_count);
        if self.page_count != count {
            self.as_mut().rust_mut().page_count = count;
            self.as_mut().page_count_changed();
        }
        let (done, total) = (to_i32(view.download.0), to_i32(view.download.1));
        if self.download_done != done {
            self.as_mut().rust_mut().download_done = done;
            self.as_mut().download_done_changed();
        }
        if self.download_total != total {
            self.as_mut().rust_mut().download_total = total;
            self.as_mut().download_total_changed();
        }
        let (hit_page, hit_ordinal) = view
            .find_hit
            .map_or((-1, -1), |(page, ordinal)| (to_i32(page), to_i32(ordinal)));
        if self.find_hit_page != hit_page {
            self.as_mut().rust_mut().find_hit_page = hit_page;
            self.as_mut().find_hit_page_changed();
        }
        if self.find_hit_ordinal != hit_ordinal {
            self.as_mut().rust_mut().find_hit_ordinal = hit_ordinal;
            self.as_mut().find_hit_ordinal_changed();
        } else if hit_ordinal >= 0 && view.find_moves != self.view.find_moves {
            // findNext/findPrev moved to the same hit (the only one): the canvas shows it again.
            self.as_mut().find_hit_ordinal_changed();
        }
        let found = to_i32(view.find_count);
        if self.find_count != found {
            self.as_mut().rust_mut().find_count = found;
            self.as_mut().find_count_changed();
        }
        let index = view.find_index.map_or(0, to_i32);
        if self.find_index != index {
            self.as_mut().rust_mut().find_index = index;
            self.as_mut().find_index_changed();
        }
        let scanning = qstring(&logic::scanning_text(&view));
        if self.find_scanning != scanning {
            self.as_mut().rust_mut().find_scanning = scanning;
            self.as_mut().find_scanning_changed();
        }
        if self.find_truncated != view.find_truncated {
            self.as_mut().rust_mut().find_truncated = view.find_truncated;
            self.as_mut().find_truncated_changed();
        }
        if self.has_typed_text != view.has_typed_text {
            self.as_mut().rust_mut().has_typed_text = view.has_typed_text;
            self.as_mut().has_typed_text_changed();
        }
        if !Arc::ptr_eq(&view.page_info, &self.view.page_info) {
            self.as_mut().rust_mut().page_info = string_map(&view.page_info);
            self.as_mut().page_info_changed();
        }
        if !Arc::ptr_eq(&view.doc_info, &self.view.doc_info) {
            self.as_mut().rust_mut().doc_info = string_map(&view.doc_info);
            self.as_mut().doc_info_changed();
        }
        if !Arc::ptr_eq(&view.layers, &self.view.layers) {
            self.as_mut().rust_mut().layers = layer_list(&view.layers);
            self.as_mut().layers_changed();
        }
        if view.page_text != self.view.page_text {
            self.as_mut().rust_mut().page_text = qstring(&view.page_text);
            self.as_mut().page_text_changed();
        }
        self.as_mut().rust_mut().view = view;
    }
}

impl cxx_qt::Initialize for qobject::DocumentSession {
    /// Takes a session id and the notifier; `open` does the rest.
    fn initialize(mut self: Pin<&mut Self>) {
        let Some(core) = app_core::current() else {
            tracing::error!("DocumentSession: no core");
            return;
        };
        let id = core.sessions.next_id();
        let thread = self.qt_thread();
        let notifier = GuiNotifier::new(Box::new(move || {
            thread
                .queue(|mut session| session.as_mut().drain_gui())
                .is_ok()
        }));
        {
            let mut rust = self.as_mut().rust_mut();
            rust.session_id = id;
            rust.core = Arc::downgrade(&core);
            rust.notifier = Some(notifier);
            rust.find_hit_page = -1;
            rust.find_hit_ordinal = -1;
        }
        self.as_mut().session_id_changed();
    }
}

impl Drop for DocumentSessionRust {
    /// Ends the session through its own queue (`Ctx::close`): nothing runs on the GUI thread but a
    /// flag and one enqueue.
    fn drop(&mut self) {
        if let Some((task, stop)) = self.find_timer.take() {
            stop.store(true, Ordering::Release);
            task.abort();
        }
        if let Some(ctx) = self.ctx.take() {
            ctx.close();
        }
    }
}

#[cfg(test)]
mod tests {
    //! The shell without Qt: `Ctx` against a real core (render pool, sync hub, background pool)
    //! and synthetic catalogues installed as the account's store (test seams' recipe).
    use super::*;
    use crate::app_core::CoreConfig;
    use crossbeam_channel::{Receiver, Sender};
    use pl_format::fixtures::{FixtureDoc, PageSpec};
    use pl_format::ids::Hash;
    use pl_format::index::Schema;
    use pl_format::json::{Content, Metadata};
    use pl_render::error::RenderError;
    use pl_store::blobs::BlobCache;
    use pl_store::catalogue::{
        ContentRows, DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow,
        StoreHandle,
    };
    use pl_store::paths::AccountKey;

    const WAIT: Duration = Duration::from_secs(20);
    /// A store wait no test waits out, with the real keyring check.
    const LONG_WAIT: StoreWait = StoreWait {
        grace: Duration::from_secs(3600),
        keyring_ok: core_keyring_ready,
    };
    const PASSWORD: &str = "open-sesame";

    fn core(root: &std::path::Path) -> Arc<Core> {
        Core::start(CoreConfig {
            root: Some(root.to_owned()),
            font_dir: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"),
            memory_keyring: true,
        })
        .unwrap()
    }

    /// Installs `docs` as account `account`'s store; its locations.
    fn install(core: &Arc<Core>, account: &str, docs: &[FixtureDoc]) -> AccountPaths {
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://session", account));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let mut upserts = Vec::new();
        for doc in docs {
            let mut files = Vec::new();
            let (mut metadata, mut content) = (None, None);
            for (name, bytes) in &doc.files {
                let hash = Hash::of(bytes);
                blobs.put_verified(&hash, bytes).unwrap();
                if name.ends_with(".metadata") {
                    metadata = Some(MetadataRows::from(&Metadata::parse(bytes).unwrap()));
                } else if name.ends_with(".content") {
                    content = Some(ContentRows::from(&Content::parse(bytes).unwrap()));
                }
                files.push(FileRow {
                    name: name.clone(),
                    hash,
                    size: bytes.len() as u64,
                    cached: true,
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
        core.sync
            .install_seam_store(store, Arc::new(blobs), paths.clone());
        paths
    }

    fn notebook(seed: u64, pages: u32) -> FixtureDoc {
        pl_format::fixtures::notebook(
            seed,
            pages,
            &PageSpec {
                strokes: 1,
                points_per_stroke: 4,
                layers: 1,
                text: true,
                template: "P Lines medium",
            },
        )
    }

    fn encrypted(seed: u64) -> FixtureDoc {
        pl_format::fixtures::pdf_shell(seed, pl_testkit::pdf::encrypted_pdf(PASSWORD, seed), 2, &[])
    }

    /// A notifier whose wake-ups arrive on a channel.
    fn notifier() -> (GuiNotifier<SessMsg>, Receiver<()>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let notifier = GuiNotifier::new(Box::new(move || tx.send(()).is_ok()));
        (notifier, rx)
    }

    /// Drains the notifier until a view satisfies `done`; that view, and the toasts seen.
    fn wait_view(
        notifier: &GuiNotifier<SessMsg>,
        wake: &Receiver<()>,
        done: impl Fn(&SessionView) -> bool,
    ) -> (SessionView, Vec<&'static str>) {
        let deadline = Instant::now() + WAIT;
        let mut toasts = Vec::new();
        loop {
            let mut messages = Vec::new();
            notifier.drain_into(&mut messages);
            for message in messages {
                match message {
                    SessMsg::View(view) if done(&view) => return (*view, toasts),
                    SessMsg::Toast(id) => toasts.push(id),
                    _ => {}
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                wake.recv_timeout(left).is_ok(),
                "no matching view within {WAIT:?}"
            );
        }
    }

    /// Waits until every job queued on the session before this call has run.
    fn settle(ctx: &Ctx) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        ctx.jobs.submit(Box::new(move || {
            let _ = tx.send(());
        }));
        rx.recv_timeout(WAIT).expect("the session's queue drains");
    }

    /// After [`settle`], with nothing else queued on the session: waits until the session's last
    /// drain turn has no `rayon::yield_now` left, so the next job spawned on `pool` runs at the top
    /// level, never nested in that turn (G9/G22). The probe job runs either in the turn's last
    /// yield or after the turn; a yield runs at most one job, and once the probe has run the turn
    /// only finds the queue empty and returns.
    fn quiet(pool: &rayon::ThreadPool) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        pool.spawn(move || {
            let _ = tx.send(());
        });
        rx.recv_timeout(WAIT).expect("the pool runs a job");
    }

    /// Holds `pool`'s threads (one here) until the returned sender is used or dropped; returns
    /// once the holding job has started (as `thumbs.rs`'s `hold`).
    fn hold(pool: &rayon::ThreadPool) -> Sender<()> {
        let (release, released) = crossbeam_channel::bounded::<()>(1);
        let (holding, held) = crossbeam_channel::bounded(1);
        pool.spawn(move || {
            let _ = holding.send(());
            let _ = released.recv_timeout(WAIT);
        });
        held.recv_timeout(WAIT).expect("the pool is held");
        release
    }

    /// A notifier like [`notifier`] whose FIRST wake-up parks the sending job until the test sends
    /// on the returned `resume` (or drops it): the job that sent the session's first message is
    /// then still running when the test sees that message.
    fn parked_notifier() -> (GuiNotifier<SessMsg>, Receiver<()>, Sender<()>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (resume, resumed) = crossbeam_channel::bounded::<()>(1);
        let first = AtomicBool::new(true);
        let notifier = GuiNotifier::new(Box::new(move || {
            let alive = tx.send(()).is_ok();
            if first.swap(false, Ordering::SeqCst) {
                let _ = resumed.recv_timeout(WAIT);
            }
            alive
        }));
        (notifier, rx, resume)
    }

    struct Probe(Sender<RenderEvent>);

    impl RenderSink for Probe {
        fn on_render(&self, event: RenderEvent) {
            let _ = self.0.send(event);
        }
    }

    /// Asks every render worker for the text of one page under `key` (page n goes to worker
    /// n mod K); the answers, as the router hands them out.
    fn ask_every_worker(core: &Core, key: DocKey) -> Vec<RenderEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let probe: Arc<dyn RenderSink> = Arc::new(Probe(tx));
        core.render.route(key, Arc::downgrade(&probe));
        let workers = core.render.with_pool(|p| p.workers()).unwrap();
        for page in 0..workers {
            core.render
                .with_pool(|p| p.request_text(key, u32::try_from(page).unwrap(), u64::MAX));
        }
        let answers = (0..workers)
            .map(|_| rx.recv_timeout(WAIT).expect("every worker answers"))
            .collect();
        core.render.unroute(key);
        answers
    }

    /// For every render worker, whether it holds a document under `key` (with no job of `key`
    /// still queued): each answers a text request for a page it owns, with "document not open"
    /// when it holds none. An event a worker sent for `key` earlier (the Info of a session's first
    /// open) that the router hands out only after the probe is routed would count as an answer
    /// (G64), so the router is drained first: every worker answers a request under a key that
    /// names no document after everything it sent before, and the one router thread hands the
    /// events out in the order they were sent.
    fn workers_holding(core: &Core, key: DocKey) -> usize {
        ask_every_worker(core, core.render.next_key());
        ask_every_worker(core, key)
            .into_iter()
            .filter(|answer| {
                !matches!(
                    answer,
                    RenderEvent::PageError {
                        reason: RenderError::MuPdf(m),
                        ..
                    } if m == "document not open"
                )
            })
            .count()
    }

    #[test]
    fn a_closed_session_leaves_no_document_or_password_in_the_render_pool() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pdf = encrypted(71);
        let plain = pl_format::fixtures::pdf_shell(
            72,
            pl_testkit::pdf::text_pdf(4, 612.0, 792.0, 72),
            4,
            &[],
        );
        install(&core, "close", &[pdf.clone(), plain.clone()]);
        // The probe tells a held document from none: a plain PDF opened under another key is held.
        let control = core.render.next_key();
        let path = core.sync.blobs().unwrap().path_of(&Hash::of(
            &plain
                .files
                .iter()
                .find(|(n, _)| n.ends_with(".pdf"))
                .unwrap()
                .1,
        ));
        core.render.with_pool(|p| p.open(control, path, None));
        let workers = core.render.with_pool(|p| p.workers()).unwrap();
        assert_eq!(workers_holding(&core, control), workers, "positive control");
        let (notifier, wake) = notifier();
        // The session's own one-thread pool, so its queue can be held while jobs wait in it.
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap(),
        );
        let ctx = Ctx::start(
            &core,
            Arc::clone(&pool),
            1,
            pdf.id,
            notifier.sender(),
            LONG_WAIT,
        );
        wait_view(&notifier, &wake, |v| v.state == "needsPassword");
        // The pool is held, an open with the password is queued, and the window closes before
        // the queue moves on. `hold` returns once its job runs (G64: a job only spawned can start
        // after a drain turn still running has taken the password from the queue).
        let release = hold(&pool);
        let reached = Arc::new(AtomicBool::new(false));
        let reaching = Arc::clone(&reached);
        ctx.run(move |d| {
            reaching.store(true, Ordering::SeqCst);
            d.submit_password(Zeroizing::new(PASSWORD.to_owned()))
        });
        ctx.close();
        drop(release);
        settle(&ctx);
        assert!(
            !reached.load(Ordering::SeqCst),
            "the password queued before the close never reaches the driver"
        );
        // A worker's copy of the password lives in its open document (pl-render's `OpenDoc`): a
        // worker without the document holds no password either.
        assert_eq!(
            workers_holding(&core, ctx.key),
            0,
            "no worker keeps the document or its password copy"
        );
        assert!(
            lock(&ctx.driver).is_none(),
            "the driver (and its password) is gone"
        );
        assert!(ctx.driver_gone.load(Ordering::Acquire));
        assert!(core.sessions.get(1).is_none());
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_session_opened_before_the_store_exists_waits_for_it() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        // A paired account whose store opens a moment after the window (start-up).
        core.settings.set_bool(PAIRED_KEY, true);
        assert!(
            core.settings.barrier(Duration::from_secs(5)),
            "the setting is in"
        );
        let doc = notebook(73, 3);
        let (notifier, wake) = notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            2,
            doc.id,
            notifier.sender(),
            LONG_WAIT,
        );
        settle(&ctx);
        assert!(lock(&ctx.driver).is_none(), "no store: no driver yet");
        assert!(lock(&ctx.captured).is_none());
        // The store appears later (as after the keyring answers at start-up).
        install(&core, "later", &[doc]);
        let (view, _) = wait_view(&notifier, &wake, |v| v.state != "loading");
        assert_eq!(view.state, "ready");
        assert_eq!(view.page_count, 3);
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn with_no_account_a_session_says_so_and_opens_once_a_store_appears() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        assert_eq!(core.settings.get_bool(PAIRED_KEY), None, "never paired");
        let doc = notebook(78, 2);
        let (notifier, wake) = notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            7,
            doc.id,
            notifier.sender(),
            LONG_WAIT,
        );
        let (view, _) = wait_view(&notifier, &wake, |v| v.state != "loading");
        assert_eq!(
            (view.state, view.message),
            ("error", "notPaired"),
            "not loading for ever"
        );
        assert_eq!(
            logic::status_text(&view),
            "Paperline isn't paired with a server yet. Pair it in Settings to open documents."
        );
        // Pairing later brings a store: the same window opens the document.
        install(&core, "paired-later", std::slice::from_ref(&doc));
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "ready");
        assert_eq!(view.page_count, 2);
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    /// A paired session that gets no store within a 300 ms grace (counted from its creation)
    /// with the keyring as `keyring_ok` says; it shows `expected`, not before the grace is over,
    /// and opens the document once a store arrives.
    fn paired_without_store(keyring_ok: fn(&Core) -> bool, expected: &str) {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        core.settings.set_bool(PAIRED_KEY, true);
        assert!(
            core.settings.barrier(Duration::from_secs(5)),
            "the setting is in"
        );
        let doc = notebook(79, 2);
        let (notifier, wake) = notifier();
        let started = Instant::now();
        let grace = Duration::from_millis(300);
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            8,
            doc.id,
            notifier.sender(),
            StoreWait { grace, keyring_ok },
        );
        let (view, _) = wait_view(&notifier, &wake, |v| v.state != "loading");
        assert_eq!((view.state, view.message), ("error", expected));
        assert!(started.elapsed() >= grace, "not before the grace is over");
        install(&core, "store-at-last", std::slice::from_ref(&doc));
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "ready");
        assert_eq!(view.page_count, 2);
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_paired_session_whose_store_never_comes_says_so_after_the_grace() {
        // The real check: a test core's memory keyring has answered, and no engine reports it
        // unreadable.
        paired_without_store(core_keyring_ready, "unreadable");
    }

    #[test]
    fn a_session_whose_keyring_never_answers_shows_the_keyring_text_then_recovers() {
        paired_without_store(|_| false, "keyringLocked");
    }

    #[test]
    fn the_keyring_is_ready_only_once_it_has_answered_and_can_be_read() {
        // False: not answered (whatever the engine says), or answered but unreadable.
        assert!(!keyring_ready(false, None), "not answered");
        assert!(!keyring_ready(false, Some(&SyncNotice::ServerBusy)));
        assert!(!keyring_ready(false, Some(&SyncNotice::KeyringUnreadable)));
        assert!(
            !keyring_ready(true, Some(&SyncNotice::KeyringUnreadable)),
            "answered, unreadable"
        );
        // True: answered, and no notice or another one.
        assert!(keyring_ready(true, None));
        assert!(keyring_ready(true, Some(&SyncNotice::ServerBusy)));
        assert!(keyring_ready(true, Some(&SyncNotice::RePairNeeded)));
    }

    #[test]
    fn the_grace_message_follows_the_keyring() {
        assert_eq!(no_store_message(true), "unreadable");
        assert_eq!(no_store_message(false), "keyringLocked");
        assert_eq!(
            logic::message_text(no_store_message(false)),
            "Paperline can't read the system keyring (it is locked or not available), so sync is paused. Your library stays available. Unlock the keyring and choose Sync now.",
            "the text SyncStatus shows"
        );
    }

    #[test]
    fn a_long_find_shares_a_one_thread_pool_with_outside_work() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(74, 160);
        install(&core, "fair", std::slice::from_ref(&doc));
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap(),
        );
        // Parked: the job that sends the ready view (the open job) is still running when the test
        // sees that view, the case the flake came from (G22).
        let (notifier, wake, resume) = parked_notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&pool),
            3,
            doc.id,
            notifier.sender(),
            LONG_WAIT,
        );
        wake.recv_timeout(WAIT)
            .expect("the session's first wake-up");
        let mut first = Vec::new();
        notifier.drain_into(&mut first);
        assert!(
            first
                .iter()
                .any(|m| matches!(m, SessMsg::View(v) if v.state == "ready")),
            "the first wake-up is the open job's ready view"
        );
        // That job queued the local open record (`DriverCmd::RecordOpen`) before it sent the view,
        // and the drain runs it next. Holding the pool now would let the drain's `yield_now` run
        // the holder nested in the open job's turn; the find would then queue behind the open
        // record, and the outside job would run between the two, before the find had started. So:
        // let the open job return, drain the session's queue (`settle`), and wait until that drain
        // has no yield left (`quiet`): the holder then runs at the top level, the find gets a drain
        // turn of its own ahead of the outside job, and the outside job runs in that turn's first
        // yield, while the find is still scanning. Nothing else queues session jobs here: the store
        // was captured at start (no `no_store`), no engine runs, no find timer (`ctx.run` direct).
        resume.send(()).unwrap();
        settle(&ctx);
        quiet(&pool);
        // Hold the pool's one thread, queue the find (160 typed-text pages, 20 batches), then an
        // outside job (a thumbnail, say), and let go.
        let gate = hold(&pool);
        ctx.run(|d| d.find("synthetic", false));
        // The outside job notes whether the find was still scanning when it ran (it runs between
        // two of the session's jobs, when the driver is not locked).
        let (ran, outside) = crossbeam_channel::bounded(1);
        let watched = Arc::clone(&ctx);
        pool.spawn(move || {
            let scanning = lock(&watched.driver)
                .as_ref()
                .map(|d| d.find_scanning().is_some());
            let _ = ran.send(scanning);
        });
        drop(gate);
        let (view, _) = wait_view(&notifier, &wake, |v| {
            v.find_scanning.is_none() && v.find_count > 0
        });
        let outside = outside.recv_timeout(WAIT).expect("the outside job ran");
        assert_eq!(view.find_count, 320, "two hits on each of 160 pages");
        assert_eq!(
            outside,
            Some(true),
            "the outside job ran while the find was still scanning"
        );
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn losing_the_store_drops_the_driver_and_shows_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(75, 2);
        install(&core, "mine", std::slice::from_ref(&doc));
        let (notifier, wake) = notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            4,
            doc.id,
            notifier.sender(),
            LONG_WAIT,
        );
        wait_view(&notifier, &wake, |v| v.state == "ready");
        assert!(!ctx.link.pages.load().is_empty());
        // Another account's store (B6: an account switch).
        install(&core, "other", &[]);
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "error");
        assert_eq!(view.message, "unreadable");
        settle(&ctx);
        assert!(lock(&ctx.driver).is_none());
        assert!(
            ctx.driver_gone.load(Ordering::Acquire),
            "the find interval stops"
        );
        assert!(ctx.link.pages.load().is_empty() && ctx.link.pdf_info.load().is_none());
        assert_eq!(workers_holding(&core, ctx.key), 0);
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_password_opens_an_encrypted_pdf_after_a_wrong_one() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let pdf = encrypted(76);
        install(&core, "password", std::slice::from_ref(&pdf));
        let (notifier, wake) = notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            5,
            pdf.id,
            notifier.sender(),
            LONG_WAIT,
        );
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "needsPassword");
        assert_eq!(view.message, "");
        ctx.run(|d| d.submit_password(Zeroizing::new("not-it".to_owned())));
        wait_view(&notifier, &wake, |v| v.message == "passwordRejected");
        ctx.run(|d| d.submit_password(Zeroizing::new(PASSWORD.to_owned())));
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "ready");
        assert_eq!(view.page_count, 2);
        assert!(
            ctx.link.pdf_info.load().is_some(),
            "Info before the pages (CA43)"
        );
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }

    #[test]
    fn a_retry_with_no_sync_engine_says_it_could_not_start() {
        let root = tempfile::tempdir().unwrap();
        let core = core(root.path());
        let doc = notebook(77, 2);
        // The first page's ink is listed but not downloaded, and nothing can download it.
        let rm = doc
            .files
            .iter()
            .position(|(n, _)| n.ends_with(".rm"))
            .unwrap();
        let paths = install(&core, "retry", std::slice::from_ref(&doc));
        let blobs = BlobCache::open(&paths.blobs).unwrap();
        let hash = Hash::of(&doc.files[rm].1);
        std::fs::remove_file(blobs.path_of(&hash)).unwrap();
        let (notifier, wake) = notifier();
        let ctx = Ctx::start(
            &core,
            Arc::clone(&core.background),
            6,
            doc.id,
            notifier.sender(),
            LONG_WAIT,
        );
        let (view, _) = wait_view(&notifier, &wake, |v| v.state == "error");
        assert_eq!(view.message, "downloadFailed");
        ctx.retry();
        let (view, toasts) = wait_view(&notifier, &wake, |v| v.state == "error");
        assert_eq!(view.message, "downloadFailed");
        assert_eq!(toasts, vec!["downloadFailed"], "the Retry could not start");
        ctx.close();
        core.shutdown(Duration::from_millis(500));
    }
}
