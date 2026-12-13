// SPDX-License-Identifier: AGPL-3.0-or-later
//! One document window's shared state: E10's `DocumentSession` fills it, E11's `CanvasBackend` and
//! E12's text layout read and extend it. Everything is lock-free to read (arc-swap, atomics) except
//! the canvas registration and the per-page text caches, which are touched once per page change.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU32};
use std::sync::{Arc, Mutex, Weak};

use arc_swap::{ArcSwap, ArcSwapOption};
use pl_format::ids::DocId;
use pl_format::template::TemplatePrim;
use pl_render::export::AnchorOffset;
use pl_render::geom::{DocKey, PageDescriptor, PdfInfo};
use pl_render::pool::RenderEvent;
use pl_render::text::Quad;
use pl_render::text::find::TextHit;
use pl_render::vector::TextLine;
use zeroize::Zeroizing;

/// `SessionLink::hidden` bits (view-local toggles, VIEW-07, VIEW-08).
#[allow(
    dead_code,
    reason = "set by DocumentSession (Task E10), read by CanvasBackend (Task E11)"
)]
pub(crate) const HIDE_TEMPLATE: u8 = 1;
#[allow(
    dead_code,
    reason = "set by DocumentSession (Task E10), read by CanvasBackend and the text layout (Tasks E11, E12)"
)]
pub(crate) const HIDE_TEXT: u8 = 2;
#[allow(
    dead_code,
    reason = "set by DocumentSession (Task E10), read by CanvasBackend (Task E11)"
)]
pub(crate) const HIDE_HIGHLIGHTS: u8 = 4;

/// One page's laid-out typed-text lines and anchor positions (E12).
pub(crate) type LaidOutText = (Arc<Vec<TextLine>>, Arc<Vec<AnchorOffset>>);

/// The canvas of a session receives the render events the session does not consume itself.
#[allow(
    dead_code,
    reason = "implemented by CanvasBackend (Task E11); called by the session's render sink (Task E10) and the seams' install_session (test-seams)"
)]
pub(crate) trait CanvasSink: Send + Sync {
    /// `Tile`, `Text`, `Links` and `PageError` events of this document (router thread; never blocks).
    fn on_render(&self, event: RenderEvent);
    /// The page descriptions, the hidden bits or the find highlights changed.
    fn pages_changed(&self);
}

/// Shared state of one open document window.
#[allow(
    dead_code,
    reason = "filled by DocumentSession (Task E10), read and extended by CanvasBackend and the text layout (Tasks E11, E12); the seams' install_session builds one (test-seams)"
)]
pub(crate) struct SessionLink {
    pub session_id: u64,
    pub doc: DocId,
    pub key: DocKey,
    /// Page descriptions; empty until the document is ready (E10).
    pub pages: ArcSwap<Vec<PageDescriptor>>,
    /// The PDF's Info once the pool answered (E10 stores it before publishing `pages`; the seam's
    /// `install_session` stores the Info it waited for). E11 passes it to `plan_tiles`/`plan_adjacent`
    /// (CA43: the planner plans nothing without Info). `None` for notebooks and before Info.
    pub pdf_info: ArcSwapOption<PdfInfo>,
    /// The password the PDF opened with (CR-E15-2): E10's session sets it with the Info and drops
    /// it with its driver; an export of the open document uses it instead of asking again (VIEW-11:
    /// held in memory for the session only). `None` for an open PDF and before Info.
    pub password: Mutex<Option<Zeroizing<String>>>,
    /// Methods-template primitives by page number, resolved by E10 (CA24); E11 draws built-ins itself.
    pub methods: ArcSwap<HashMap<u32, Arc<Vec<TemplatePrim>>>>,
    /// `HIDE_*` bits.
    pub hidden: AtomicU8,
    /// The page the window shows (E10 writes, E11 reads).
    pub current_page: AtomicU32,
    /// PDF find highlights by page number (E10 writes, E11 draws, E13 reads).
    pub find: ArcSwap<HashMap<u32, Vec<Quad>>>,
    /// Typed-text find hits by page number (E10 writes, E12 maps them to rectangles).
    pub text_hits: ArcSwap<HashMap<u32, Vec<TextHit>>>,
    /// Laid-out typed-text lines and anchor positions by page number (E12 writes from
    /// `set_text_lines`; export, thumbnails of open documents and find read them).
    pub text_lines: Mutex<HashMap<u32, LaidOutText>>,
    /// The registered canvas (E11).
    pub canvas: Mutex<Option<Weak<dyn CanvasSink>>>,
    /// Makes the session's QObject emit `renderReady` on the GUI thread (E10 installs, E11 calls).
    pub wake_canvas: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

#[allow(
    dead_code,
    reason = "used by DocumentSession (Task E10), CanvasBackend (Task E11) and the seams' install_session (test-seams)"
)]
impl SessionLink {
    /// An empty link for a new session.
    pub(crate) fn new(session_id: u64, doc: DocId, key: DocKey) -> SessionLink {
        SessionLink {
            session_id,
            doc,
            key,
            pages: ArcSwap::from_pointee(Vec::new()),
            pdf_info: ArcSwapOption::empty(),
            password: Mutex::new(None),
            methods: ArcSwap::from_pointee(HashMap::new()),
            hidden: AtomicU8::new(0),
            current_page: AtomicU32::new(0),
            find: ArcSwap::from_pointee(HashMap::new()),
            text_hits: ArcSwap::from_pointee(HashMap::new()),
            text_lines: Mutex::new(HashMap::new()),
            canvas: Mutex::new(None),
            wake_canvas: Mutex::new(None),
        }
    }

    /// The registered canvas, if it is still alive.
    pub(crate) fn canvas(&self) -> Option<Arc<dyn CanvasSink>> {
        self.canvas.lock().ok()?.as_ref()?.upgrade()
    }

    /// Asks the session to emit `renderReady` (coalesced by the session's notifier).
    pub(crate) fn wake(&self) {
        if let Ok(w) = self.wake_canvas.lock()
            && let Some(f) = w.as_ref()
        {
            f();
        }
    }
}
