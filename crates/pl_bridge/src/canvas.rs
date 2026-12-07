// SPDX-License-Identifier: AGPL-3.0-or-later
//! `CanvasBackend`: the C++-facing half of `PageCanvas` (contract C7 + CR-E1-7, Task E11). Called
//! from the GUI thread (viewport, hit tests) and from the render thread inside `updatePaintNode`
//! while the GUI thread is blocked (`take_*`, mesh slices); never both at once.
//!
//! Work never happens on either of those threads: tiles come from the render pool (one `memcpy`
//! per tile, CA23), ink is tessellated on the interactive pool (one job per page, cancelled by an
//! epoch), and `updatePaintNode` only takes what is ready. `text_block` and `set_text_lines` are
//! Task E12's.
#[cxx_qt::bridge]
mod ffi {
    /// A tile ready to upload. `handle` names its pixels for `take_tile_buffer`.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct ReadyTile {
        page: u32,
        level: i8,
        tx: u16,
        ty: u16,
        width: u32,
        height: u32,
        handle: u64,
    }
    /// A new, changed or removed ink mesh of the current page.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct InkMeshRef {
        id: u64,
        layer: u8,
        /// `class` is a C++ keyword: the field is `ink_class` in C++.
        #[cxx_name = "ink_class"]
        class: u8,
        blend: u8,
        removed: bool,
        anchor_group: i32,
        vertex_count: u32,
        index_count: u32,
        per_stroke: bool,
    }
    /// Page size and content rectangle in page units (x from the centre, y from the top).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct PageGeom {
        width: f32,
        height: f32,
        content_x: f32,
        content_y: f32,
        content_w: f32,
        content_h: f32,
        kind: u8,
        valid: bool,
    }
    /// A quadrilateral: ul, ur, ll, lr corners (MuPDF order), page units.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct QuadF {
        p: [f32; 8],
    }
    /// A link under the pointer: kind 0 none, 1 page, 2 uri.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct LinkHit {
        kind: u8,
        page: u32,
        uri: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    }
    /// A highlight rectangle (GlyphRange), page units, colour `0xRRGGBBAA`.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct HighlightPod {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba: u32,
    }
    /// An image placement: four corners (page units) and the mesh it is drawn before.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct ImagePod {
        id: u64,
        quad: [f32; 8],
        layer: u8,
        before_mesh: u32,
    }
    /// One run of a paragraph.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct RunDesc {
        text: String,
        bold: bool,
        italic: bool,
    }
    /// One paragraph: style code (logic::textstyle), list level, checkbox state, runs.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct ParagraphDesc {
        style: u8,
        level: u8,
        checked: bool,
        runs: Vec<RunDesc>,
    }
    /// An anchor character whose layout position Rust needs: paragraph and character offset.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct AnchorReq {
        group: u32,
        paragraph: u32,
        offset: u32,
    }
    /// The typed-text block of a page (E12).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct TextBlockDesc {
        present: bool,
        x: f32,
        y: f32,
        width: f32,
        content_hash: u64,
        paragraphs: Vec<ParagraphDesc>,
        anchors: Vec<AnchorReq>,
    }
    /// One laid-out line, page units; `face` is `logic::textstyle::face_code`.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct TextLineDesc {
        paragraph: u32,
        first_char: u32,
        char_count: u32,
        x: f32,
        baseline_y: f32,
        size_px: f32,
        face: u8,
        text: String,
        strike: bool,
    }
    /// The layout position of an anchor character, page units.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct AnchorPos {
        group: u32,
        x: f32,
        y: f32,
    }
    /// `pl_render::ink::InkVertex` with the same layout (32 bytes; `static_assert` in C++).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct InkVertexPod {
        p0x: f32,
        p0y: f32,
        p1x: f32,
        p1y: f32,
        r0: f32,
        r1: f32,
        rgba: u32,
        corner: u32,
    }
    /// How far the current viewport epoch is drawn (index CA34): `level` 0 nothing of the page, 1 something drawn,
    /// 2 every visible tile at the target level and the visible ink handed over. Inert (all 0) until F2a fills it.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct ViewportStatePod {
        epoch: u64,
        page: u32,
        level: u8,
    }

    #[namespace = "paperline::bridge"]
    extern "Rust" {
        type CanvasBackend;
        type TileBuf;
        fn canvas_backend_for(session_id: u64) -> Box<CanvasBackend>;
        #[allow(clippy::too_many_arguments)]
        fn set_viewport(
            self: &mut CanvasBackend,
            page: u32,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            zoom: f32,
            dpr: f32,
            settled: bool,
        );
        fn take_tiles(self: &mut CanvasBackend, max: u32) -> Vec<ReadyTile>;
        fn take_tile_buffer(self: &mut CanvasBackend, handle: u64) -> Box<TileBuf>;
        fn tile_buf_pixels(buf: &TileBuf) -> &[u8];
        fn take_ink(self: &mut CanvasBackend) -> Vec<InkMeshRef>;
        // The slices borrow the backend, not the mesh reference. cxx accepts that explicit lifetime
        // in extern "Rust" only on an `unsafe fn` (C++ cannot check it); C++ callers see no change.
        unsafe fn mesh_vertices<'a>(
            self: &'a CanvasBackend,
            mesh: &InkMeshRef,
        ) -> &'a [InkVertexPod];
        unsafe fn mesh_indices<'a>(self: &'a CanvasBackend, mesh: &InkMeshRef) -> &'a [u16];
        unsafe fn mesh_strokes<'a>(self: &'a CanvasBackend, mesh: &InkMeshRef) -> &'a [u32];
        fn highlights(self: &CanvasBackend, page: u32) -> Vec<HighlightPod>;
        fn images(self: &CanvasBackend, page: u32) -> Vec<ImagePod>;
        fn image_bytes(self: &CanvasBackend, id: u64) -> &[u8];
        fn page_geometry(self: &CanvasBackend, page: u32) -> PageGeom;
        fn page_error(self: &CanvasBackend, page: u32) -> String;
        fn page_partial(self: &CanvasBackend, page: u32) -> bool;
        fn set_visible(self: &mut CanvasBackend, visible: bool);
        fn text_hit(self: &CanvasBackend, page: u32, x: f32, y: f32) -> i32;
        fn selection_quads(self: &CanvasBackend, page: u32, a: u32, b: u32) -> Vec<QuadF>;
        fn copy_selection(self: &CanvasBackend, page: u32, a: u32, b: u32) -> String;
        fn find_quads(self: &CanvasBackend, page: u32) -> Vec<QuadF>;
        fn link_at(self: &CanvasBackend, page: u32, x: f32, y: f32) -> LinkHit;
        fn text_block(self: &CanvasBackend, page: u32) -> TextBlockDesc;
        fn set_text_lines(
            self: &mut CanvasBackend,
            page: u32,
            lines: Vec<TextLineDesc>,
            anchors: Vec<AnchorPos>,
        );
        fn invalidate_gpu(self: &mut CanvasBackend);
        fn viewport_state(self: &CanvasBackend) -> ViewportStatePod;
    }
}

use ffi::{
    AnchorPos, HighlightPod, ImagePod, InkMeshRef, InkVertexPod, LinkHit, PageGeom, QuadF,
    ReadyTile, TextBlockDesc, TextLineDesc, ViewportStatePod,
};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use pl_format::rm::file::RmFile;
use pl_render::error::RenderError;
use pl_render::geom::{Background, DocKey, PageDescriptor, PageKind, Rect, TemplateRef};
use pl_render::ink::cache::{MESH_BUDGET, MeshCache};
use pl_render::ink::{InkVertex, PageInk, tessellate_page_cancellable};
use pl_render::pool::tiles::{CPU_TILE_BUDGET, TileCache, level_for, plan_adjacent, plan_tiles};
use pl_render::pool::{
    MemoryMode, PooledBuffer, Priority, RenderEvent, TileKey, TileRequest, level_scale,
};
use pl_render::template_draw::builtin_template;
use pl_render::text::{LinkTarget, PageLink, PageText, Quad};

use crate::app_core;
use crate::app_core::session_link::{CanvasSink, HIDE_HIGHLIGHTS, HIDE_TEMPLATE, SessionLink};
use crate::logic::canvas::{needs_per_stroke, stroke_starts, template_mesh};

/// Rendered tiles waiting for upload, all canvases together (spec §8.3: raster tiles, CPU, 64 MiB).
static CPU_TILES: OnceLock<TileCache> = OnceLock::new();
/// Tessellated pages, all canvases together (spec §8.3: meshes, 64 MiB).
static MESHES: OnceLock<MeshCache> = OnceLock::new();
/// Canvases on screen: when the last one hides, the caches halve (spec §8.3).
static VISIBLE: AtomicUsize = AtomicUsize::new(0);

fn cpu_tiles() -> &'static TileCache {
    CPU_TILES.get_or_init(|| TileCache::new(CPU_TILE_BUDGET))
}

fn meshes() -> &'static MeshCache {
    MESHES.get_or_init(|| MeshCache::new(MESH_BUDGET))
}

