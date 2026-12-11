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
    layers: QList<QVariant>,
    page_info: QMap<QMapPair_QString_QVariant>,
    doc_info: QMap<QMapPair_QString_QVariant>,
    has_typed_text: bool,
    template_hidden: bool,
    tray_state: QString,
    inspector_state: QString,
    thumb_revision: i32,
    // --- private ---
    core: Weak<Core>,
    notifier: Option<GuiNotifier<SessMsg>>,
    /// The session's shared state with the canvas.
    link: Option<Arc<SessionLink>>,
    /// The driver; only pool jobs lock it (they hold a `Weak`).
    driver: Arc<Mutex<Option<SessionDriver>>>,
    ctx: Option<Arc<Ctx>>,
    /// Kept alive here; the render router holds a `Weak`.
    sink: Option<Arc<dyn RenderSink>>,
    /// The view last applied (its rows and maps, compared before they are rebuilt).
    view: SessionView,
    /// The running find's re-send interval and its stop flag.
    find_timer: Option<(tokio::task::JoinHandle<()>, Arc<AtomicBool>)>,
    /// Bumped by every page request of the GUI (`goToPage`, `findNext`, `findPrev`): a find's move
    /// to a hit is shown only if no later request came, so the page never jumps back.
    page_seq: u64,
}

