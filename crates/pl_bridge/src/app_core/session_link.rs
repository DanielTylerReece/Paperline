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

    /// Publishes the PDF's Info and the password it opened with. The password goes first, so whoever
    /// sees the Info finds its password (E15 review M4).
    pub(crate) fn publish_pdf(
        &self,
        info: Option<Arc<PdfInfo>>,
        password: Option<Zeroizing<String>>,
    ) {
        if info.is_none() {
            self.clear_pdf();
            return;
        }
        *self.lock_password() = password;
        self.pdf_info.store(info);
    }

    /// Forgets the Info, then the password.
    pub(crate) fn clear_pdf(&self) {
        self.pdf_info.store(None);
        *self.lock_password() = None;
    }

    /// The PDF's Info and the password that belongs to it; `None` without an Info (also when it goes
    /// while this reads).
    pub(crate) fn pdf(&self) -> Option<(Arc<PdfInfo>, Option<Zeroizing<String>>)> {
        let info = self.pdf_info.load_full()?;
        let password = self.lock_password().clone();
        // `clear_pdf` takes the Info away before the password: while the Info is still there, the
        // password read above was its own.
        let still = self.pdf_info.load_full()?;
        Arc::ptr_eq(&info, &still).then_some((info, password))
    }

    fn lock_password(&self) -> std::sync::MutexGuard<'_, Option<Zeroizing<String>>> {
        self.password
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn whoever_sees_the_info_of_a_protected_pdf_finds_its_password() {
        // E15 review M4: an export that starts while the session publishes must not take a
        // protected document for an open one.
        let link = Arc::new(SessionLink::new(
            1,
            DocId(uuid::Uuid::from_u128(1)),
            DocKey(1),
        ));
        // Each publish has an Info of its own, as the session's do.
        let info = || Arc::new(PdfInfo { pages: Vec::new() });
        let stop = Arc::new(AtomicBool::new(false));
        // The session keeps its first Info out until the reader has looked at it, so the reader
        // checks one Info however the two threads are scheduled. A count of reads left that to
        // the scheduler: on a busy core every read can miss the session's publishes (G119). The
        // two rendezvous channels turn a session thread that dies or stalls before its first
        // publish into a failure, not a hang.
        let (out_tx, out_rx) = mpsc::sync_channel::<()>(0); // the first Info is out
        let (seen_tx, seen_rx) = mpsc::sync_channel::<()>(0); // the reader has looked at it
        let session = {
            let (link, stop) = (Arc::clone(&link), Arc::clone(&stop));
            std::thread::spawn(move || {
                link.publish_pdf(Some(info()), Some(Zeroizing::new("open-sesame".to_owned())));
                // A reader that failed or gave up has dropped its ends: stop instead of racing.
                if out_tx.send(()).is_err() || seen_rx.recv().is_err() {
                    return;
                }
                while !stop.load(Ordering::Relaxed) {
                    link.publish_pdf(Some(info()), Some(Zeroizing::new("open-sesame".to_owned())));
                    link.clear_pdf();
                }
            })
        };
        out_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the session thread died or stalled before its first publish");
        let (_, password) = link.pdf().expect("the first Info stays out until seen");
        assert!(password.is_some(), "an Info without its password");
        seen_tx
            .send(())
            .expect("the session thread waits for the reader");
        // Then the reads race the session's publishes and clears. This part is best effort: it
        // catches an order mistake only when the threads overlap, or when the session is
        // preempted while its Info is out, as on normal runs. A run starved of CPU can pass it
        // with no observation at all (its first reads may also see the held first Info); such a
        // run rests on the check above. Do not count observations here: a count needs the
        // scheduler.
        for _ in 0..200_000 {
            if let Some((_, password)) = link.pdf() {
                assert!(password.is_some(), "an Info without its password");
            }
        }
        stop.store(true, Ordering::Relaxed);
        session.join().unwrap();
        link.publish_pdf(Some(info()), None);
        assert!(link.pdf().is_some_and(|(_, password)| password.is_none()));
        link.publish_pdf(None, None);
        assert!(link.pdf().is_none());
    }
}