/// Most tile keys waiting for `take_tiles`; the oldest goes first (its pixels stay in the CPU
/// cache, where the next `set_viewport` finds them again).
const READY_CAP: usize = 256;
/// Text, links and page errors are kept for the current PDF page and this many either side (a
/// page can carry 262,144 characters and 4,096 links: memory rule, C4 note).
const TEXT_WINDOW: u32 = 2;
/// A visible tile still missing this long after it was asked for is asked for again, once per tile
/// per epoch, even without a view change (a job dropped from a full queue lane sends no event).
const RETRY_AFTER: Duration = Duration::from_millis(500);
/// Outline tolerance of translucent ink in screen pixels (`tessellate_page`'s `tolerance_px` is
/// this divided by zoom × devicePixelRatio).
const INK_TOLERANCE_PX: f32 = 0.25;
/// `InkMeshRef.layer` of template chunks. Real layers are held to [`MAX_INK_LAYER`], so the value
/// is never ambiguous (a page with more than 254 layers draws the rest in the last container, in
/// order).
const TEMPLATE_LAYER: u8 = 255;
/// The highest `InkMeshRef.layer` of page ink.
const MAX_INK_LAYER: u8 = 254;
/// Translucent ink is tessellated again once the settled zoom moves past this factor from the zoom
/// it was built at (either way).
const RETESSELLATE_FACTOR: f32 = 2.0;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `InkVertex` and the cxx-shared `InkVertexPod` have the same `repr(C)` layout (both 32 bytes,
/// fields at 0/4/8/12/16/20/24/28); the C++ side `static_assert`s the same.
fn as_pod(v: &[InkVertex]) -> &[InkVertexPod] {
    const _: () = assert!(std::mem::size_of::<InkVertex>() == 32);
    const _: () = assert!(std::mem::size_of::<InkVertexPod>() == 32);
    const _: () =
        assert!(std::mem::align_of::<InkVertex>() == std::mem::align_of::<InkVertexPod>());
    const _: () =
        assert!(std::mem::offset_of!(InkVertexPod, p0x) == std::mem::offset_of!(InkVertex, p0));
    const _: () =
        assert!(std::mem::offset_of!(InkVertexPod, p1x) == std::mem::offset_of!(InkVertex, p1));
    const _: () =
        assert!(std::mem::offset_of!(InkVertexPod, r0) == std::mem::offset_of!(InkVertex, r0));
    const _: () =
        assert!(std::mem::offset_of!(InkVertexPod, r1) == std::mem::offset_of!(InkVertex, r1));
    const _: () =
        assert!(std::mem::offset_of!(InkVertexPod, rgba) == std::mem::offset_of!(InkVertex, rgba));
    const _: () = assert!(
        std::mem::offset_of!(InkVertexPod, corner) == std::mem::offset_of!(InkVertex, corner)
    );
    // SAFETY: same size, alignment (4) and field layout, every field a plain f32 or u32 (asserted
    // above), so every bit pattern of one is a valid value of the other; the slice keeps the
    // lifetime and length of `v`.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<InkVertexPod>(), v.len()) }
}

/// The variant name of a render error: never its text, which can carry a file path or document
/// content (pre-flight P3, spec §13.3).
fn error_kind(error: &RenderError) -> &'static str {
    match error {
        RenderError::MuPdf(_) => "MuPdf",
        RenderError::Password => "Password",
        RenderError::Io(_) => "Io",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
    }
}

/// The PDF page a document page shows, if it is PDF-backed.
fn pdf_page_of(desc: &PageDescriptor) -> Option<u32> {
    match desc.geometry.kind {
        PageKind::PdfBacked { pdf_page, .. } => Some(pdf_page),
        PageKind::Note | PageKind::EpubPending => None,
    }
}

/// Whether a link target may be shown and opened: in-document pages and `http`, `https` or
/// `mailto` URIs (CA27; C4 already drops the rest, this is the canvas's own check).
fn link_allowed(target: &LinkTarget) -> bool {
    match target {
        LinkTarget::Page(_) => true,
        LinkTarget::Uri(uri) => uri.split_once(':').is_some_and(|(scheme, _)| {
            ["http", "https", "mailto"]
                .iter()
                .any(|s| scheme.eq_ignore_ascii_case(s))
        }),
    }
}

fn quad_pod(q: &Quad) -> QuadF {
    QuadF { p: q.p }
}

/// A finite, positive zoom × devicePixelRatio (1 otherwise).
fn sane_zoom(zoom_dpr: f32) -> f32 {
    if zoom_dpr.is_finite() && zoom_dpr > 0.0 {
        zoom_dpr
    } else {
        1.0
    }
}

/// What `set_viewport` was last given.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    page: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    zoom: f32,
    dpr: f32,
}

/// One link of the current page, its target already checked and a page target turned into a
/// document page (the PDF page it names, through the session's page list).
#[derive(Clone, Debug, PartialEq)]
struct StoredLink {
    rect: Rect,
    /// 1 page, 2 URI (`LinkHit.kind`).
    kind: u8,
    page: u32,
    uri: String,
}

/// Text, links and render errors, keyed by PDF page, kept for `centre ± TEXT_WINDOW`.
#[derive(Default)]
struct PageCaches {
    centre: Option<u32>,
    text: HashMap<u32, Arc<PageText>>,
    links: HashMap<u32, Vec<StoredLink>>,
    errors: HashMap<u32, &'static str>,
}

impl PageCaches {
    fn in_window(&self, pdf_page: u32) -> bool {
        self.centre
            .is_some_and(|c| pdf_page.abs_diff(c) <= TEXT_WINDOW)
    }

    /// Moves the window to `centre` and drops everything outside it.
    fn recentre(&mut self, centre: u32) {
        self.centre = Some(centre);
        let keep = |p: &u32| p.abs_diff(centre) <= TEXT_WINDOW;
        self.text.retain(|p, _| keep(p));
        self.links.retain(|p, _| keep(p));
        self.errors.retain(|p, _| keep(p));
    }
}

/// An image asset of the current page with the bytes C++ decodes (an `Mmap` of the blob or a copy).
struct FrameImage {
    id: u64,
    asset: [u8; 16],
    bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
}

/// Everything the ink job prepared for one page: the ink, which of its layers show, the template
/// as meshes (template space), the per-mesh draw facts and the image assets.
struct InkFrame {
    page: u32,
    ink: Option<Arc<PageInk>>,
    /// By layer index; a layer not listed shows.
    layer_visible: Vec<bool>,
    /// The page's PDF/EPUB background shows (SceneInfo; true when the page says nothing).
    document_visible: bool,
    template: Vec<(Vec<InkVertex>, Vec<u16>)>,
    /// Per mesh of `ink`: the `AnchoredGroup` it belongs to, or -1.
    anchors: Vec<i32>,
    /// Per mesh of `ink`: stroke starts when it is drawn per stroke (CA27), else `None`.
    starts: Vec<Option<Vec<u32>>>,
    images: Vec<FrameImage>,
}

impl InkFrame {
    fn empty(page: u32) -> InkFrame {
        InkFrame {
            page,
            ink: None,
            layer_visible: Vec::new(),
            document_visible: true,
            template: Vec::new(),
            anchors: Vec::new(),
            starts: Vec::new(),
            images: Vec::new(),
        }
    }

    fn layer_shown(&self, layer: u8) -> bool {
        self.layer_visible
            .get(usize::from(layer))
            .copied()
            .unwrap_or(true)
    }

    fn image_bytes(&self, id: u64) -> Option<&[u8]> {
        self.images
            .iter()
            .find(|i| i.id == id)
            .map(|i| (*i.bytes).as_ref())
    }
}

/// The part of a canvas the render router, the ink job and the session reach (`CanvasSink`).
struct Shared {
    link: Weak<SessionLink>,
    key: DocKey,
    cpu: &'static TileCache,
    meshes: &'static MeshCache,
    /// The page epoch: bumped on every page change; tiles of another epoch are dropped.
    epoch: AtomicU64,
    /// The ink job generation: bumped for every job, so a superseded job stops early.
    ink_epoch: AtomicU64,
    /// Tiles in `cpu` waiting for `take_tiles`, oldest first.
    ready: Mutex<VecDeque<TileKey>>,
    /// The ink job's latest result.
    frame: Mutex<Option<Arc<InkFrame>>>,
    /// A frame was published since `take_ink` last looked.
    ink_changed: AtomicBool,
    pages: Mutex<PageCaches>,
    /// Errors of the ink job by document page (an unreadable `.rm`): `Io` or `Format`.
    ink_errors: Mutex<HashMap<u32, &'static str>>,
    /// The zoom × devicePixelRatio each document page's cached ink was tessellated at.
    built: Mutex<HashMap<u32, f32>>,
    /// The session's pages, hidden bits or find highlights changed (`pages_changed`).
    stale: AtomicBool,
    /// Image ids, never reused within the canvas.
    next_image: AtomicU64,
}

impl Shared {
    fn new(
        link: Weak<SessionLink>,
        key: DocKey,
        cpu: &'static TileCache,
        meshes: &'static MeshCache,
    ) -> Arc<Shared> {
        Arc::new(Shared {
            link,
            key,
            cpu,
            meshes,
            epoch: AtomicU64::new(0),
            ink_epoch: AtomicU64::new(0),
            ready: Mutex::new(VecDeque::new()),
            frame: Mutex::new(None),
            ink_changed: AtomicBool::new(false),
            pages: Mutex::new(PageCaches::default()),
            ink_errors: Mutex::new(HashMap::new()),
            built: Mutex::new(HashMap::new()),
            stale: AtomicBool::new(false),
            next_image: AtomicU64::new(1),
        })
    }

    fn wake(&self) {
        if let Some(link) = self.link.upgrade() {
            link.wake();
        }
    }