/// What the pool jobs, the render sink and the subscriptions of one session share.
struct Ctx {
    core: Weak<Core>,
    doc: DocId,
    key: DocKey,
    link: Arc<SessionLink>,
    driver: Weak<Mutex<Option<SessionDriver>>>,
    sender: GuiSender<SessMsg>,
    jobs: SerialJobs,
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

/// The layer rows as `{kind, name, visible, toggleable}` maps.
fn layer_list(rows: &[LayerRow]) -> QList<QVariant> {
    let mut list = QList::<QVariant>::default();
    for row in rows {
        let mut item = QMap::<QMapPair_QString_QVariant>::default();
        item.insert(qstring("kind"), QVariant::from(&qstring(row.kind)));
        item.insert(qstring("name"), QVariant::from(&qstring(&row.name)));
        item.insert(qstring("visible"), QVariant::from(&row.visible));
        item.insert(qstring("toggleable"), QVariant::from(&row.toggleable));
        list.append(QVariant::from(&item));
    }
    list
}

impl Ctx {
    /// Runs `f` on the driver: on the background pool, after every call submitted before it.
    fn run(
        self: &Arc<Self>,
        f: impl FnOnce(&mut SessionDriver) -> Vec<DriverCmd> + Send + 'static,
    ) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || ctx.run_now(f)));
    }

    /// A driver call: executes what it asks for, publishes its pages and highlights, sends its view.
    fn run_now(self: &Arc<Self>, f: impl FnOnce(&mut SessionDriver) -> Vec<DriverCmd>) {
        let Some(slot) = self.driver.upgrade() else {
            return;
        };
        let mut guard = lock(&slot);
        let Some(driver) = guard.as_mut() else {
            return;
        };
        let cmds = f(driver);
        self.execute(driver, cmds);
        let view = driver.view();
        self.publish(driver);
        self.sender.send(SessMsg::View(Box::new(view)));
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
            }
        }
    }

    /// One render-pool call under the session's key.
    fn pool(&self, cmd: PoolCmd) {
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
            link.pdf_info.store(driver.pdf_info().map(Arc::new));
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

    /// The account's store went away or changed (B6): the driver, and its `StoreHandle`, is
    /// dropped, the document closed in the pool, and the window shows "Unable to view".
    fn lose_store(self: &Arc<Self>) {
        let ctx = Arc::clone(self);
        self.jobs.submit(Box::new(move || {
            let Some(slot) = ctx.driver.upgrade() else {
                return;
            };
            let Some(driver) = lock(&slot).take() else {
                return;
            };
            let view = driver.view();
            drop(driver);
            if let Some(core) = ctx.core.upgrade() {
                core.render.unroute(ctx.key);
                core.render.with_pool(|pool| pool.close(ctx.key));
            }
            let link = &ctx.link;
            link.pdf_info.store(None);
            link.pages.store(Arc::new(Vec::new()));
            link.find.store(Arc::default());
            link.text_hits.store(Arc::default());
            if let Some(canvas) = link.canvas() {
                canvas.pages_changed();
            }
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
}

/// The session's render sink: the open and find answers go to the driver, the rest to the canvas.
struct Sink(Weak<Ctx>);

impl RenderSink for Sink {
    fn on_render(&self, event: RenderEvent) {
        let Some(ctx) = self.0.upgrade() else {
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
        let key = core.render.next_key();
        let link = Arc::new(SessionLink::new(self.session_id, doc, key));
        core.sessions.register(self.session_id, &link);
        {
            let wake = sender.clone();
            *lock(&link.wake_canvas) = Some(Box::new(move || wake.send(SessMsg::RenderReady)));
        }
        let ctx = Arc::new(Ctx {
            core: Arc::downgrade(&core),
            doc,
            key,
            link: Arc::clone(&link),
            driver: Arc::downgrade(&self.driver),
            sender: sender.clone(),
            jobs: SerialJobs::new(Arc::clone(&core.background)),
        });
        let sink: Arc<dyn RenderSink> = Arc::new(Sink(Arc::downgrade(&ctx)));
        core.render.route(key, Arc::downgrade(&sink));
        // Payload answers for this document (B6f: a failure while the keyring cannot be read is
        // named, CA57).
        let events = Arc::downgrade(&ctx);
        core.sync.on_event(Box::new(move |event| {
            let Some(ctx) = events.upgrade() else {
                return;
            };
            match event {
                SyncEvent::PayloadReady(doc) if *doc == ctx.doc => ctx.run(|d| d.on_payload(true)),
                SyncEvent::PayloadFailed(doc) if *doc == ctx.doc => {
                    let keyring = ctx
                        .core
                        .upgrade()
                        .and_then(|core| core.sync.handle())
                        .is_some_and(|h| h.status().notice == Some(SyncNotice::KeyringUnreadable));
                    ctx.run(move |d| d.on_payload_failed(keyring));
                }
                _ => {}
            }
        }));
        // B6: the store is dropped as soon as it is not this account's any more.
        let captured = core.sync.account_paths();
        let stores = Arc::downgrade(&ctx);
        let open_paths = captured.clone();
        core.sync.on_store(Box::new(move |store| {
            let (Some(ctx), Some(captured)) = (stores.upgrade(), open_paths.as_ref()) else {
                return;
            };
            let Some(core) = ctx.core.upgrade() else {
                return;
            };
            if !logic::store_still_ours(
                captured,
                core.sync.account_paths().as_ref(),
                store.is_some(),
            ) {
                ctx.lose_store();
            }
        }));
        // CA57: page thumbnails that waited are requested again with a new revision.
        crate::thumbs::start(&core);
        let alive = Arc::downgrade(&link);
        let thumbs = sender.clone();
        crate::thumbs::on_revision(Box::new(move || {
            if alive.strong_count() == 0 {
                return false;
            }
            thumbs.send(SessMsg::Thumbs);
            true
        }));
        let slot = Arc::clone(&self.driver);
        let opener = Arc::clone(&ctx);
        let cpu = Arc::clone(&core.interactive);
        ctx.jobs.submit(Box::new(move || {
            let Some(core) = opener.core.upgrade() else {
                return;
            };
            match (core.sync.store(), core.sync.blobs(), captured) {
                (Some(store), Some(blobs), Some(_)) => {
                    *lock(&slot) = Some(SessionDriver::new(doc, key, store, blobs, cpu));
                }
                _ => opener.sender.send(SessMsg::View(Box::new(SessionView {
                    state: "error",
                    message: "unreadable",
                    ..SessionView::default()
                }))),
            }
        }));
        ctx.run(SessionDriver::open);
        let mut rust = self.as_mut().rust_mut();
        rust.link = Some(link);
        rust.sink = Some(sink);
        rust.ctx = Some(ctx);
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
        if let Some(link) = &self.link {
            link.current_page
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
        // memory-mode change. The interval ends with the find (the tick job sees no scan left),
        // on `closeFind`, a new find, or when the session goes.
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
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let Some(ctx) = weak.upgrade() else {
                    return;
                };
                let Some(core) = ctx.core.upgrade() else {
                    return;
                };
                let changes = core.render.mode_changes();
                let moved = changes != seen;
                seen = changes;
                let now = now_ms();
                let stop = Arc::clone(&stopped);
                ctx.run(move |d| {
                    let cmds = d.reissue_find(now, moved);
                    if d.view().find_scanning.is_none() {
                        stop.store(true, Ordering::Release);
                    }
                    cmds
                });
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
        if let Some(link) = &self.link {
            link.find.store(Arc::default());
            link.text_hits.store(Arc::default());
            if let Some(canvas) = link.canvas() {
                canvas.pages_changed();
            }
        }
        if let Some(ctx) = &self.ctx {
            ctx.run(|d| {
                d.close_find();
                Vec::new()
            });
        }
    }

    fn set_layer_visible(self: Pin<&mut Self>, index: i32, on: bool) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let hidden = link.hidden.load(Ordering::Acquire);
        if let Some(bits) = logic::toggle_layer(&self.view.layers, index, on, hidden) {
            self.set_hidden(&link, bits);
        }
    }

    fn set_template_hidden(self: Pin<&mut Self>, on: bool) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let hidden = link.hidden.load(Ordering::Acquire);
        let bits = if on {
            hidden | logic::HIDE_TEMPLATE
        } else {
            hidden & !logic::HIDE_TEMPLATE
        };
        self.set_hidden(&link, bits);
    }

    /// New view-local `HIDE_*` bits: the canvas redraws, the driver lists the layers again.
    fn set_hidden(mut self: Pin<&mut Self>, link: &SessionLink, bits: u8) {
        if link.hidden.swap(bits, Ordering::AcqRel) == bits {
            return;
        }
        let template = bits & logic::HIDE_TEMPLATE != 0;
        if self.template_hidden != template {
            self.as_mut().rust_mut().template_hidden = template;
            self.as_mut().template_hidden_changed();
        }
        if let Some(canvas) = link.canvas() {
            canvas.pages_changed();
        }
        if let Some(ctx) = &self.ctx {
            ctx.run(move |d| {
                d.set_hidden(bits);
                Vec::new()
            });
        }
    }

    fn thumb_source(&self, page: i32) -> QString {
        let (Some(link), Ok(index)) = (&self.link, usize::try_from(page)) else {
            return QString::default();
        };
        let pages = link.pages.load();
        let Some(desc) = pages.get(index) else {
            return QString::default();
        };
        qstring(&logic::page_thumb_url(
            &link.doc,
            &desc.page,
            crate::thumbs::revision(&link.doc),
        ))
    }

    fn retry(self: Pin<&mut Self>) {
        let Some(ctx) = &self.ctx else {
            return;
        };
        let doc = ctx.doc;
        let core = ctx.core.clone();
        let sender = ctx.sender.clone();
        ctx.run(move |d| {
            let cmds = d.retry();
            let fetches = cmds.iter().any(|c| matches!(c, DriverCmd::Fetch(_)));
            match core.upgrade().and_then(|c| c.sync.handle()) {
                // The mirror's own retry of a document that failed to download (B4).
                Some(handle) if !cmds.is_empty() => handle.retry(doc),
                // Nothing can download it (not paired): the state stays "Download failed", and the
                // toast tells the user the Retry could not start.
                None if fetches => sender.send(SessMsg::Toast("downloadFailed")),
                _ => {}
            }
            cmds
        });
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
        if let Some(view) = view {
            self.as_mut().apply_view(*view);
        }
        if let Some(page) = page {
            self.as_mut().show_page(to_i32(page));
        }
        if thumbs {
            let revision = self
                .link
                .as_ref()
                .map_or(0, |link| to_i32(crate::thumbs::revision(&link.doc)));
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

    /// Sets every property the view changes and emits its signal.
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
        if view.page_info != self.view.page_info {
            self.as_mut().rust_mut().page_info = string_map(&view.page_info);
            self.as_mut().page_info_changed();
        }
        if view.doc_info != self.view.doc_info {
            self.as_mut().rust_mut().doc_info = string_map(&view.doc_info);
            self.as_mut().doc_info_changed();
        }
        if view.layers != self.view.layers {
            self.as_mut().rust_mut().layers = layer_list(&view.layers);
            self.as_mut().layers_changed();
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
        }
        self.as_mut().session_id_changed();
    }
}

impl Drop for DocumentSessionRust {
    /// Stops routing and closes the document in the pool; the driver (its store, its password) is
    /// dropped on the background pool, never on the GUI thread.
    fn drop(&mut self) {
        if let Some((task, stop)) = self.find_timer.take() {
            stop.store(true, Ordering::Release);
            task.abort();
        }
        let Some(core) = self.core.upgrade() else {
            return;
        };
        if let Some(ctx) = &self.ctx {
            core.render.unroute(ctx.key);
            core.render.with_pool(|pool| pool.close(ctx.key));
        }
        if let Some(link) = &self.link {
            *lock(&link.wake_canvas) = None;
        }
        core.sessions.remove(self.session_id);
        let driver = std::mem::take(&mut self.driver);
        core.background.spawn(move || drop(driver));
    }
}