    /// Makes `key` (whose pixels are in `cpu`) ready for `take_tiles` unless it already is.
    fn make_ready(&self, key: TileKey) {
        let mut ready = lock(&self.ready);
        if !ready.contains(&key) {
            if ready.len() >= READY_CAP {
                ready.pop_front();
            }
            ready.push_back(key);
        }
    }

    /// Publishes `frame` unless a newer job started since `epoch` (checked under the frame lock, so
    /// an older job can never overwrite a newer one).
    fn publish(&self, frame: InkFrame, epoch: u64, error: Option<&'static str>) -> bool {
        let page = frame.page;
        {
            let mut slot = lock(&self.frame);
            if self.ink_epoch.load(Ordering::Acquire) != epoch {
                return false;
            }
            *slot = Some(Arc::new(frame));
            self.ink_changed.store(true, Ordering::Release);
        }
        let mut errors = lock(&self.ink_errors);
        match error {
            Some(kind) => {
                errors.insert(page, kind);
            }
            None => {
                errors.remove(&page);
            }
        }
        drop(errors);
        self.wake();
        true
    }

    /// Stores the links of `pdf_page` with their targets checked; a page target becomes the
    /// document page that shows it (a link to a PDF page no document page shows is dropped).
    fn store_links(&self, pdf_page: u32, links: Vec<PageLink>) {
        if !lock(&self.pages).in_window(pdf_page) {
            return;
        }
        let pages = self.link.upgrade().map(|l| l.pages.load_full());
        let mut by_pdf: HashMap<u32, u32> = HashMap::new();
        if links
            .iter()
            .any(|l| matches!(l.target, LinkTarget::Page(_)))
            && let Some(pages) = &pages
        {
            for (i, desc) in pages.iter().enumerate() {
                if let (Some(p), Ok(i)) = (pdf_page_of(desc), u32::try_from(i)) {
                    by_pdf.entry(p).or_insert(i);
                }
            }
        }
        let stored: Vec<StoredLink> = links
            .into_iter()
            .filter(|l| link_allowed(&l.target))
            .filter_map(|l| match l.target {
                LinkTarget::Page(n) => by_pdf.get(&n).map(|&page| StoredLink {
                    rect: l.rect,
                    kind: 1,
                    page,
                    uri: String::new(),
                }),
                LinkTarget::Uri(uri) => Some(StoredLink {
                    rect: l.rect,
                    kind: 2,
                    page: 0,
                    uri,
                }),
            })
            .collect();
        let mut caches = lock(&self.pages);
        if caches.in_window(pdf_page) {
            caches.links.insert(pdf_page, stored);
        }
    }
}

impl CanvasSink for Shared {
    fn on_render(&self, event: RenderEvent) {
        match event {
            RenderEvent::Tile { key, buf, epoch } => {
                // A stale tile is dropped here, and its buffer goes back to the pool.
                if key.doc != self.key || epoch != self.epoch.load(Ordering::Acquire) {
                    return;
                }
                self.cpu.insert(key, buf);
                lock(&self.pages).errors.remove(&key.page);
                self.make_ready(key);
                self.wake();
            }
            RenderEvent::Text {
                doc, page, text, ..
            } => {
                if doc != self.key {
                    return;
                }
                let mut caches = lock(&self.pages);
                if caches.in_window(page) {
                    caches.text.insert(page, text);
                    drop(caches);
                    self.wake();
                }
            }
            RenderEvent::Links { doc, page, links } => {
                if doc == self.key {
                    self.store_links(page, links);
                    self.wake();
                }
            }
            RenderEvent::PageError { doc, page, reason } => {
                if doc != self.key {
                    return;
                }
                let kind = error_kind(&reason);
                tracing::warn!(page, kind = %kind, "a page could not be rendered");
                let mut caches = lock(&self.pages);
                if caches.in_window(page) {
                    caches.errors.insert(page, kind);
                    drop(caches);
                    self.wake();
                }
            }
            RenderEvent::Info { .. }
            | RenderEvent::NeedsPassword { .. }
            | RenderEvent::SearchHits { .. } => {}
        }
    }

    fn pages_changed(&self) {
        self.stale.store(true, Ordering::Release);
        self.wake();
    }
}

/// Where a mesh of `take_ink` comes from.
#[derive(Clone, Copy, Debug)]
enum Source {
    Template(usize),
    Ink(usize),
}

/// A tile asked for and not yet handed over.
#[derive(Clone, Copy, Debug)]
struct Requested {
    at: Instant,
    retried: bool,
}

/// What the ink job's result depends on beyond the page: the descriptions, the Methods templates
/// and the hidden bits (compared by identity, so a `pages_changed` that only moved find
/// highlights starts no job).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Inputs {
    pages: usize,
    methods: usize,
    hidden: u8,
}

/// The canvas side of one session.
struct CanvasBackend {
    link: Option<Arc<SessionLink>>,
    shared: Arc<Shared>,
    page: Option<u32>,
    pdf_page: Option<u32>,
    view: Option<View>,
    level: Option<i8>,
    inputs: Inputs,
    /// The zoom × devicePixelRatio of the last ink job.
    built_zoom: f32,
    uploading: HashMap<u64, Arc<PooledBuffer>>,
    next_handle: u64,
    /// Tiles of the current page handed to C++ (level, tx, ty), within the extended view at the
    /// current level, which PageCanvas keeps on the GPU.
    delivered: HashSet<(i8, u16, u16)>,
    requested: HashMap<(i8, u16, u16), Requested>,
    /// Mesh ids C++ holds.
    sent: Vec<u64>,
    /// Where each mesh handed over by the last `take_ink` comes from (`by_id` indexes it).
    slots: Vec<Source>,
    by_id: HashMap<u64, usize>,
    /// The ink indices of the sent page meshes, in order (images' `before_mesh`).
    sent_ink: Vec<u32>,
    /// The frame the sent meshes borrow from.
    frame: Option<Arc<InkFrame>>,
    /// `take_ink` must hand every mesh over again (device loss).
    resend: bool,
    next_mesh_id: u64,
    visible: bool,
}

fn canvas_backend_for(session_id: u64) -> Box<CanvasBackend> {
    let link = app_core::current().and_then(|core| core.sessions.get(session_id));
    Box::new(CanvasBackend::new(link, cpu_tiles(), meshes()))
}

fn tile_buf_pixels(buf: &TileBuf) -> &[u8] {
    buf.0.as_ref().map_or(&[], |b| b.as_slice())
}

/// The pixels of one tile, handed to C++ for upload: the pool's buffer itself (zero copies after
/// the pool's single `memcpy`, CA23), dropped by the `QImage` cleanup function once Qt uploaded it.
struct TileBuf(Option<Arc<PooledBuffer>>);

impl CanvasBackend {
    /// A backend for `link` (none: an inert backend whose every call returns an empty value).
    fn new(
        link: Option<Arc<SessionLink>>,
        cpu: &'static TileCache,
        meshes: &'static MeshCache,
    ) -> CanvasBackend {
        let key = link.as_ref().map_or(DocKey(0), |l| l.key);
        let shared = Shared::new(
            link.as_ref().map_or_else(Weak::new, Arc::downgrade),
            key,
            cpu,
            meshes,
        );
        if let Some(link) = &link {
            let sink: Arc<dyn CanvasSink> = shared.clone();
            *lock(&link.canvas) = Some(Arc::downgrade(&sink));
        }
        #[cfg(feature = "test-seams")]
        {
            // `Seams.canvas(json)` sets `pagePartial`; wake the canvas so the property follows.
            let weak = Arc::downgrade(&shared);
            app_core::seams::on_override(Box::new(move || {
                if let Some(s) = weak.upgrade() {
                    s.wake();
                }
            }));
        }
        CanvasBackend {
            link,
            shared,
            page: None,
            pdf_page: None,
            view: None,
            level: None,
            inputs: Inputs::default(),
            built_zoom: 0.0,
            uploading: HashMap::new(),
            next_handle: 1,
            delivered: HashSet::new(),
            requested: HashMap::new(),
            sent: Vec::new(),
            slots: Vec::new(),
            by_id: HashMap::new(),
            sent_ink: Vec::new(),
            frame: None,
            resend: false,
            next_mesh_id: 1,
            visible: false,
        }
    }

    /// The PDF page of document page `page`, from the session's descriptions (O(1)).
    fn pdf_page_for(&self, page: u32) -> Option<u32> {
        let link = self.link.as_ref()?;
        let pages = link.pages.load();
        pdf_page_of(pages.get(usize::try_from(page).ok()?)?)
    }

    fn inputs_of(link: &SessionLink) -> Inputs {
        Inputs {
            pages: Arc::as_ptr(&link.pages.load_full()) as usize,
            methods: Arc::as_ptr(&link.methods.load_full()) as usize,
            hidden: link.hidden.load(Ordering::Acquire),
        }
    }

    /// The current page's frame, if the ink job has published one for it.
    fn current_frame(&self) -> Option<Arc<InkFrame>> {
        let page = self.page?;
        lock(&self.shared.frame).clone().filter(|f| f.page == page)
    }

    fn document_visible(&self) -> bool {
        self.current_frame().is_none_or(|f| f.document_visible)
    }

    #[allow(clippy::too_many_arguments)]
    fn set_viewport(
        &mut self,
        page: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        zoom: f32,
        dpr: f32,
        settled: bool,
    ) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let view = View {
            page,
            x,
            y,
            w,
            h,
            zoom,
            dpr,
        };
        let zoom_dpr = sane_zoom(zoom * dpr);
        let stale = self.shared.stale.swap(false, Ordering::AcqRel);
        let pages = link.pages.load_full();
        let desc = usize::try_from(page).ok().and_then(|i| pages.get(i));
        let pdf_page = desc.and_then(pdf_page_of);
        let page_changed = self.page != Some(page);
        let pdf_changed = page_changed || self.pdf_page != pdf_page;
        if page_changed {
            self.enter_page(page);
        }
        if pdf_changed {
            self.enter_pdf_page(pdf_page);
        }
        let inputs = Self::inputs_of(&link);
        let inputs_changed = inputs != self.inputs;
        self.inputs = inputs;
        let zoom_moved = settled
            && (zoom_dpr > self.built_zoom * RETESSELLATE_FACTOR
                || zoom_dpr * RETESSELLATE_FACTOR < self.built_zoom);
        // New descriptions, Methods templates or hidden bits (pages_changed) change the ink job's
        // result; moved find highlights alone do not.
        if page_changed || inputs_changed || zoom_moved {
            self.start_ink(&link, page, zoom_dpr);
        }
        let level = match (settled, self.level) {
            (false, Some(kept)) => kept,
            _ => level_for(zoom_dpr),
        };
        let view_changed =
            pdf_changed || self.view != Some(view) || self.level != Some(level) || stale;
        self.view = Some(view);
        self.level = Some(level);
        let (Some(desc), Some(pdf_page)) = (desc, pdf_page) else {
            return;
        };
        if !self.document_visible() {
            return;
        }
        // GPU scaling while a gesture runs (spec §8.3): the plan stays at the kept level.
        let zoom_for_level = if settled {
            zoom_dpr
        } else {
            level_scale(level)
        };
        let info = link.pdf_info.load();
        let plan = plan_tiles(
            &desc.geometry,
            info.as_deref(),
            Rect { x, y, w, h },
            zoom_for_level,
        );
        if view_changed {
            // PageCanvas keeps the tiles of the extended view at every level; past it, a tile may
            // be evicted, so it is no longer counted as handed over.
            let keep: HashSet<(u16, u16)> =
                plan.visible.iter().chain(&plan.prefetch).copied().collect();
            let level = plan.level;
            self.delivered
                .retain(|t| t.0 == level && keep.contains(&(t.1, t.2)));
            self.requested
                .retain(|t, _| t.0 == level && keep.contains(&(t.1, t.2)));
        }
        let now = Instant::now();
        let missing = self.missing(pdf_page, plan.level, &plan.visible);
        let due = !view_changed
            && missing.iter().any(|&(tx, ty)| {
                self.requested
                    .get(&(plan.level, tx, ty))
                    .is_some_and(|r| !r.retried && now.duration_since(r.at) >= RETRY_AFTER)
            });
        let core = app_core::current();
        let epoch = self.shared.epoch.load(Ordering::Acquire);
        let doc = self.shared.key;
        let send = |page: u32, level: i8, tiles: Vec<(u16, u16)>, priority: Priority| {
            if let Some(core) = &core {
                let req = TileRequest {
                    doc,
                    page,
                    level,
                    tiles,
                    priority,
                    epoch,
                };
                core.render.with_pool(|p| p.request_tiles(req));
            }
        };
        if !missing.is_empty() && (view_changed || due) {
            for &(tx, ty) in &missing {
                let entry = self
                    .requested
                    .entry((plan.level, tx, ty))
                    .or_insert(Requested {
                        at: now,
                        retried: false,
                    });
                if due {
                    entry.retried = true;
                    entry.at = now;
                }
            }
            send(pdf_page, plan.level, missing, Priority::Visible);
        }
        if settled && view_changed {
            let prefetch = self.missing(pdf_page, plan.level, &plan.prefetch);
            if !prefetch.is_empty() {
                send(pdf_page, plan.level, prefetch, Priority::Prefetch);
            }
            // The first screenful of the next page and the last of the previous one (spec §8.3).
            for (adjacent, from_top) in [(page.checked_sub(1), false), (page.checked_add(1), true)]
            {
                let Some(a) = adjacent
                    .and_then(|a| usize::try_from(a).ok())
                    .and_then(|a| pages.get(a))
                else {
                    continue;
                };
                let Some(a_pdf) = pdf_page_of(a) else {
                    continue;
                };
                let tiles: Vec<(u16, u16)> =
                    plan_adjacent(&a.geometry, info.as_deref(), w, h, zoom_for_level, from_top)
                        .into_iter()
                        .filter(|&(tx, ty)| {
                            self.shared
                                .cpu
                                .get(&TileKey {
                                    doc: self.shared.key,
                                    page: a_pdf,
                                    level: plan.level,
                                    tx,
                                    ty,
                                })
                                .is_none()
                        })
                        .collect();
                if !tiles.is_empty() {
                    send(a_pdf, plan.level, tiles, Priority::Prefetch);
                }
            }
        }
    }

    /// The tiles of `tiles` neither handed over nor waiting in the CPU cache (those are made ready
    /// for `take_tiles` again).
    fn missing(&self, pdf_page: u32, level: i8, tiles: &[(u16, u16)]) -> Vec<(u16, u16)> {
        let mut out = Vec::new();
        for &(tx, ty) in tiles {
            if self.delivered.contains(&(level, tx, ty)) {
                continue;
            }
            let key = TileKey {
                doc: self.shared.key,
                page: pdf_page,
                level,
                tx,
                ty,
            };
            if self.shared.cpu.get(&key).is_some() {
                self.shared.make_ready(key);
                continue;
            }
            out.push((tx, ty));
        }
        out
    }

    /// A new document page: a new epoch (stale tiles and text are dropped), nothing handed over,
    /// and the old page's meshes are taken back at the next `take_ink` (until the new page's ink
    /// arrives the canvas shows none).
    fn enter_page(&mut self, page: u32) {
        let epoch = self.shared.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.page = Some(page);
        self.resend = true;
        self.uploading.clear();
        self.delivered.clear();
        self.requested.clear();
        self.shared.meshes.set_visible(self.shared.key, &[page]);
        if let Some(core) = app_core::current() {
            core.render
                .with_pool(|p| p.set_epoch(self.shared.key, epoch));
        }
    }

    /// The PDF page shown changed: move the text window and ask for the page's text and links.
    fn enter_pdf_page(&mut self, pdf_page: Option<u32>) {
        self.pdf_page = pdf_page;
        self.delivered.clear();
        self.requested.clear();
        let Some(pdf_page) = pdf_page else {
            return;
        };
        let (want_text, want_links) = {
            let mut caches = lock(&self.shared.pages);
            caches.recentre(pdf_page);
            (
                !caches.text.contains_key(&pdf_page),
                !caches.links.contains_key(&pdf_page),
            )
        };
        let epoch = self.shared.epoch.load(Ordering::Acquire);
        if let Some(core) = app_core::current() {
            core.render.with_pool(|p| {
                if want_text {
                    p.request_text(self.shared.key, pdf_page, epoch);
                }
                if want_links {
                    p.request_links(self.shared.key, pdf_page);
                }
            });
        }
    }

    /// Starts the ink job of `page` on the interactive pool; an older job stops at its next check.
    fn start_ink(&mut self, link: &Arc<SessionLink>, page: u32, zoom_dpr: f32) {
        let epoch = self.shared.ink_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.built_zoom = zoom_dpr;
        let Some(core) = app_core::current() else {
            return;
        };
        let shared = Arc::downgrade(&self.shared);
        let link = Arc::downgrade(link);
        core.interactive
            .spawn(move || ink_job(&shared, &link, page, epoch, zoom_dpr));
    }

    fn take_tiles(&mut self, max: u32) -> Vec<ReadyTile> {
        let (Some(page), Some(pdf_page)) = (self.page, self.pdf_page) else {
            return Vec::new();
        };
        if !self.document_visible() {
            return Vec::new();
        }
        let max = usize::try_from(max).unwrap_or(usize::MAX);
        let mut out = Vec::new();
        let mut ready = lock(&self.shared.ready);
        let mut i = 0;
        while i < ready.len() && out.len() < max {
            let Some(&key) = ready.get(i) else {
                break;
            };
            if key.page != pdf_page {
                i += 1;
                continue;
            }
            ready.remove(i);
            // Gone when the CPU cache evicted it meanwhile; the next set_viewport asks again.
            let Some(buf) = self.shared.cpu.take(&key) else {
                continue;
            };
            let handle = self.next_handle;
            self.next_handle += 1;
            out.push(ReadyTile {
                page,
                level: key.level,
                tx: key.tx,
                ty: key.ty,
                width: buf.width(),
                height: buf.height(),
                handle,
            });
            self.uploading.insert(handle, buf);
            self.delivered.insert((key.level, key.tx, key.ty));
        }
        out
    }

    fn take_tile_buffer(&mut self, handle: u64) -> Box<TileBuf> {
        Box::new(TileBuf(self.uploading.remove(&handle)))
    }

    fn take_ink(&mut self) -> Vec<InkMeshRef> {
        let changed = self.shared.ink_changed.swap(false, Ordering::AcqRel);
        if !changed && !self.resend {
            return Vec::new();
        }
        self.resend = false;
        let frame = self.current_frame();
        let mut out: Vec<InkMeshRef> = self
            .sent
            .drain(..)
            .map(|id| InkMeshRef {
                id,
                removed: true,
                ..InkMeshRef::default()
            })
            .collect();
        self.slots.clear();
        self.by_id.clear();
        self.sent_ink.clear();
        self.frame = frame.clone();
        let Some(frame) = frame else {
            return out;
        };
        for (i, (v, idx)) in frame.template.iter().enumerate() {
            let id = self.add_slot(Source::Template(i));
            out.push(InkMeshRef {
                id,
                layer: TEMPLATE_LAYER,
                class: pl_render::pens::InkClass::Capsule as u8,
                blend: pl_render::ink::Blend::Normal as u8,
                removed: false,
                anchor_group: -1,
                vertex_count: u32::try_from(v.len()).unwrap_or(u32::MAX),
                index_count: u32::try_from(idx.len()).unwrap_or(u32::MAX),
                per_stroke: false,
            });
        }
        if let Some(ink) = &frame.ink {
            for (i, mesh) in ink.meshes.iter().enumerate() {
                if !frame.layer_shown(mesh.layer)
                    || mesh.vertices.is_empty()
                    || mesh.indices.is_empty()
                {
                    continue;
                }
                let Ok(index) = u32::try_from(i) else {
                    break;
                };
                let id = self.add_slot(Source::Ink(i));
                self.sent_ink.push(index);
                out.push(InkMeshRef {
                    id,
                    layer: mesh.layer.min(MAX_INK_LAYER),
                    class: mesh.class as u8,
                    blend: mesh.blend as u8,
                    removed: false,
                    anchor_group: frame.anchors.get(i).copied().unwrap_or(-1),
                    vertex_count: u32::try_from(mesh.vertices.len()).unwrap_or(u32::MAX),
                    index_count: u32::try_from(mesh.indices.len()).unwrap_or(u32::MAX),
                    per_stroke: frame.starts.get(i).is_some_and(Option::is_some),
                });
            }
        }
        out
    }

    fn add_slot(&mut self, source: Source) -> u64 {
        let id = self.next_mesh_id;
        self.next_mesh_id += 1;
        self.by_id.insert(id, self.slots.len());
        self.slots.push(source);
        self.sent.push(id);
        id
    }

    fn slot(&self, mesh: &InkMeshRef) -> Option<(Source, &InkFrame)> {
        let source = *self.slots.get(*self.by_id.get(&mesh.id)?)?;
        Some((source, self.frame.as_deref()?))
    }

    fn mesh_vertices<'a>(&'a self, mesh: &InkMeshRef) -> &'a [InkVertexPod] {
        let vertices = self.slot(mesh).and_then(|(source, frame)| match source {
            Source::Template(c) => frame.template.get(c).map(|(v, _)| v.as_slice()),
            Source::Ink(m) => frame
                .ink
                .as_ref()?
                .meshes
                .get(m)
                .map(|m| m.vertices.as_slice()),
        });
        as_pod(vertices.unwrap_or(&[]))
    }

    fn mesh_indices<'a>(&'a self, mesh: &InkMeshRef) -> &'a [u16] {
        self.slot(mesh)
            .and_then(|(source, frame)| match source {
                Source::Template(c) => frame.template.get(c).map(|(_, i)| i.as_slice()),
                Source::Ink(m) => frame
                    .ink
                    .as_ref()?
                    .meshes
                    .get(m)
                    .map(|m| m.indices.as_slice()),
            })
            .unwrap_or(&[])
    }

    fn mesh_strokes<'a>(&'a self, mesh: &InkMeshRef) -> &'a [u32] {
        self.slot(mesh)
            .and_then(|(source, frame)| match source {
                Source::Template(_) => None,
                Source::Ink(m) => frame.starts.get(m)?.as_deref(),
            })
            .unwrap_or(&[])
    }

    fn hidden(&self) -> u8 {
        self.link
            .as_ref()
            .map_or(0, |l| l.hidden.load(Ordering::Acquire))
    }

    fn highlights(&self, page: u32) -> Vec<HighlightPod> {
        if self.hidden() & HIDE_HIGHLIGHTS != 0 {
            return Vec::new();
        }
        let Some(frame) = self.frame.as_ref().filter(|f| f.page == page) else {
            return Vec::new();
        };
        let Some(ink) = &frame.ink else {
            return Vec::new();
        };
        ink.highlights
            .iter()
            .filter(|h| frame.layer_shown(h.layer))
            .map(|h| HighlightPod {
                x: h.rect.x,
                y: h.rect.y,
                w: h.rect.w,
                h: h.rect.h,
                rgba: h.rgba,
            })
            .collect()
    }

    fn images(&self, page: u32) -> Vec<ImagePod> {
        let Some(frame) = self.frame.as_ref().filter(|f| f.page == page) else {
            return Vec::new();
        };
        let Some(ink) = &frame.ink else {
            return Vec::new();
        };
        ink.images
            .iter()
            .filter(|p| frame.layer_shown(p.layer))
            .filter_map(|p| {
                let image = frame.images.iter().find(|i| i.asset == p.asset)?;
                let [a, b, c, d] = p.quad;
                Some(ImagePod {
                    id: image.id,
                    quad: [a[0], a[1], b[0], b[1], c[0], c[1], d[0], d[1]],
                    layer: p.layer.min(MAX_INK_LAYER),
                    // Its position among the meshes this canvas handed over (the meshes of
                    // hidden layers are not handed over), so PageCanvas can place it.
                    before_mesh: u32::try_from(
                        self.sent_ink.partition_point(|&i| i < p.before_mesh),
                    )
                    .unwrap_or(u32::MAX),
                })
            })
            .collect()
    }

    fn image_bytes(&self, id: u64) -> &[u8] {
        self.frame
            .as_ref()
            .and_then(|f| f.image_bytes(id))
            .unwrap_or(&[])
    }

    fn page_geometry(&self, page: u32) -> PageGeom {
        let Some(link) = &self.link else {
            return PageGeom::default();
        };
        let pages = link.pages.load();
        let Some(desc) = usize::try_from(page).ok().and_then(|i| pages.get(i)) else {
            return PageGeom::default();
        };
        let g = &desc.geometry;
        PageGeom {
            width: g.width,
            height: g.height,
            content_x: g.content.x,
            content_y: g.content.y,
            content_w: g.content.w,
            content_h: g.content.h,
            kind: match g.kind {
                PageKind::Note => 0,
                PageKind::PdfBacked { .. } => 1,
                PageKind::EpubPending => 2,
            },
            valid: true,
        }
    }

    fn page_error(&self, page: u32) -> String {
        if let Some(pdf) = self.pdf_page_for(page)
            && let Some(kind) = lock(&self.shared.pages).errors.get(&pdf)
        {
            return (*kind).to_owned();
        }
        lock(&self.shared.ink_errors)
            .get(&page)
            .map_or_else(String::new, |k| (*k).to_owned())
    }

    fn page_partial(&self, page: u32) -> bool {
        let over_budget = lock(&self.shared.frame)
            .as_ref()
            .filter(|f| f.page == page)
            .and_then(|f| f.ink.as_ref())
            .is_some_and(|ink| ink.over_budget);
        over_budget
            || app_core::seams::canvas_override()
                .and_then(|v| v.get("pagePartial").and_then(serde_json::Value::as_bool))
                .unwrap_or(false)
    }

    fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        let mode = if visible {
            (VISIBLE.fetch_add(1, Ordering::AcqRel) == 0).then_some(MemoryMode::Normal)
        } else {
            (VISIBLE.fetch_sub(1, Ordering::AcqRel) == 1).then_some(MemoryMode::Hidden)
        };
        if let Some(mode) = mode {
            self.shared.cpu.set_mode(mode);
            self.shared.meshes.set_mode(mode);
            if let Some(core) = app_core::current() {
                core.render.set_memory_mode(mode);
            }
        }
    }

    fn text_of(&self, page: u32) -> Option<Arc<PageText>> {
        let pdf = self.pdf_page_for(page)?;
        lock(&self.shared.pages).text.get(&pdf).cloned()
    }

    fn text_hit(&self, page: u32, x: f32, y: f32) -> i32 {
        self.text_of(page)
            .and_then(|t| t.hit(x, y))
            .map_or(-1, |n| i32::try_from(n).unwrap_or(i32::MAX))
    }

    fn selection_quads(&self, page: u32, a: u32, b: u32) -> Vec<QuadF> {
        self.text_of(page).map_or_else(Vec::new, |t| {
            t.selection_quads(a, b).iter().map(quad_pod).collect()
        })
    }

    fn copy_selection(&self, page: u32, a: u32, b: u32) -> String {
        self.text_of(page)
            .map_or_else(String::new, |t| t.copy(a, b))
    }

    fn find_quads(&self, page: u32) -> Vec<QuadF> {
        let Some(link) = &self.link else {
            return Vec::new();
        };
        link.find
            .load()
            .get(&page)
            .map_or_else(Vec::new, |quads| quads.iter().map(quad_pod).collect())
    }

    fn link_at(&self, page: u32, x: f32, y: f32) -> LinkHit {
        let Some(pdf) = self.pdf_page_for(page) else {
            return LinkHit::default();
        };
        let caches = lock(&self.shared.pages);
        let Some(links) = caches.links.get(&pdf) else {
            return LinkHit::default();
        };
        links
            .iter()
            .find(|l| {
                let r = l.rect;
                x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h
            })
            .map_or_else(LinkHit::default, |l| LinkHit {
                kind: l.kind,
                page: l.page,
                uri: l.uri.clone(),
                x: l.rect.x,
                y: l.rect.y,
                w: l.rect.w,
                h: l.rect.h,
            })
    }

    fn text_block(&self, _page: u32) -> TextBlockDesc {
        TextBlockDesc::default()
    }

    fn set_text_lines(&mut self, _page: u32, _lines: Vec<TextLineDesc>, _anchors: Vec<AnchorPos>) {}

    fn invalidate_gpu(&mut self) {
        // Every texture and node is gone (spec §13.1 device loss): hand everything over again.
        self.sent.clear();
        self.slots.clear();
        self.by_id.clear();
        self.sent_ink.clear();
        self.resend = true;
        self.uploading.clear();
        self.delivered.clear();
        self.requested.clear();
        if let Some(v) = self.view.take() {
            self.set_viewport(v.page, v.x, v.y, v.w, v.h, v.zoom, v.dpr, true);
        }
    }

    fn viewport_state(&self) -> ViewportStatePod {
        ViewportStatePod::default()
    }
}

impl Drop for CanvasBackend {
    fn drop(&mut self) {
        if self.visible {
            // No mode change: the last canvas closing is not every window hiding.
            VISIBLE.fetch_sub(1, Ordering::AcqRel);
        }
        // Stops a running ink job at its next check.
        self.shared.ink_epoch.fetch_add(1, Ordering::AcqRel);
        if let Some(link) = &self.link {
            let mut canvas = lock(&link.canvas);
            let ours = canvas
                .as_ref()
                .is_some_and(|w| std::ptr::addr_eq(w.as_ptr(), Arc::as_ptr(&self.shared)));
            if ours {
                *canvas = None;
            }
            drop(canvas);
            self.shared.meshes.set_visible(self.shared.key, &[]);
        }
    }
}

/// The ink job of one page (interactive pool): the page's scene, its ink (from the mesh cache, or
/// tessellated and cached), the template meshes, the per-mesh draw facts and the image assets.
/// Gives up as soon as a newer job starts.
fn ink_job(shared: &Weak<Shared>, link: &Weak<SessionLink>, page: u32, epoch: u64, zoom_dpr: f32) {
    let (Some(shared), Some(link), Some(core)) =
        (shared.upgrade(), link.upgrade(), app_core::current())
    else {
        return;
    };
    let stale = || shared.ink_epoch.load(Ordering::Acquire) != epoch;
    if stale() {
        return;
    }
    let pages = link.pages.load_full();
    let Some(desc) = usize::try_from(page).ok().and_then(|i| pages.get(i)) else {
        shared.publish(InkFrame::empty(page), epoch, None);
        return;
    };
    let mut frame = InkFrame::empty(page);
    let mut error = None;
    let mut background_visible = true;
    if let Some(rm) = desc.rm {
        match read_rm(&core, &rm) {
            Ok(Some(file)) => match file.scene() {
                Ok(scene) => {
                    frame.layer_visible = scene.layers().iter().map(|l| l.visible).collect();
                    background_visible = scene.background_visible();
                    frame.document_visible = scene.root_document_visible();
                    let cached = shared.meshes.get(shared.key, page).filter(|_| {
                        lock(&shared.built).get(&page).is_some_and(|&built| {
                            zoom_dpr <= built * RETESSELLATE_FACTOR
                                && zoom_dpr * RETESSELLATE_FACTOR >= built
                        })
                    });
                    let ink = match cached {
                        Some(ink) => ink,
                        None => {
                            let tolerance = INK_TOLERANCE_PX / zoom_dpr;
                            let Some(ink) = tessellate_page_cancellable(
                                &scene,
                                &core.pens,
                                tolerance,
                                epoch,
                                &shared.ink_epoch,
                            ) else {
                                return;
                            };
                            let ink = Arc::new(ink);
                            shared.meshes.insert(shared.key, page, Arc::clone(&ink));
                            lock(&shared.built).insert(page, zoom_dpr);
                            ink
                        }
                    };
                    frame.anchors = (0..ink.meshes.len())
                        .map(|i| {
                            let i = u32::try_from(i).unwrap_or(u32::MAX);
                            ink.anchored
                                .iter()
                                .position(|g| g.mesh_range.contains(&i))
                                .and_then(|g| i32::try_from(g).ok())
                                .unwrap_or(-1)
                        })
                        .collect();
                    frame.starts = ink
                        .meshes
                        .iter()
                        .map(|m| needs_per_stroke(m).then(|| stroke_starts(&m.vertices)))
                        .collect();
                    frame.ink = Some(ink);
                }
                Err(_) => error = Some("Format"),
            },
            Ok(None) => {}
            Err(kind) => error = Some(kind),
        }
    }
    if stale() {
        return;
    }
    let hidden = link.hidden.load(Ordering::Acquire);
    if hidden & HIDE_TEMPLATE == 0 && background_visible {
        frame.template =
            match &desc.background {
                Background::Template(TemplateRef::Builtin(name)) => template_mesh(
                    &builtin_template(name, desc.geometry.width, desc.geometry.height),
                ),
                Background::Template(TemplateRef::Methods(_)) => link
                    .methods
                    .load()
                    .get(&page)
                    .map_or_else(Vec::new, |prims| template_mesh(prims)),
                Background::None | Background::Pdf { .. } => Vec::new(),
            };
    }
    if let Some(ink) = frame.ink.clone()
        && !ink.images.is_empty()
    {
        let previous = lock(&shared.frame).clone();
        frame.images = resolve_images(&shared, &core, &link, &ink, &frame, previous.as_deref());
    }
    if let Some(kind) = error {
        tracing::warn!(page, kind = %kind, "a page's ink could not be read");
    }
    shared.publish(frame, epoch, error);
}

/// The page's `.rm` blob, parsed; `None` while it is not downloaded. Errors are kinds only.
fn read_rm(
    core: &app_core::Core,
    rm: &pl_format::ids::Hash,
) -> Result<Option<RmFile>, &'static str> {
    let Some(blobs) = core.sync.blobs() else {
        return Ok(None);
    };
    match blobs.get(rm) {
        Ok(Some(bytes)) => RmFile::parse(&bytes).map(Some).map_err(|_| "Format"),
        Ok(None) => Ok(None),
        Err(_) => Err("Io"),
    }
}

/// The bytes of every image asset `ink` places on a shown layer: the document's file named
/// `…/<asset uuid>.png` or `.jpg` (the blob mapped, not copied). Assets of the previous frame keep
/// their id and bytes; an asset that is not downloaded is left out until the next job.
fn resolve_images(
    shared: &Shared,
    core: &app_core::Core,
    link: &SessionLink,
    ink: &PageInk,
    frame: &InkFrame,
    previous: Option<&InkFrame>,
) -> Vec<FrameImage> {
    let mut wanted: Vec<[u8; 16]> = Vec::new();
    for p in &ink.images {
        if frame.layer_shown(p.layer) && !wanted.contains(&p.asset) {
            wanted.push(p.asset);
        }
    }
    let mut out = Vec::with_capacity(wanted.len());
    let mut files = None;
    for asset in wanted {
        if let Some(old) = previous.and_then(|f| f.images.iter().find(|i| i.asset == asset)) {
            out.push(FrameImage {
                id: old.id,
                asset,
                bytes: Arc::clone(&old.bytes),
            });
            continue;
        }
        if files.is_none() {
            files = Some(
                core.sync
                    .store()
                    .and_then(|store| store.files_of(link.doc).ok())
                    .unwrap_or_default(),
            );
        }
        let name = uuid::Uuid::from_bytes(asset).hyphenated().to_string();
        let found = files.iter().flatten().find(|f| {
            [".png", ".jpg"]
                .iter()
                .any(|ext| f.name.ends_with(&format!("/{name}{ext}")))
        });
        let bytes = found.and_then(|f| core.sync.blobs()?.get(&f.hash).ok().flatten());
        if let Some(bytes) = bytes {
            out.push(FrameImage {
                id: shared.next_image.fetch_add(1, Ordering::Relaxed),
                asset,
                bytes: Arc::new(bytes),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::fixtures::{LibraryShape, PayloadKind};
    use pl_format::ids::{DocId, Hash, PageId};
    use pl_format::rm::scene::SceneFlags;
    use pl_render::geom::{PageGeometry, PdfPageBox};
    use pl_render::ink::{Blend, HighlightRect, InkMesh};
    use pl_render::pens::InkClass;
    use pl_render::pool::RenderPool;
    use pl_render::pool::tiles::test_buffer;

    /// The documents `tests/cpp/tst_pagecanvas.cpp` and `tests/cpp/tst_canvas_gpu.cpp` open with
    /// `seam_session`: the first notebook of `seam_library(5, 1, 0, 0, 0)`, and the notebook and
    /// the PDF of `seam_library(9, 1, 1, 0, 0)`. C++ cannot list the seam library, so the tests
    /// name them; this test fails when the fixture generator changes them.
    const SEAM_NOTEBOOK_5: &str = "fad6e246-7125-4235-9b1a-399b7fc87089";
    const SEAM_NOTEBOOK_9: &str = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
    const SEAM_PDF_9: &str = "88b38eb0-12ab-4c26-9e36-a68577a50ede";

    /// Caches of their own, so no test sees another's tiles or meshes.
    fn caches() -> (&'static TileCache, &'static MeshCache) {
        (
            Box::leak(Box::new(TileCache::new(CPU_TILE_BUDGET))),
            Box::leak(Box::new(MeshCache::new(MESH_BUDGET))),
        )
    }

    fn pdf_page(i: u32) -> PageDescriptor {
        PageDescriptor {
            doc: DocKey(1),
            page: PageId(uuid::Uuid::from_u128(u128::from(i) + 1)),
            number: i + 1,
            geometry: PageGeometry::pdf_backed(
                i,
                &PdfPageBox {
                    crop_w_pt: 612.0,
                    crop_h_pt: 792.0,
                    rotate: 0,
                },
            ),
            rm: None,
            template: None,
            background: Background::Pdf {
                source: Hash([0; 32]),
                page: i,
            },
        }
    }

    /// A session link of `pages` PDF pages (document page n shows PDF page n).
    fn pdf_link(pages: u32) -> Arc<SessionLink> {
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        link.pages
            .store(Arc::new((0..pages).map(pdf_page).collect()));
        link
    }

    fn backend(link: &Arc<SessionLink>) -> CanvasBackend {
        let (cpu, meshes) = caches();
        CanvasBackend::new(Some(Arc::clone(link)), cpu, meshes)
    }

    fn view(b: &mut CanvasBackend, page: u32) {
        b.set_viewport(page, -300.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
    }

    fn tile(page: u32, tx: u16, epoch: u64) -> RenderEvent {
        RenderEvent::Tile {
            key: TileKey {
                doc: DocKey(1),
                page,
                level: 0,
                tx,
                ty: 0,
            },
            buf: test_buffer(64),
            epoch,
        }
    }

    fn quad(rgba: u32, x: f32) -> Vec<InkVertex> {
        (0..4)
            .map(|corner| InkVertex {
                p0: [x, 0.0],
                p1: [x + 10.0, 0.0],
                r0: 2.0,
                r1: 2.0,
                rgba,
                corner,
            })
            .collect()
    }

    fn mesh(layer: u8, class: InkClass, blend: Blend) -> InkMesh {
        InkMesh {
            vertices: quad(0x0000_00FF, f32::from(layer)),
            indices: vec![0, 1, 2, 2, 1, 3],
            bbox: Rect {
                x: 0.0,
                y: -2.0,
                w: 14.0,
                h: 4.0,
            },
            class,
            layer,
            blend,
            epoch: 0,
        }
    }

    fn frame(page: u32, ink: PageInk, layer_visible: Vec<bool>) -> InkFrame {
        let n = ink.meshes.len();
        InkFrame {
            page,
            starts: ink
                .meshes
                .iter()
                .map(|m| needs_per_stroke(m).then(|| stroke_starts(&m.vertices)))
                .collect(),
            ink: Some(Arc::new(ink)),
            layer_visible,
            document_visible: true,
            template: vec![(quad(0xC3C3_C3FF, 0.0), vec![0, 1, 2, 2, 1, 3])],
            anchors: vec![-1; n],
            images: Vec::new(),
        }
    }

    fn page_ink(meshes: Vec<InkMesh>) -> PageInk {
        PageInk {
            meshes,
            highlights: Vec::new(),
            anchored: Vec::new(),
            images: Vec::new(),
            flags: SceneFlags::default(),
            over_budget: false,
        }
    }

    #[test]
    fn as_pod_keeps_every_field() {
        let v = InkVertex {
            p0: [1.5, -2.5],
            p1: [3.25, 4.0],
            r0: 5.5,
            r1: 6.75,
            rgba: 0x1122_3344,
            corner: 0x0000_9902,
        };
        let pod = as_pod(std::slice::from_ref(&v));
        assert_eq!(pod.len(), 1);
        let p = pod[0];
        assert_eq!((p.p0x, p.p0y, p.p1x, p.p1y), (1.5, -2.5, 3.25, 4.0));
        assert_eq!((p.r0, p.r1), (5.5, 6.75));
        assert_eq!((p.rgba, p.corner), (0x1122_3344, 0x0000_9902));
    }

    #[test]
    fn the_class_and_blend_codes_are_the_ones_pagecanvas_reads() {
        // app/src/pagecanvas.cpp mirrors these numbers (`InkMeshRef.ink_class`, `.blend`).
        assert_eq!(
            [
                InkClass::Capsule as u8,
                InkClass::Translucent as u8,
                InkClass::Eraser as u8
            ],
            [0, 1, 2]
        );
        assert_eq!(
            [
                Blend::Normal as u8,
                Blend::Multiply as u8,
                Blend::GrainPencil as u8,
                Blend::GrainBrush as u8,
                Blend::DestinationOut as u8
            ],
            [0, 1, 2, 3, 4]
        );
        assert_eq!((TEMPLATE_LAYER, MAX_INK_LAYER), (255, 254));
    }

    #[test]
    fn a_stale_tile_is_dropped() {
        let link = pdf_link(1);
        let b = backend(&link);
        b.shared.epoch.store(3, Ordering::Release);
        b.shared.on_render(tile(0, 0, 2));
        assert!(
            lock(&b.shared.ready).is_empty(),
            "a stale tile is not ready"
        );
        assert_eq!(b.shared.cpu.weight(), 0, "nor cached: its buffer went back");
        b.shared.on_render(tile(0, 0, 3));
        assert_eq!(lock(&b.shared.ready).len(), 1);
        assert!(b.shared.cpu.weight() > 0);
        let mut other = tile(0, 1, 3);
        if let RenderEvent::Tile { key, .. } = &mut other {
            key.doc = DocKey(2);
        }
        b.shared.on_render(other);
        assert_eq!(
            lock(&b.shared.ready).len(),
            1,
            "another document's tile is dropped"
        );
    }

    #[test]
    fn take_tiles_returns_at_most_max_and_only_the_current_page() {
        let link = pdf_link(3);
        let mut b = backend(&link);
        view(&mut b, 0);
        let epoch = b.shared.epoch.load(Ordering::Acquire);
        for tx in 0..10 {
            b.shared.on_render(tile(0, tx, epoch));
        }
        for tx in 0..3 {
            b.shared.on_render(tile(1, tx, epoch));
        }
        let first = b.take_tiles(8);
        assert_eq!(first.len(), 8);
        assert!(first.iter().all(|t| t.page == 0 && t.level == 0));
        let pixels = b.take_tile_buffer(first[0].handle);
        assert_eq!(
            tile_buf_pixels(&pixels).len(),
            64,
            "the pool's buffer itself"
        );
        assert!(tile_buf_pixels(&b.take_tile_buffer(first[0].handle)).is_empty());
        let second = b.take_tiles(8);
        assert_eq!(second.len(), 2);
        assert!(b.take_tiles(8).is_empty());
        assert_eq!(
            lock(&b.shared.ready).len(),
            3,
            "page 1's tiles wait for page 1"
        );
        view(&mut b, 1);
        // A new page is a new epoch: tiles cached under the old one are still found by
        // set_viewport (they are in the CPU cache), not by epoch.
        assert_eq!(b.take_tiles(8).len(), 3);
    }

    #[test]
    fn take_ink_resends_everything_after_invalidate_gpu() {
        let link = pdf_link(1);
        let mut b = backend(&link);
        b.page = Some(0);
        let ink = page_ink(vec![
            mesh(0, InkClass::Capsule, Blend::Normal),
            mesh(0, InkClass::Capsule, Blend::GrainPencil),
        ]);
        assert!(b.shared.publish(frame(0, ink, vec![true]), 0, None));
        let refs = b.take_ink();
        assert_eq!(refs.len(), 3, "one template chunk and two meshes");
        assert!(refs.iter().all(|r| !r.removed));
        assert_eq!(refs[0].layer, TEMPLATE_LAYER);
        assert_eq!((refs[1].layer, refs[1].per_stroke), (0, false));
        assert_eq!((refs[2].blend, refs[2].per_stroke), (2, true));
        assert_eq!(b.mesh_vertices(&refs[1]).len(), 4);
        assert_eq!(b.mesh_indices(&refs[1]), &[0, 1, 2, 2, 1, 3]);
        assert_eq!(b.mesh_strokes(&refs[2]), &[0]);
        assert!(b.mesh_strokes(&refs[1]).is_empty());
        assert!(b.take_ink().is_empty(), "nothing new");
        b.invalidate_gpu();
        let again = b.take_ink();
        assert_eq!(again.len(), 3, "every mesh again");
        assert!(
            again.iter().all(|r| !r.removed),
            "C++ already dropped its nodes"
        );
        assert_eq!(b.mesh_vertices(&again[2]).len(), 4);
        assert!(
            b.mesh_vertices(&refs[2]).is_empty(),
            "an old id names nothing"
        );
        let ink = page_ink(vec![mesh(0, InkClass::Translucent, Blend::Multiply)]);
        assert!(b.shared.publish(frame(0, ink, vec![true]), 0, None));
        let next = b.take_ink();
        assert_eq!(next.iter().filter(|r| r.removed).count(), 3);
        assert_eq!(next.iter().filter(|r| !r.removed).count(), 2);
    }

    #[test]
    fn a_page_change_takes_the_old_meshes_back_at_once() {
        let link = pdf_link(2);
        let mut b = backend(&link);
        view(&mut b, 0);
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let ink = page_ink(vec![mesh(0, InkClass::Capsule, Blend::Normal)]);
        assert!(b.shared.publish(frame(0, ink, vec![true]), epoch, None));
        assert_eq!(b.take_ink().len(), 2, "template chunk and mesh");
        view(&mut b, 1);
        let refs = b.take_ink();
        assert_eq!(refs.len(), 2);
        assert!(
            refs.iter().all(|r| r.removed),
            "page 0's ink goes before page 1's arrives"
        );
        assert!(b.highlights(0).is_empty() && b.images(0).is_empty());
        assert!(b.take_ink().is_empty());
    }

    #[test]
    fn a_frame_of_a_superseded_job_is_not_published() {
        let link = pdf_link(1);
        let b = backend(&link);
        b.shared.ink_epoch.store(2, Ordering::Release);
        assert!(!b.shared.publish(InkFrame::empty(0), 1, None));
        assert!(lock(&b.shared.frame).is_none());
        assert!(b.shared.publish(InkFrame::empty(0), 2, Some("Format")));
        assert_eq!(b.page_error(0), "Format");
        assert!(b.shared.publish(InkFrame::empty(0), 2, None));
        assert_eq!(
            b.page_error(0),
            "",
            "a good job clears the page's ink error"
        );
    }

    /// One page's text from the render pool (`PageText` has no public constructor).
    fn page_text() -> Arc<PageText> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e11-text.pdf");
        std::fs::write(
            &path,
            crate::app_core::seams::synthetic_pdf(1, 612.0, 792.0, true, false),
        )
        .unwrap();
        let (tx, rx) = crossbeam_channel::bounded(16);
        let pool = RenderPool::new(1, 0, tx);
        pool.open(DocKey(9), path, None);
        pool.request_text(DocKey(9), 0, 1);
        let text = loop {
            match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                RenderEvent::Text { text, .. } => break text,
                RenderEvent::PageError { .. } => panic!("the synthetic PDF did not render"),
                _ => {}
            }
        };
        pool.shutdown();
        text
    }

    fn link_to(target: LinkTarget, x: f32) -> PageLink {
        PageLink {
            rect: Rect {
                x,
                y: 10.0,
                w: 50.0,
                h: 20.0,
            },
            target,
        }
    }

    #[test]
    fn text_and_links_keep_only_the_current_page_and_two_either_side() {
        let text = page_text();
        let link = pdf_link(12);
        let mut b = backend(&link);
        view(&mut b, 5);
        let feed = |b: &CanvasBackend, pages: std::ops::RangeInclusive<u32>| {
            for page in pages {
                b.shared.on_render(RenderEvent::Text {
                    doc: DocKey(1),
                    page,
                    text: Arc::clone(&text),
                    epoch: 0,
                });
                b.shared.on_render(RenderEvent::Links {
                    doc: DocKey(1),
                    page,
                    links: vec![link_to(LinkTarget::Page(3), -100.0)],
                });
            }
        };
        let kept = |b: &CanvasBackend| {
            let caches = lock(&b.shared.pages);
            let mut text: Vec<u32> = caches.text.keys().copied().collect();
            let mut links: Vec<u32> = caches.links.keys().copied().collect();
            text.sort_unstable();
            links.sort_unstable();
            (text, links)
        };
        feed(&b, 0..=10);
        assert_eq!(kept(&b), (vec![3, 4, 5, 6, 7], vec![3, 4, 5, 6, 7]));
        // The synthetic page's text "Paperline seam page 1" sits 72 pt below the top, 48 pt in.
        assert_eq!(b.copy_selection(5, 0, 8), "Paperline");
        assert!(
            b.text_hit(5, -790.0, 215.0) >= 0,
            "a point on the text hits it"
        );
        assert_eq!(b.text_hit(5, 0.0, 2000.0), -1, "far from any text");
        assert!(!b.selection_quads(5, 0, 8).is_empty());
        assert_eq!(
            b.text_hit(9, -790.0, 215.0),
            -1,
            "page 9 is outside the window"
        );
        assert_eq!(b.link_at(5, -90.0, 15.0).kind, 1);
        view(&mut b, 9);
        assert_eq!(kept(&b), (vec![7], vec![7]), "3..=6 are evicted");
        feed(&b, 0..=10);
        assert_eq!(kept(&b), (vec![7, 8, 9, 10], vec![7, 8, 9, 10]));
    }

    #[test]
    fn links_keep_safe_schemes_and_name_document_pages() {
        let link = pdf_link(4);
        let mut b = backend(&link);
        view(&mut b, 1);
        b.shared.on_render(RenderEvent::Links {
            doc: DocKey(1),
            page: 1,
            links: vec![
                link_to(LinkTarget::Uri("javascript:alert(1)".to_owned()), 0.0),
                link_to(LinkTarget::Uri("HTTPS://example.org/a".to_owned()), 100.0),
                link_to(LinkTarget::Page(3), 200.0),
                link_to(LinkTarget::Page(40), 300.0),
            ],
        });
        assert_eq!(b.link_at(1, 10.0, 15.0).kind, 0, "javascript: is dropped");
        let uri = b.link_at(1, 110.0, 15.0);
        assert_eq!((uri.kind, uri.uri.as_str()), (2, "HTTPS://example.org/a"));
        assert_eq!((uri.x, uri.y, uri.w, uri.h), (100.0, 10.0, 50.0, 20.0));
        let page = b.link_at(1, 210.0, 15.0);
        assert_eq!((page.kind, page.page), (1, 3));
        assert_eq!(
            b.link_at(1, 310.0, 15.0).kind,
            0,
            "a PDF page no document page shows"
        );
        assert_eq!(b.link_at(1, 10.0, 90.0).kind, 0, "outside every link");
    }

    /// A tracing writer that keeps what it is given.
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_page_error_stores_the_variant_name_only() {
        let link = pdf_link(4);
        let mut b = backend(&link);
        view(&mut b, 2);
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            b.shared.on_render(RenderEvent::PageError {
                doc: DocKey(1),
                page: 2,
                reason: RenderError::MuPdf(
                    "cannot open /srv/example/private-notes.pdf: no such file".to_owned(),
                ),
            });
        });
        assert_eq!(b.page_error(2), "MuPdf");
        assert_eq!(b.page_error(1), "");
        let stored: Vec<&str> = lock(&b.shared.pages).errors.values().copied().collect();
        assert!(
            stored
                .iter()
                .all(|s| !s.contains("private") && !s.contains('/'))
        );
        let logged = String::from_utf8(lock(&capture.0).clone()).unwrap();
        assert!(logged.contains("MuPdf"), "{logged}");
        assert!(!logged.contains("private"), "{logged}");
        let epoch = b.shared.epoch.load(Ordering::Acquire);
        b.shared.on_render(tile(2, 0, epoch));
        assert_eq!(b.page_error(2), "", "a tile that renders clears the error");
    }

    #[test]
    fn page_partial_follows_over_budget_and_hidden_layers_hide_highlights() {
        let link = pdf_link(2);
        let mut b = backend(&link);
        b.page = Some(0);
        let mut ink = page_ink(vec![
            mesh(0, InkClass::Capsule, Blend::Normal),
            mesh(1, InkClass::Capsule, Blend::Normal),
        ]);
        ink.over_budget = true;
        let rect = Rect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        };
        ink.highlights = vec![
            HighlightRect {
                rect,
                rgba: 0xFFFF_0080,
                layer: 0,
            },
            HighlightRect {
                rect,
                rgba: 0x00FF_0080,
                layer: 1,
            },
        ];
        assert!(!b.page_partial(0));
        assert!(b.shared.publish(frame(0, ink, vec![true, false]), 0, None));
        assert!(b.page_partial(0), "over_budget shows");
        assert!(!b.page_partial(1), "only the page whose ink was cut");
        let refs = b.take_ink();
        assert_eq!(
            refs.iter().filter(|r| r.layer != TEMPLATE_LAYER).count(),
            1,
            "the hidden layer's mesh is not handed over"
        );
        let shown = b.highlights(0);
        assert_eq!(shown.len(), 1);
        assert_eq!(
            (
                shown[0].x,
                shown[0].y,
                shown[0].w,
                shown[0].h,
                shown[0].rgba
            ),
            (1.0, 2.0, 3.0, 4.0, 0xFFFF_0080)
        );
        link.hidden.store(HIDE_HIGHLIGHTS, Ordering::Release);
        assert!(b.highlights(0).is_empty(), "HIDE_HIGHLIGHTS");
    }

    #[test]
    fn the_cpp_canvas_tests_name_the_seam_documents() {
        let ids = |seed: u64, notebooks: u32, pdfs: u32| {
            let shape = LibraryShape {
                notebooks,
                pdfs,
                epubs: 0,
                folders: 0,
            };
            let docs =
                pl_format::fixtures::library(seed, &shape, &|kind, _seed, pages| match kind {
                    PayloadKind::Pdf => {
                        crate::app_core::seams::synthetic_pdf(pages, 612.0, 792.0, true, true)
                    }
                    PayloadKind::EpubPdf => {
                        crate::app_core::seams::synthetic_pdf(pages, 445.0, 594.0, true, false)
                    }
                    PayloadKind::Epub => Vec::new(),
                });
            let has = |d: &pl_format::fixtures::FixtureDoc, ext: &str| {
                d.files.iter().any(|(n, _)| n.ends_with(ext))
            };
            let notebook = docs
                .iter()
                .find(|d| has(d, ".rm") && !has(d, ".pdf"))
                .map(|d| d.id.0.to_string());
            let pdf = docs
                .iter()
                .find(|d| has(d, ".pdf"))
                .map(|d| d.id.0.to_string());
            (notebook, pdf)
        };
        let (notebook_5, _) = ids(5, 1, 0);
        let (notebook_9, pdf_9) = ids(9, 1, 1);
        assert_eq!(
            (
                notebook_5.as_deref(),
                notebook_9.as_deref(),
                pdf_9.as_deref()
            ),
            (
                Some(SEAM_NOTEBOOK_5),
                Some(SEAM_NOTEBOOK_9),
                Some(SEAM_PDF_9)
            )
        );
    }
}
