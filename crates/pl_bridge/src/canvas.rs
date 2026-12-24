// SPDX-License-Identifier: AGPL-3.0-or-later
//! `CanvasBackend`: the C++-facing half of `PageCanvas` (contract C7 + CR-E1-7, Task E11). Called
//! from the GUI thread (viewport, hit tests) and from the render thread inside `updatePaintNode`
//! while the GUI thread is blocked (`take_*`, mesh slices); never both at once.
//!
//! Work never happens on either of those threads: tiles come from the render pool (one `memcpy`
//! per tile, CA23), ink is tessellated on the interactive pool (one job per page, cancelled by an
//! epoch), and `updatePaintNode` only takes what is ready. Typed text (Task E12): the ink job also
//! builds the page's text block (`logic::textstyle::block_of`), `text_block` hands it to the Qt
//! layout and `set_text_lines` keeps the layout's lines and anchor positions for export.
//! Performance marks (Task F2a): a `ViewportTracker` counts the visible tiles and the ink handed
//! over against each viewport epoch, and `viewport_state` reports it to `PageCanvas`.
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
    /// A typed-text find hit (E10's `TextHit`; Task E13): characters `start .. start + len` of
    /// paragraph `paragraph`, in Unicode scalar values, which PageCanvas maps to rectangles with
    /// the text layout's `rects`.
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct TextHitPod {
        paragraph: u32,
        start: u32,
        len: u32,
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
    /// An image placement: four corners (page units) and the mesh it is drawn before; `width` and
    /// `height` are the decoded asset's, whose premultiplied RGBA pixels `image_bytes(id)` returns
    /// (E11 fix round 2, sanctioned bridge addition).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct ImagePod {
        id: u64,
        quad: [f32; 8],
        layer: u8,
        before_mesh: u32,
        width: u32,
        height: u32,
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
    /// An anchor character whose layout position Rust needs: paragraph and character offset
    /// (Unicode scalar values; `paragraph` is `logic::textstyle::ANCHOR_NOT_FOUND` for a
    /// character the text does not have), and its group's stored x origin, which the layout
    /// reports back as `AnchorPos.x` (E12).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Copy, Debug, Default)]
    struct AnchorReq {
        group: u32,
        paragraph: u32,
        offset: u32,
        origin_x: f32,
    }
    /// The typed-text block of a page (E12). `present` is false while the page's ink job has not
    /// read it, and for a page with neither typed text nor anchored groups; `hidden` is the
    /// session's "hide typed text" toggle (the layout still positions the anchored groups).
    #[namespace = "paperline::bridge"]
    #[derive(Clone, Debug, Default)]
    struct TextBlockDesc {
        present: bool,
        hidden: bool,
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
        /// E13: the typed-text find hits of `page` (none while typed text is hidden).
        fn text_find_hits(self: &CanvasBackend, page: u32) -> Vec<TextHitPod>;
        fn link_at(self: &CanvasBackend, page: u32, x: f32, y: f32) -> LinkHit;
        fn text_block(self: &CanvasBackend, page: u32) -> TextBlockDesc;
        /// E12: an identity of `page`'s text block and its hidden bit, 0 without a block: while
        /// it stays the same, so does `text_block(page)` (PageCanvas skips the copy, review M1).
        fn text_stamp(self: &CanvasBackend, page: u32) -> u64;
        fn set_text_lines(
            self: &mut CanvasBackend,
            page: u32,
            lines: Vec<TextLineDesc>,
            anchors: Vec<AnchorPos>,
        );
        fn invalidate_gpu(self: &mut CanvasBackend);
        fn viewport_state(self: &CanvasBackend) -> ViewportStatePod;
        /// Export (Task E15): the next typed-text block waiting for a Qt layout; 0 when none is pending.
        fn export_layout_take(out: &mut TextBlockDesc) -> u64;
        /// Export (Task E15): the layout of a block taken with export_layout_take (truncated: it left text out);
        /// false when nobody waits any more.
        fn export_layout_submit(
            request: u64,
            lines: Vec<TextLineDesc>,
            anchors: Vec<AnchorPos>,
            truncated: bool,
        ) -> bool;
    }
}

use ffi::{
    AnchorPos, AnchorReq, HighlightPod, ImagePod, InkMeshRef, InkVertexPod, LinkHit, PageGeom,
    ParagraphDesc, QuadF, ReadyTile, RunDesc, TextBlockDesc, TextHitPod, TextLineDesc,
    ViewportStatePod,
};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};

use pl_format::ids::Hash;
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::SceneView;
use pl_format::template::TemplatePrim;
use pl_render::error::RenderError;
use pl_render::export::asset::{DecodedAsset, decode_asset};
use pl_render::export::{AnchorOffset, RgbaImage};
use pl_render::geom::{Background, DocKey, PageDescriptor, PageKind, Rect, TemplateRef};
use pl_render::ink::cache::{MESH_BUDGET, MeshCache};
use pl_render::ink::{InkVertex, PageInk, tessellate_page_cancellable};
use pl_render::pool::tiles::{
    CPU_TILE_BUDGET, TileCache, level_for, plan_adjacent, plan_tiles, tile_grid,
};
use pl_render::pool::{
    MIN_LEVEL, MemoryMode, PooledBuffer, Priority, RenderEvent, TileKey, TileRequest, level_scale,
};
use pl_render::template_draw::builtin_template;
use pl_render::text::{LinkTarget, PageLink, PageText, Quad};
use pl_render::vector::TextLine;
use pl_store::catalogue::FileRow;

use crate::app_core;
use crate::app_core::session_link::{
    CanvasSink, HIDE_HIGHLIGHTS, HIDE_TEMPLATE, HIDE_TEXT, SessionLink,
};
use crate::logic::canvas::{
    TEMPLATE_VERTEX_BUDGET, asset_file, extended_tiles, needs_per_stroke, stroke_starts,
    template_mesh, template_vertices,
};
use crate::logic::perf::{Mark, ViewportTracker};
use crate::logic::textstyle::{
    ANCHOR_NOT_FOUND, ANCHOR_UNRESOLVED, AnchorRequest, Block, DEFAULT_WIDTH, MAX_ANCHOR_REQUESTS,
    MAX_ANCHORS, block_of, face_of,
};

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
        RenderError::Output(_) => "Output",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
        RenderError::Calibration(_) => "Calibration",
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

/// The bytes of decoded image pixels held on the Rust side, waiting for C++ to take them (review
/// round 3: after the upload none stay resident).
static RESIDENT_IMAGE_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Image ids carry this bit, so `take_tile_buffer` tells an image's handle from a tile's.
const IMAGE_HANDLE: u64 = 1 << 63;

/// Decoded pixels (premultiplied RGBA), counted in [`RESIDENT_IMAGE_BYTES`] while they live.
struct ImagePixels(Vec<u8>);

impl ImagePixels {
    fn new(data: Vec<u8>) -> ImagePixels {
        RESIDENT_IMAGE_BYTES.fetch_add(data.len(), Ordering::AcqRel);
        ImagePixels(data)
    }
}

impl Drop for ImagePixels {
    fn drop(&mut self) {
        RESIDENT_IMAGE_BYTES.fetch_sub(self.0.len(), Ordering::AcqRel);
    }
}

/// An image asset of the current page, decoded by pl-render as the CPU raster decodes it. Its
/// pixels wait here until C++ takes them (`take_tile_buffer`, a move): after that only the GPU
/// texture holds the image, and a device loss decodes it again (`invalidate_gpu`).
struct FrameImage {
    id: u64,
    asset: [u8; 16],
    width: u32,
    height: u32,
    pixels: Mutex<Option<ImagePixels>>,
}

impl FrameImage {
    fn decoded(id: u64, asset: [u8; 16], image: RgbaImage) -> FrameImage {
        FrameImage {
            id,
            asset,
            width: image.width,
            height: image.height,
            pixels: Mutex::new(Some(ImagePixels::new(image.data))),
        }
    }

    fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// The current page's decoded images, published by the ink job after its ink, as each decodes.
struct PageImages {
    page: u32,
    images: Vec<Arc<FrameImage>>,
    /// An asset of a shown layer was left out: past the page's decoded-pixel budget or
    /// pl-render's per-image cap.
    over_budget: bool,
    /// An asset of a shown layer cannot be drawn (G58): the document has no file for it, its blob
    /// is not here, or it is neither PNG nor JPEG (G52) or does not decode. The page is partial,
    /// as its export says `incomplete` (CA85 rule 8), until a publish draws every image.
    undrawable: bool,
}

/// Everything the ink job prepared for one page: the ink, which of its layers show, the template
/// as meshes (template space) and the per-mesh draw facts. Its images follow in [`PageImages`].
struct InkFrame {
    page: u32,
    ink: Option<Arc<PageInk>>,
    /// By layer index; a layer not listed shows.
    layer_visible: Vec<bool>,
    /// The page's PDF/EPUB background shows (SceneInfo; true when the page says nothing).
    document_visible: bool,
    template: Vec<(Vec<InkVertex>, Vec<u16>)>,
    /// The template needed more than `TEMPLATE_VERTEX_BUDGET` vertices and is not drawn.
    template_over_budget: bool,
    /// Per mesh of `ink`: the `AnchoredGroup` it belongs to, or -1.
    anchors: Vec<i32>,
    /// Per mesh of `ink`: stroke starts when it is drawn per stroke (CA27), else `None`.
    starts: Vec<Option<Vec<u32>>>,
    /// The page's typed text and its anchored groups' requests, for the Qt layout (E12): `None`
    /// for a page with neither.
    text: Option<Arc<Block>>,
    /// `text`'s identity for `text_stamp`: from [`TEXT_STAMP`], kept while a later job of the page
    /// builds an equal block (0 without one).
    text_stamp: u64,
    /// The ink job generation that published it (`Shared::publish` sets it; F2a's viewport
    /// tracker settles the ink only on the latest job's frame).
    job: u64,
    /// The page's strokes are not here yet: it has an `.rm` blob that is not downloaded (or no
    /// blob cache is open), or it is not described. The frame draws without them, and F2a's
    /// viewport tracker does not count the ink as handed over (review I1).
    content_pending: bool,
}

impl InkFrame {
    fn empty(page: u32) -> InkFrame {
        InkFrame {
            page,
            ink: None,
            layer_visible: Vec::new(),
            document_visible: true,
            template: Vec::new(),
            template_over_budget: false,
            anchors: Vec::new(),
            starts: Vec::new(),
            text: None,
            text_stamp: 0,
            job: 0,
            content_pending: false,
        }
    }

    fn layer_shown(&self, layer: u8) -> bool {
        self.layer_visible
            .get(usize::from(layer))
            .copied()
            .unwrap_or(true)
    }

    /// The image assets of its shown layers in z-order, each once: what its job decodes.
    fn wanted_images(&self) -> Vec<[u8; 16]> {
        let mut wanted = Vec::new();
        for p in self.ink.iter().flat_map(|ink| &ink.images) {
            if self.layer_shown(p.layer) && !wanted.contains(&p.asset) {
                wanted.push(p.asset);
            }
        }
        wanted
    }
}

/// Page epochs of every canvas, from one rising counter (E10 review). The render pool keeps one
/// view epoch per document, never lowers it (`RenderPool::set_epoch`) and drops a request made
/// under an older one. A canvas made again for a document an earlier canvas paged through (a
/// window closed and opened on the same session, a recreated item) therefore takes its epochs from
/// here, above any epoch a canvas set before, instead of starting at 1 again.
static PAGE_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Viewport-tracker epochs of every canvas (Task F2a), from one rising counter, never 0:
/// `PageCanvas` counts completion afresh whenever the epoch it reads changes, also across a
/// backend made again.
static VIEW_EPOCH: AtomicU64 = AtomicU64::new(0);

/// A tile no delivery matches, its level being below the render pool's `MIN_LEVEL`. A viewport
/// epoch whose tiles are not known yet holds it as outstanding, so the epoch is never drawn; the
/// epoch with the real plan replaces it (F2a review I1).
const UNKNOWN_TILES: (i8, u16, u16) = (i8::MIN, u16::MAX, u16::MAX);
const _: () = assert!(UNKNOWN_TILES.0 < MIN_LEVEL);

/// Identities of text blocks (E12 `text_stamp`), from one rising counter, never 0.
static TEXT_STAMP: AtomicU64 = AtomicU64::new(0);

/// The part of a canvas the render router, the ink job and the session reach (`CanvasSink`).
struct Shared {
    link: Weak<SessionLink>,
    key: DocKey,
    cpu: &'static TileCache,
    meshes: &'static MeshCache,
    /// The page epoch: a new one from [`PAGE_EPOCH`] on every page change; tiles of another epoch
    /// are dropped.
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
    /// Image ids, never reused within the canvas (with [`IMAGE_HANDLE`] set).
    next_image: AtomicU64,
    /// The current page's decoded images.
    images: Mutex<Option<PageImages>>,
    /// The GPU lost every texture (`invalidate_gpu`): the next ink job decodes its images again
    /// instead of reusing ones whose pixels C++ already took.
    images_lost: AtomicBool,
    /// The page and text hash whose anchors not found were last logged (once per page, ids only).
    text_logged: Mutex<Option<(u32, u64)>>,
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
            next_image: AtomicU64::new(IMAGE_HANDLE | 1),
            images: Mutex::new(None),
            images_lost: AtomicBool::new(false),
            text_logged: Mutex::new(None),
        })
    }

    /// Stores the page's images if job `epoch` is still current, and wakes the GUI.
    fn publish_images(&self, images: PageImages, epoch: u64) -> bool {
        {
            let mut slot = lock(&self.images);
            if self.ink_epoch.load(Ordering::Acquire) != epoch {
                return false;
            }
            *slot = Some(images);
        }
        self.wake();
        true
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
    fn publish(&self, mut frame: InkFrame, epoch: u64, error: Option<&'static str>) -> bool {
        let page = frame.page;
        frame.job = epoch;
        {
            let mut slot = lock(&self.frame);
            if self.ink_epoch.load(Ordering::Acquire) != epoch {
                return false;
            }
            if frame.text.is_none()
                && let Some(link) = self.link.upgrade()
            {
                // The page has no typed text (any more): export and thumbnails must not keep
                // drawing an older layout of it (E12 review M2).
                lock(&link.text_lines).remove(&page);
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
/// and the hidden bits. The descriptions and templates are compared by identity (`Arc::ptr_eq`),
/// so a `pages_changed` that only moved find highlights starts no job; the `Arc`s are held, so an
/// address cannot be freed and reused by a later store between two calls (review I3).
#[derive(Clone, Debug, Default)]
struct Inputs {
    pages: Option<Arc<Vec<PageDescriptor>>>,
    methods: Option<Arc<HashMap<u32, Arc<Vec<TemplatePrim>>>>>,
    hidden: u8,
}

impl Inputs {
    fn same(&self, other: &Inputs) -> bool {
        fn same_arc<T>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        same_arc(self.pages.as_ref(), other.pages.as_ref())
            && same_arc(self.methods.as_ref(), other.methods.as_ref())
            && self.hidden == other.hidden
    }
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
    /// How much of the visible viewport is handed over (Task F2a, `viewport_state`). It runs
    /// only while the marks are on (review m4).
    tracker: ViewportTracker,
    /// `track_viewport`'s tile list, kept so a pan frame allocates nothing.
    track_tiles: Vec<(u32, i8, u16, u16)>,
    /// The generation of the latest ink job started (`start_ink`), and that of the frame
    /// `take_ink` last handed over: the visible ink is outstanding while the second is behind.
    ink_wanted: u64,
    ink_taken: u64,
}

fn canvas_backend_for(session_id: u64) -> Box<CanvasBackend> {
    let link = app_core::current().and_then(|core| core.sessions.get(session_id));
    Box::new(CanvasBackend::new(link, cpu_tiles(), meshes()))
}

fn tile_buf_pixels(buf: &TileBuf) -> &[u8] {
    match &buf.0 {
        Some(Pixels::Tile(b)) => b.as_slice(),
        Some(Pixels::Image(p)) => &p.0,
        None => &[],
    }
}

/// What a `TileBuf` holds.
enum Pixels {
    /// A tile: the pool's buffer itself (zero copies after the pool's single `memcpy`, CA23).
    Tile(Arc<PooledBuffer>),
    /// A decoded image's premultiplied RGBA, moved out of its frame.
    Image(ImagePixels),
}

/// The pixels of one tile or image, handed to C++ for upload and dropped by the `QImage` cleanup
/// function once Qt uploaded them.
struct TileBuf(Option<Pixels>);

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
            tracker: ViewportTracker::new(),
            track_tiles: Vec::new(),
            ink_wanted: 0,
            ink_taken: 0,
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
            pages: Some(link.pages.load_full()),
            methods: Some(link.methods.load_full()),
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
        let inputs_changed = !inputs.same(&self.inputs);
        self.inputs = inputs;
        let zoom_moved = settled
            && (zoom_dpr > self.built_zoom * RETESSELLATE_FACTOR
                || zoom_dpr * RETESSELLATE_FACTOR < self.built_zoom);
        // New descriptions, Methods templates or hidden bits (pages_changed) change the ink job's
        // result; moved find highlights alone do not.
        let ink_started = page_changed || inputs_changed || zoom_moved;
        if ink_started {
            self.start_ink(&link, page, zoom_dpr);
        }
        let level = match (settled, self.level) {
            (false, Some(kept)) => kept,
            _ => level_for(zoom_dpr),
        };
        let view_moved = self.view != Some(view);
        let view_changed = pdf_changed || view_moved || self.level != Some(level) || stale;
        self.view = Some(view);
        self.level = Some(level);
        if view_moved {
            // F2a: one relaxed load when the marks are off.
            app_core::perf::mark(Mark::Viewport, (zoom * 1000.0).round() as i64);
        }
        // F2a: a new plan or a new ink job is a new viewport epoch (tracked while marks are on).
        let track = (view_changed || ink_started) && app_core::perf::enabled();
        let (Some(desc), Some(pdf_page)) = (desc, pdf_page) else {
            if track {
                // No PDF page: a notebook page has no tiles, only ink. A page not described yet
                // (the document is loading) or an EPUB page waiting for its PDF has content that
                // is not known yet (review I1).
                let known = desc.is_some_and(|d| matches!(d.geometry.kind, PageKind::Note));
                self.track_viewport(page, 0, &[], known);
            }
            return;
        };
        if !self.document_visible() {
            if track {
                // The document layer is hidden: no tiles.
                self.track_viewport(page, 0, &[], true);
            }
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
        // The prefetch ring within the extended view PageCanvas keeps on the GPU, shrunk to the ring
        // budget (review M6; PageCanvas pins the same span).
        let span = extended_tiles(
            Rect { x, y, w, h },
            desc.geometry.width,
            desc.geometry.height,
            plan.level,
        );
        let prefetch_ring: Vec<(u16, u16)> = plan
            .prefetch
            .iter()
            .copied()
            .filter(|&(tx, ty)| span.contains(tx, ty))
            .collect();
        if view_changed {
            // PageCanvas keeps the tiles of the extended view of the current level; past it, a
            // tile may be evicted, so it is no longer counted as handed over.
            let keep: HashSet<(u16, u16)> =
                plan.visible.iter().chain(&prefetch_ring).copied().collect();
            let level = plan.level;
            self.delivered
                .retain(|t| t.0 == level && keep.contains(&(t.1, t.2)));
            self.requested
                .retain(|t, _| t.0 == level && keep.contains(&(t.1, t.2)));
        }
        if track {
            // A PDF page not described from its Info (no Info yet, or the provisional description
            // made before it) has no plan: its tiles are not known yet rather than none (review
            // I1). An empty plan of a described page (a view off the page) is none.
            let known = tile_grid(&desc.geometry, info.as_deref(), plan.level).is_some();
            self.track_viewport(page, plan.level, &plan.visible, known);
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
            let prefetch = self.missing(pdf_page, plan.level, &prefetch_ring);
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
        let epoch = PAGE_EPOCH.fetch_add(1, Ordering::AcqRel) + 1;
        self.shared.epoch.store(epoch, Ordering::Release);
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

    /// Starts a viewport epoch (Task F2a; only while marks are on): `visible` are the visible
    /// tiles of `page` at `level` the plan wants (none without a document layer). Those
    /// PageCanvas already holds count as handed over; the ink is outstanding until the latest ink
    /// job's frame with the page's strokes is handed over. Without `tiles_known` (the page's tiles
    /// or content cannot be planned yet) the epoch also holds [`UNKNOWN_TILES`], so it is never
    /// drawn (review I1). O(visible tiles), no allocation once the list has grown.
    fn track_viewport(&mut self, page: u32, level: i8, visible: &[(u16, u16)], tiles_known: bool) {
        let mut tiles = std::mem::take(&mut self.track_tiles);
        tiles.clear();
        tiles.extend(visible.iter().map(|&(tx, ty)| (page, level, tx, ty)));
        if !tiles_known {
            let (unknown_level, tx, ty) = UNKNOWN_TILES;
            tiles.push((page, unknown_level, tx, ty));
        }
        let epoch = VIEW_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
        self.tracker
            .begin(epoch, page, &tiles, self.ink_taken < self.ink_wanted);
        self.track_tiles = tiles;
        for &(tx, ty) in visible {
            if self.delivered.contains(&(level, tx, ty)) {
                self.tracker.tile_delivered(page, level, tx, ty);
            }
        }
    }

    /// Starts the ink job of `page` on the interactive pool; an older job stops at its next check.
    fn start_ink(&mut self, link: &Arc<SessionLink>, page: u32, zoom_dpr: f32) {
        let epoch = self.shared.ink_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.built_zoom = zoom_dpr;
        self.ink_wanted = epoch;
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
        let track = app_core::perf::enabled();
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
            if track {
                self.tracker.tile_delivered(page, key.level, key.tx, key.ty);
            }
        }
        out
    }

    /// A tile's buffer by its `ReadyTile` handle, or an image's pixels by its `ImagePod.id`
    /// ([`IMAGE_HANDLE`] set): moved out, so after the upload nothing stays on the Rust side.
    fn take_tile_buffer(&mut self, handle: u64) -> Box<TileBuf> {
        if handle & IMAGE_HANDLE == 0 {
            return Box::new(TileBuf(self.uploading.remove(&handle).map(Pixels::Tile)));
        }
        let pixels = lock(&self.shared.images).as_ref().and_then(|slot| {
            let image = slot.images.iter().find(|i| i.id == handle)?;
            lock(&image.pixels).take()
        });
        Box::new(TileBuf(pixels.map(Pixels::Image)))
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
        // F2a: the meshes are the current page's (`current_frame`); the latest job's frame
        // settles the visible ink, an older one handed over again (device loss) does not, nor
        // does a frame drawn without the page's strokes (review I1).
        let track = app_core::perf::enabled();
        if track && out.iter().any(|r| !r.removed) {
            self.tracker.ink_delivered(frame.page);
        }
        if frame.job >= self.ink_wanted && !frame.content_pending {
            self.ink_taken = frame.job;
            if track {
                self.tracker.ink_settled();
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
        let slot = lock(&self.shared.images);
        let Some(decoded) = slot.as_ref().filter(|i| i.page == page) else {
            return Vec::new();
        };
        ink.images
            .iter()
            .filter(|p| frame.layer_shown(p.layer))
            .filter_map(|p| {
                let image = decoded.images.iter().find(|i| i.asset == p.asset)?;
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
                    width: image.width,
                    height: image.height,
                })
            })
            .collect()
    }

    /// Superseded (review round 3): an image's pixels are moved to C++ by
    /// `take_tile_buffer(ImagePod.id)` and dropped once uploaded, so none stay here to borrow.
    fn image_bytes(&self, _id: u64) -> &[u8] {
        &[]
    }

    fn page_geometry(&self, page: u32) -> PageGeom {
        let Some(link) = &self.link else {
            return PageGeom::default();
        };
        // Test seam (E13 fix round 1, item 12): `Seams.canvas({"pageGeometryHidden": n})` keeps
        // page n undescribed, so a test can make its geometry arrive after the page is shown.
        #[cfg(feature = "test-seams")]
        if app_core::seams::canvas_override().and_then(|v| {
            v.get("pageGeometryHidden")
                .and_then(serde_json::Value::as_u64)
        }) == Some(u64::from(page))
        {
            return PageGeom::default();
        }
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
            .is_some_and(|f| {
                f.template_over_budget
                    || f.ink.as_ref().is_some_and(|i| i.over_budget)
                    || f.text.as_ref().is_some_and(|t| t.truncated)
            })
            || lock(&self.shared.images)
                .as_ref()
                .is_some_and(|i| i.page == page && (i.over_budget || i.undrawable));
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

    /// The typed-text find hits of `page` (document page, as E10 keys `SessionLink::text_hits`),
    /// none while typed text is hidden (a highlight would mark text that is not drawn). E10 keeps
    /// at most 512 hits per typed page, so the copy is bounded.
    fn text_find_hits(&self, page: u32) -> Vec<TextHitPod> {
        let Some(link) = &self.link else {
            return Vec::new();
        };
        if self.hidden() & HIDE_TEXT != 0 {
            return Vec::new();
        }
        link.text_hits
            .load()
            .get(&page)
            .map_or_else(Vec::new, |hits| {
                hits.iter()
                    .map(|h| TextHitPod {
                        paragraph: h.paragraph,
                        start: h.start,
                        len: h.len,
                    })
                    .collect()
            })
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

    /// The typed-text block of `page` as its ink job read it (the job's own parse; nothing is
    /// parsed here, on the GUI thread): not `present` until that job published, or for a page with
    /// neither typed text nor anchored groups.
    fn text_block(&self, page: u32) -> TextBlockDesc {
        let Some(block) = self.text_of_page(page) else {
            return TextBlockDesc::default();
        };
        let mut desc = block_desc(&block);
        desc.hidden = self.hidden() & HIDE_TEXT != 0;
        desc
    }

    /// Stores the Qt layout of `page` (lines and anchor positions) in the session link, where
    /// export, thumbnails of open documents and find read it, for the current page and
    /// [`TEXT_WINDOW`] pages either side. Anchor x is the group's stored origin, never C++'s value;
    /// a group whose character the text does not have stores nothing (C10a's fallback). The
    /// anchored meshes are moved by PageCanvas itself (`setAnchorOffset`, E11): nothing is
    /// tessellated again.
    fn set_text_lines(&mut self, page: u32, lines: Vec<TextLineDesc>, anchors: Vec<AnchorPos>) {
        let (Some(link), Some(block)) = (self.link.as_ref(), self.text_of_page(page)) else {
            return;
        };
        let laid_out = lines_from_desc(lines, anchors, &block.anchors);
        let mut stored = lock(&link.text_lines);
        stored.insert(page, (Arc::new(laid_out.0), Arc::new(laid_out.1)));
        stored.retain(|p, _| p.abs_diff(page) <= TEXT_WINDOW);
    }

    fn text_stamp(&self, page: u32) -> u64 {
        let stamp = lock(&self.shared.frame)
            .as_ref()
            .filter(|f| f.page == page && f.text.is_some())
            .map_or(0, |f| f.text_stamp);
        if stamp == 0 {
            return 0;
        }
        (stamp << 1) | u64::from(self.hidden() & HIDE_TEXT != 0)
    }

    /// The text block of `page`'s published frame, if that frame has one.
    fn text_of_page(&self, page: u32) -> Option<Arc<Block>> {
        lock(&self.shared.frame)
            .as_ref()
            .filter(|f| f.page == page)
            .and_then(|f| f.text.clone())
    }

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
        // The images' pixels went to textures that are gone: decode them again (a new job, whose
        // ink comes from the mesh cache). Started before the viewport is applied again, so the
        // new viewport epoch waits for that job's frame (F2a); the job does not depend on it.
        self.shared.images_lost.store(true, Ordering::Release);
        if let (Some(link), Some(page)) = (self.link.clone(), self.page) {
            self.start_ink(&link, page, self.built_zoom);
        }
        if let Some(v) = self.view.take() {
            self.set_viewport(v.page, v.x, v.y, v.w, v.h, v.zoom, v.dpr, true);
        }
    }

    fn viewport_state(&self) -> ViewportStatePod {
        let s = self.tracker.state();
        ViewportStatePod {
            epoch: s.epoch,
            page: s.page,
            level: s.level,
        }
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
/// tessellated and cached), the template meshes and the per-mesh draw facts, published first; then
/// the image assets, published as each decodes (review round 3). Gives up as soon as a newer job
/// starts, between images too.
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
        // Not described (yet): nothing to draw, and nothing known about its strokes.
        let mut frame = InkFrame::empty(page);
        frame.content_pending = true;
        shared.publish(frame, epoch, None);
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
                    (frame.text, frame.text_stamp) =
                        stamped(&shared, page, text_frame(&scene, &ink));
                    if let Some(block) = &frame.text {
                        log_text_limits(&shared, page, block, ink.anchored.len());
                    }
                    frame.ink = Some(ink);
                }
                Err(_) => error = Some("Format"),
            },
            // Not downloaded (or no blob cache open): drawn without its strokes for now.
            Ok(None) => frame.content_pending = true,
            Err(kind) => error = Some(kind),
        }
    }
    if stale() {
        return;
    }
    let hidden = link.hidden.load(Ordering::Acquire);
    if hidden & HIDE_TEMPLATE == 0 && background_visible {
        let mut build = |prims: &[TemplatePrim]| {
            // Whole or nothing (review I4): over the budget the page is partial.
            frame.template_over_budget = template_vertices(prims) > TEMPLATE_VERTEX_BUDGET;
            template_mesh(prims)
        };
        frame.template = match &desc.background {
            Background::Template(TemplateRef::Builtin(name)) => build(&builtin_template(
                name,
                desc.geometry.width,
                desc.geometry.height,
            )),
            Background::Template(TemplateRef::Methods(_)) => {
                let methods = link.methods.load();
                methods
                    .get(&page)
                    .map_or_else(Vec::new, |prims| build(prims))
            }
            Background::None | Background::Pdf { .. } => Vec::new(),
        };
    }
    if let Some(kind) = error {
        tracing::warn!(page, kind = %kind, "a page's ink could not be read");
    }
    // The ink first (review round 3): strokes, template and highlights show while images decode.
    let wanted = frame.wanted_images();
    if !shared.publish(frame, epoch, error) {
        return;
    }
    resolve_images(&shared, &core, &link, page, epoch, &wanted);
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

/// Most lines `set_text_lines` keeps: a run segment holds at least one character and each
/// paragraph adds at most one marker, so a block of `MAX_TEXT_CHARS` characters never needs more.
const MAX_TEXT_LINES: usize = 2 * crate::logic::textstyle::MAX_TEXT_CHARS + 1;

/// The ink job's text block of a page (E12): its typed text with one anchor request per anchored
/// group, or, for a page whose groups hang off text it does not have, those requests alone (each
/// not found: the layout places them at `(origin_x, 0)`, as export does). `None` for a page with
/// neither.
fn text_frame(scene: &SceneView<'_>, ink: &PageInk) -> Option<Arc<Block>> {
    if let Some(text) = scene.text() {
        return Some(Arc::new(block_of(text, &ink.anchored)));
    }
    if ink.anchored.is_empty() {
        return None;
    }
    let anchors = ink
        .anchored
        .iter()
        .take(MAX_ANCHOR_REQUESTS)
        .enumerate()
        .map(|(group, g)| AnchorRequest {
            group: u32::try_from(group).unwrap_or(u32::MAX),
            paragraph: ANCHOR_NOT_FOUND,
            offset: 0,
            char_id: g.anchor_char,
            origin_x: g.origin_x,
        })
        .collect();
    Some(Arc::new(Block {
        x: 0.0,
        y: 0.0,
        width: DEFAULT_WIDTH,
        content_hash: 0,
        paragraphs: Vec::new(),
        anchors,
        truncated: false,
    }))
}

/// `block` with its `text_stamp`: the previous frame's block and stamp when that frame is of the
/// same page and its block is equal (so an ink job that changed no text, a re-tessellation for
/// zoom, a hidden layer, keeps the stamp and PageCanvas copies nothing), else a new stamp.
fn stamped(shared: &Shared, page: u32, block: Option<Arc<Block>>) -> (Option<Arc<Block>>, u64) {
    let Some(block) = block else {
        return (None, 0);
    };
    if let Some(previous) = lock(&shared.frame).as_ref().filter(|f| f.page == page)
        && let Some(text) = previous.text.as_ref().filter(|t| ***t == *block)
    {
        return (Some(Arc::clone(text)), previous.text_stamp);
    }
    (Some(block), TEXT_STAMP.fetch_add(1, Ordering::AcqRel) + 1)
}

/// Logs, once per page and text (E12 review M4; ids and counts only, never the text): the
/// anchored groups whose character the text does not have (debug), text past the per-page limits
/// (warning) and groups past [`MAX_ANCHORS`] (warning).
fn log_text_limits(shared: &Shared, page: u32, block: &Block, groups: usize) {
    let mut missing = block
        .anchors
        .iter()
        .filter(|a| a.paragraph == ANCHOR_NOT_FOUND);
    let first = missing.next();
    let unresolved = groups > MAX_ANCHORS;
    if first.is_none() && !block.truncated && !unresolved {
        return;
    }
    let mut logged = lock(&shared.text_logged);
    if *logged == Some((page, block.content_hash)) {
        return;
    }
    *logged = Some((page, block.content_hash));
    drop(logged);
    if let Some(first) = first {
        tracing::debug!(
            page,
            missing = missing.count() + 1,
            first_author = first.char_id.author,
            first_counter = first.char_id.counter,
            "typed-text anchor characters not found; their groups sit at their x origin, y 0"
        );
    }
    if block.truncated {
        tracing::warn!(
            page,
            paragraphs = block.paragraphs.len(),
            "typed text past the per-page limits is not laid out; the page is shown in part"
        );
    }
    if unresolved {
        tracing::warn!(
            page,
            groups,
            limit = MAX_ANCHORS,
            requests = MAX_ANCHOR_REQUESTS,
            "anchored groups past the per-page limit sit at their x origin, y 0 (past the request \
             limit: without an offset)"
        );
    }
}

/// `block` as the C++ layout takes it (E15's export queue converts with it too).
pub(crate) fn block_desc(block: &Block) -> TextBlockDesc {
    TextBlockDesc {
        present: true,
        hidden: false,
        x: block.x,
        y: block.y,
        width: block.width,
        content_hash: block.content_hash,
        paragraphs: block
            .paragraphs
            .iter()
            .map(|p| ParagraphDesc {
                style: p.code as u8,
                level: p.level,
                checked: p.checked,
                runs: p
                    .runs
                    .iter()
                    .map(|(text, bold, italic)| RunDesc {
                        text: text.clone(),
                        bold: *bold,
                        italic: *italic,
                    })
                    .collect(),
            })
            .collect(),
        anchors: block
            .anchors
            .iter()
            .map(|a| AnchorReq {
                group: a.group,
                paragraph: a.paragraph,
                offset: a.offset,
                origin_x: a.origin_x,
            })
            .collect(),
    }
}

/// The C++ layout's lines and anchor positions as export draws them: each line a `TextLine` (its
/// face code through `face_of`), each anchor of a found character an `AnchorOffset` with the
/// request's character and stored x origin (C++'s x is not trusted) and the layout's line top; a
/// group past the lookup limit (`ANCHOR_UNRESOLVED`) at `(origin_x, 0)`, where the screen puts it.
/// A position for a group with no request, a second one for a group, a not-found request or a
/// non-finite top stores nothing; at most [`MAX_TEXT_LINES`] lines are kept (E15's export queue
/// converts with it too).
pub(crate) fn lines_from_desc(
    lines: Vec<TextLineDesc>,
    anchors: Vec<AnchorPos>,
    requests: &[AnchorRequest],
) -> (Vec<TextLine>, Vec<AnchorOffset>) {
    let lines = lines
        .into_iter()
        .take(MAX_TEXT_LINES)
        .map(|l| TextLine {
            x: l.x,
            baseline_y: l.baseline_y,
            size_px: l.size_px,
            font: face_of(l.face),
            text: l.text,
            strike: l.strike,
        })
        .collect();
    let mut placed = vec![false; requests.len()];
    let mut offsets = Vec::new();
    for pos in anchors.into_iter().take(requests.len()) {
        let Ok(i) = usize::try_from(pos.group) else {
            continue;
        };
        let (Some(req), Some(done)) = (requests.get(i), placed.get_mut(i)) else {
            continue;
        };
        if *done || req.group != pos.group || req.paragraph == ANCHOR_NOT_FOUND {
            continue;
        }
        // A group past the lookup limit is stored where the screen puts it, (origin_x, 0).
        let y = if req.paragraph == ANCHOR_UNRESOLVED {
            0.0
        } else {
            pos.y
        };
        if !y.is_finite() {
            continue;
        }
        *done = true;
        offsets.push(AnchorOffset {
            char_id: req.char_id,
            x: req.origin_x,
            y,
        });
    }
    (lines, offsets)
}

/// The anchor requests of the export blocks `export_layout_take` handed to the layout and whose
/// lines have not come back yet, by request id (Task E15): `lines_from_desc` needs them to convert
/// the answer. The pump takes and submits a block in one call, so this holds one entry; it keeps
/// at most [`MAX_EXPORT_TAKEN`], the oldest dropped first.
static EXPORT_TAKEN: Mutex<VecDeque<(u64, Vec<AnchorRequest>)>> = Mutex::new(VecDeque::new());
/// Most blocks taken and not yet answered that [`EXPORT_TAKEN`] remembers.
const MAX_EXPORT_TAKEN: usize = 16;

/// Export (Task E15, CR-E15-3): the oldest typed-text block an export waits on, as the C++ layout
/// takes it (`block_desc`); its request id, or 0 when no block waits (`out` is left as it is).
fn export_layout_take(out: &mut TextBlockDesc) -> u64 {
    let Some((request, block)) = crate::logic::export::layout_queue().take() else {
        return 0;
    };
    *out = block_desc(&block);
    let mut taken = lock(&EXPORT_TAKEN);
    while taken.len() >= MAX_EXPORT_TAKEN {
        taken.pop_front();
    }
    taken.push_back((request, block.anchors));
    request
}

/// Export (Task E15, CR-E15-3): the C++ layout of block `request` handed to the export waiting on
/// it, converted as the screen's lines are (`lines_from_desc`: C++'s anchor x is not trusted, at
/// most `MAX_TEXT_LINES` lines); `truncated` when the layout left text out, which the export then
/// says (as it does for lines cut here). False for a request that was not taken here or whose
/// export stopped waiting.
fn export_layout_submit(
    request: u64,
    lines: Vec<TextLineDesc>,
    anchors: Vec<AnchorPos>,
    truncated: bool,
) -> bool {
    let requests = {
        let mut taken = lock(&EXPORT_TAKEN);
        let Some(at) = taken.iter().position(|(id, _)| *id == request) else {
            return false;
        };
        taken
            .remove(at)
            .map(|(_, requests)| requests)
            .unwrap_or_default()
    };
    let truncated = truncated || lines.len() > MAX_TEXT_LINES;
    let (lines, anchors) = lines_from_desc(lines, anchors, &requests);
    crate::logic::export::layout_queue().submit(request, lines, anchors, truncated)
}

/// The image assets of `wanted` (z-order, shown layers), decoded by pl-render on this job's thread
/// (an app_core pool: controller ruling 2026-12-08) and published as each decodes (review round
/// 3). An asset's bytes are [`asset_bytes`] (the blob mapped, not copied); one the document has no
/// file for, or whose blob is not here, is left out and the page is partial until a job finds it
/// (G58). Images of the same page's previous publish keep their id (C++ keeps their texture),
/// unless the GPU lost them since.
fn resolve_images(
    shared: &Shared,
    core: &app_core::Core,
    link: &SessionLink,
    page: u32,
    epoch: u64,
    wanted: &[[u8; 16]],
) {
    let previous = reusable_images(shared, page);
    let mut files = None;
    publish_images(
        shared,
        epoch,
        page,
        wanted,
        &previous,
        |asset| {
            let files = files.get_or_insert_with(|| {
                core.sync
                    .store()
                    .and_then(|store| store.files_of(link.doc).ok())
                    .unwrap_or_default()
            });
            asset_bytes(files, asset, |hash| {
                core.sync.blobs()?.get(hash).ok().flatten()
            })
        },
        decode_asset,
    );
}

/// The bytes of image asset `asset`: its file among the document's `files` (pl-logic's
/// `asset_file`, the lookup the export makes too), read by `blob` from its hash. `None` when the
/// document has no file for it or `blob` has nothing for that hash (not downloaded, no blob cache
/// open, or unreadable).
fn asset_bytes<B>(
    files: &[FileRow],
    asset: &[u8; 16],
    blob: impl FnOnce(&Hash) -> Option<B>,
) -> Option<B> {
    blob(&asset_file(files, asset)?.hash)
}

/// The images of `page`'s last publish a new job keeps (C++ holds their textures, or will take
/// their pixels): none after the GPU lost its textures, so they are decoded again.
fn reusable_images(shared: &Shared, page: u32) -> Vec<Arc<FrameImage>> {
    if shared.images_lost.swap(false, Ordering::AcqRel) {
        return Vec::new();
    }
    lock(&shared.images)
        .as_ref()
        .filter(|i| i.page == page)
        .map(|i| i.images.clone())
        .unwrap_or_default()
}

/// The decoded pixels one page's image assets may hold (review I5): one asset of pl-render's
/// largest size, or several photos. Past it, an asset is left out and the page is partial.
const PAGE_IMAGE_PIXELS: u64 = 1 << 26;

/// Publishes `wanted` (z-order) as the page's images within [`PAGE_IMAGE_PIXELS`]: an asset of
/// `previous` is kept (its pixels, or C++'s texture of them, still charged); another is read
/// (`bytes_of`, `None` when it has no file or blob here) and decoded with the budget left as its
/// bound, so an asset past it is refused from its header. What is ready is published before each
/// decode, and everything at the end; before each decode the job checks it is still current and
/// stops when it is not (a page flipped past). Until that final publish every publish also lists
/// the images of `previous` the walk has not kept (review round 4, I1): C++ deletes the texture of
/// an image no longer listed, and a kept image's pixels are gone once uploaded, so leaving one out
/// of even one publish (while an earlier asset decodes) would blank it until the page changes. An
/// asset without bytes, or that is neither PNG nor JPEG or does not decode, is left out as the CPU
/// raster leaves it out and marks the page partial (`undrawable`, G58), as its export says
/// `incomplete` (CA85 rule 8); one past the budget or the per-image cap marks the page partial too
/// (`over_budget`). Both are found anew by every job and the final publish replaces the page's
/// last, so a page published again with every image drawn is whole again; the publishes before it
/// keep the flags of the page's last publish too, so the page does not show whole while the job
/// reaches an asset left out again (a zoom or a layer shown runs the page's job again). The budget
/// is spent anew by every job, so an asset left out is tried again as soon as a job runs without
/// what crowded it out (a layer hidden, an earlier asset gone or undecodable). Returns the decodes
/// run.
fn publish_images<B: AsRef<[u8]>>(
    shared: &Shared,
    epoch: u64,
    page: u32,
    wanted: &[[u8; 16]],
    previous: &[Arc<FrameImage>],
    mut bytes_of: impl FnMut(&[u8; 16]) -> Option<B>,
    mut decode: impl FnMut(&[u8], u64) -> DecodedAsset,
) -> usize {
    let mut out: Vec<Arc<FrameImage>> = Vec::with_capacity(wanted.len());
    let mut used = 0_u64;
    let mut over = false;
    let mut undrawable = false;
    // The page's flags as last published, which the publishes before the final one keep (G58):
    // the "incomplete" chip does not blink off while an asset left out decodes again.
    let (was_over, was_undrawable) = lock(&shared.images)
        .as_ref()
        .filter(|i| i.page == page)
        .map_or((false, false), |i| (i.over_budget, i.undrawable));
    let mut decodes = 0;
    // The ids of the last publish: one that would list the same images again is skipped.
    let mut last: Option<Vec<u64>> = None;
    let publish = |images: Vec<Arc<FrameImage>>,
                   over: bool,
                   undrawable: bool,
                   last: &mut Option<Vec<u64>>| {
        let ids: Vec<u64> = images.iter().map(|i| i.id).collect();
        if last.as_ref() == Some(&ids) {
            return true;
        }
        *last = Some(ids);
        shared.publish_images(
            PageImages {
                page,
                images,
                over_budget: over,
                undrawable,
            },
            epoch,
        )
    };
    for asset in wanted {
        if let Some(image) = previous.iter().find(|i| i.asset == *asset) {
            if used + image.pixel_count() > PAGE_IMAGE_PIXELS {
                over = true;
                continue;
            }
            used += image.pixel_count();
            out.push(Arc::clone(image));
            continue;
        }
        let Some(bytes) = bytes_of(asset) else {
            tracing::debug!("image asset has no file or blob here; not drawn");
            undrawable = true;
            continue;
        };
        // What is ready shows now, beside the previous images not kept yet; a job that is no
        // longer current (a page flipped past) stops here, before its next decode.
        let ready: Vec<Arc<FrameImage>> = out
            .iter()
            .chain(
                previous
                    .iter()
                    .filter(|p| !out.iter().any(|o| o.id == p.id)),
            )
            .cloned()
            .collect();
        if shared.ink_epoch.load(Ordering::Acquire) != epoch
            || !publish(
                ready,
                over || was_over,
                undrawable || was_undrawable,
                &mut last,
            )
        {
            return decodes;
        }
        decodes += 1;
        match decode(bytes.as_ref(), PAGE_IMAGE_PIXELS - used) {
            DecodedAsset::Image(image) => {
                let id = shared.next_image.fetch_add(1, Ordering::Relaxed) | IMAGE_HANDLE;
                let image = FrameImage::decoded(id, *asset, image);
                used += image.pixel_count();
                out.push(Arc::new(image));
            }
            DecodedAsset::TooLarge { width, height } => {
                tracing::warn!(
                    width,
                    height,
                    budget = PAGE_IMAGE_PIXELS,
                    "image asset past the page's decoded-pixel budget; not drawn"
                );
                over = true;
            }
            DecodedAsset::NotAnImage => undrawable = true,
        }
    }
    // The final publish says which images the page keeps, and carries this job's `over` and
    // `undrawable` whatever was published before.
    last = None;
    publish(out, over, undrawable, &mut last);
    decodes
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
    /// `seam_session`: the first notebook of `seam_library(5, 1, 0, 0, 0)`; the notebook, the
    /// PDF and the EPUB of `seam_library(9, 1, 1, 1, 0)`; and the image document that
    /// `seam_library(9 | WITH_IMAGES, 1, 1, 1, 0)` adds (review round 4). C++ cannot list the
    /// seam library, so the tests name them; this test fails when the fixture generator changes
    /// them.
    const SEAM_NOTEBOOK_5: &str = "fad6e246-7125-4235-9b1a-399b7fc87089";
    const SEAM_NOTEBOOK_9: &str = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
    const SEAM_PDF_9: &str = "88b38eb0-12ab-4c26-9e36-a68577a50ede";
    const SEAM_EPUB_9: &str = "beacdb1e-6f14-46d9-8908-2bca4ac9c3df";
    const SEAM_IMAGES: &str = "1ba70726-7053-405c-bb1d-35c0ced29b0e";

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
            template_over_budget: false,
            anchors: vec![-1; n],
            text: None,
            text_stamp: 0,
            job: 0,
            content_pending: false,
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

    /// Hands the test the document's Info and each tile the pool renders, as (page, epoch).
    struct PoolSeen {
        info: crossbeam_channel::Sender<pl_render::geom::PdfInfo>,
        tiles: crossbeam_channel::Sender<(u32, u64)>,
    }

    impl crate::app_core::render_router::RenderSink for PoolSeen {
        fn on_render(&self, event: RenderEvent) {
            match event {
                RenderEvent::Tile { key, epoch, .. } => {
                    let _ = self.tiles.send((key.page, epoch));
                }
                RenderEvent::Info { info: Ok(info), .. } => {
                    let _ = self.info.send(info);
                }
                _ => {}
            }
        }
    }

    /// A render sink, as the router holds it (weakly: keep the `Arc` while its route is used).
    type Sink = Arc<dyn crate::app_core::render_router::RenderSink>;

    /// A core as the app starts one, on a fresh root (no fonts, the memory keyring). Keep the root
    /// while the core runs.
    fn start_core() -> (tempfile::TempDir, Arc<crate::app_core::Core>) {
        let root = tempfile::tempdir().unwrap();
        let core = crate::app_core::Core::start(crate::app_core::CoreConfig {
            root: Some(root.path().to_owned()),
            font_dir: std::path::PathBuf::from("/nonexistent-paperline-fonts"),
            memory_keyring: true,
        })
        .unwrap();
        (root, core)
    }

    /// [`start_core`], installed as the app's core, with a synthetic PDF of `pages` US Letter
    /// pages open on its render pool as `key`. The pool's events of `key` go to the sink that
    /// `sink` makes around the Info sender (it must pass the document's Info on). Returns the
    /// root, the core, that sink (keep it) and the Info, asked for once and awaited for 20 s.
    fn core_with_pdf(
        pages: u32,
        key: DocKey,
        sink: impl FnOnce(crossbeam_channel::Sender<pl_render::geom::PdfInfo>) -> Sink,
    ) -> (
        tempfile::TempDir,
        Arc<crate::app_core::Core>,
        Sink,
        pl_render::geom::PdfInfo,
    ) {
        let (root, core) = start_core();
        crate::app_core::install(Arc::clone(&core));
        let pdf = root.path().join("synthetic.pdf");
        std::fs::write(
            &pdf,
            crate::app_core::seams::synthetic_pdf(pages, 612.0, 792.0, true, false),
        )
        .unwrap();
        let (info_tx, info_rx) = crossbeam_channel::unbounded();
        let sink = sink(info_tx);
        core.render.route(key, Arc::downgrade(&sink));
        core.render
            .with_pool(|p| {
                p.open(key, pdf, None);
                p.request_info(key);
            })
            .unwrap();
        let info = info_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        (root, core, sink, info)
    }

    /// Whether a tile of `page` rendered under `epoch` arrives within 20 s.
    fn served(rx: &crossbeam_channel::Receiver<(u32, u64)>, page: u32, epoch: u64) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match rx.recv_deadline(deadline) {
                Ok(seen) if seen == (page, epoch) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }

    #[test]
    fn a_canvas_made_again_for_a_document_has_its_first_tiles_served() {
        // E10 review: the render pool keeps one view epoch per document and never lowers it
        // (`RenderPool::set_epoch`), and drops a request made under an older one. A canvas made
        // again for a document an earlier canvas paged through (a window closed and opened on the
        // same session, a recreated item) must start above that epoch.
        let link = pdf_link(3);
        let (tiles_tx, tiles) = crossbeam_channel::unbounded();
        let (_root, core, _sink, info) = core_with_pdf(3, link.key, |info| {
            Arc::new(PoolSeen {
                info,
                tiles: tiles_tx,
            })
        });
        link.pdf_info.store(Some(Arc::new(info)));
        // The first canvas shows page 1 (its tiles come: the positive control), then 2 and 1
        // again, so the pool's epoch for the document rises past where a new canvas used to
        // start. It never shows page 0, so a page-0 tile can only answer the second canvas.
        let first_epoch = {
            let mut first = backend(&link);
            view(&mut first, 1);
            let epoch = first.shared.epoch.load(Ordering::Acquire);
            assert!(served(&tiles, 1, epoch), "the first canvas's tiles");
            view(&mut first, 2);
            view(&mut first, 1);
            first.shared.epoch.load(Ordering::Acquire)
        };
        let mut second = backend(&link);
        view(&mut second, 0);
        let epoch = second.shared.epoch.load(Ordering::Acquire);
        assert!(
            served(&tiles, 0, epoch),
            "the second canvas's first tile requests (epoch {epoch}, the first canvas left \
             {first_epoch}) were dropped as stale"
        );
        assert!(epoch > first_epoch);
        core.shutdown(Duration::from_millis(500));
    }

    /// Hands a session's render events to its registered canvas, as the session's own sink does
    /// (`session.rs`), and the document's Info to the test; says when a page's text went past.
    struct ToCanvas {
        link: Weak<SessionLink>,
        info: crossbeam_channel::Sender<pl_render::geom::PdfInfo>,
        text: crossbeam_channel::Sender<u32>,
    }

    impl crate::app_core::render_router::RenderSink for ToCanvas {
        fn on_render(&self, event: RenderEvent) {
            let text = match &event {
                RenderEvent::Text { page, .. } => Some(*page),
                _ => None,
            };
            match event {
                RenderEvent::Info { info: Ok(info), .. } => {
                    let _ = self.info.send(info);
                }
                RenderEvent::Info { .. }
                | RenderEvent::NeedsPassword { .. }
                | RenderEvent::SearchHits { .. } => {}
                event => {
                    if let Some(canvas) = self.link.upgrade().and_then(|l| l.canvas()) {
                        canvas.on_render(event);
                    }
                }
            }
            if let Some(page) = text {
                let _ = self.text.send(page);
            }
        }
    }

    /// Keeps the render router in its first event until the test drops the sender.
    struct Hold(crossbeam_channel::Receiver<()>);

    impl crate::app_core::render_router::RenderSink for Hold {
        fn on_render(&self, _event: RenderEvent) {
            let _ = self.0.recv();
        }
    }

    /// Says that an event of its document reached the router.
    struct Answered(crossbeam_channel::Sender<()>);

    impl crate::app_core::render_router::RenderSink for Answered {
        fn on_render(&self, _event: RenderEvent) {
            let _ = self.0.send(());
        }
    }

    /// Documents nobody opened, for [`hold_worker_0`]; far above any key `pdf_link` or the core
    /// hands out.
    const HELD: u64 = 1 << 40;

    /// Info requests [`hold_worker_0`] queues on worker 0, each answered with one event: the one
    /// the router is held in, then enough to fill the event channel ([`EVENT_CAP`]), then the one
    /// worker 0 waits to send. Any other event in the channel only makes worker 0 wait sooner.
    /// Worker 0's Visible lane must hold them all at once if the worker has not started on them
    /// (pl-render's `LANE_CAP`, 1024, which this crate cannot name).
    ///
    /// [`EVENT_CAP`]: crate::app_core::render_router::EVENT_CAP
    const HOLD_REQUESTS: u64 = crate::app_core::render_router::EVENT_CAP as u64 + 2;

    /// Holds render worker 0 (page 0's) until the returned sender is dropped, so whatever is queued
    /// on it meanwhile waits in its queue, in order: the router stays in the answer to the first of
    /// [`HOLD_REQUESTS`] info requests for documents nobody opened (all on worker 0), the event
    /// channel fills with the next answers, and worker 0 waits to send the last one. The sink
    /// returned must outlive the hold.
    fn hold_worker_0(core: &crate::app_core::Core) -> (crossbeam_channel::Sender<()>, Sink) {
        let (release, held) = crossbeam_channel::bounded(0);
        let hold: Sink = Arc::new(Hold(held));
        core.render.route(DocKey(HELD), Arc::downgrade(&hold));
        core.render
            .with_pool(|p| {
                for i in 0..HOLD_REQUESTS {
                    p.request_info(DocKey(HELD + i));
                }
            })
            .unwrap();
        (release, hold)
    }

    #[test]
    fn a_canvas_made_again_drops_the_old_text_request_and_gets_the_page_text_once() {
        // G65: the session's canvas asks for its PDF page's text once, when it enters the page
        // (`enter_pdf_page`), under its page epoch, and the pool drops a request whose epoch is
        // stale. The first canvas takes its epoch while the document loads (no PDF page yet) and
        // asks for the text when the pages arrive; that request waits on held worker 0. The canvas
        // made again for the session takes a newer epoch when it enters the page (`enter_page`),
        // and `RenderPool::set_epoch` drops the old request from the queue before the new canvas
        // queues its own: the text comes exactly once, into the new canvas.
        // Not covered here: the app replacing the old canvas synchronously
        // (`PageCanvas::setSessionId`; the test drops it by hand), and the pool's in-place
        // latest-wins swap of a waiting request (`JobQueue::push`), which the old request never
        // reaches (G66).
        // Loading: the session has neither Info nor pages yet.
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        let (text_tx, text_rx) = crossbeam_channel::unbounded();
        let (_root, core, _sink, info) = core_with_pdf(2, link.key, |info| {
            Arc::new(ToCanvas {
                link: Arc::downgrade(&link),
                info,
                text: text_tx,
            })
        });
        let mut first = backend(&link);
        view(&mut first, 0);
        let first_epoch = first.shared.epoch.load(Ordering::Acquire);
        // The pages arrive (the session publishes the Info first, CA43) while worker 0 is held:
        // the first canvas's text request waits in its queue.
        link.pdf_info.store(Some(Arc::new(info)));
        link.pages.store(Arc::new((0..2).map(pdf_page).collect()));
        let (release, _hold) = hold_worker_0(&core);
        view(&mut first, 0);
        drop(first);
        // Entering page 0 raises the document's epoch, which drops the waiting request; then the
        // new canvas asks.
        let mut second = backend(&link);
        view(&mut second, 0);
        assert!(second.shared.epoch.load(Ordering::Acquire) > first_epoch);
        // Answered on worker 0 after every request queued above (one lane, in order), so the text,
        // if any comes, reaches the canvas before it.
        let (done_tx, done) = crossbeam_channel::bounded(1);
        let barrier: Sink = Arc::new(Answered(done_tx));
        core.render
            .route(DocKey(HELD - 1), Arc::downgrade(&barrier));
        core.render
            .with_pool(|p| p.request_info(DocKey(HELD - 1)))
            .unwrap();
        drop(release);
        done.recv_timeout(Duration::from_secs(30))
            .expect("worker 0 answers after the hold");
        assert_eq!(
            text_rx.try_iter().collect::<Vec<_>>(),
            vec![0],
            "one Text event (two: worker 0 was not held and served the old request)"
        );
        assert_eq!(
            second.copy_selection(0, 0, 8),
            "Paperline",
            "the page's text reached the canvas made again"
        );
        core.shutdown(Duration::from_millis(500));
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
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        b.invalidate_gpu();
        assert_eq!(
            b.shared.ink_epoch.load(Ordering::Acquire),
            epoch + 1,
            "a new ink job, which decodes the images again"
        );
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
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        assert!(b.shared.publish(frame(0, ink, vec![true]), epoch, None));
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

    // --- viewport completion (Task F2a)

    fn tile_at(page: u32, level: i8, tx: u16, ty: u16, epoch: u64) -> RenderEvent {
        RenderEvent::Tile {
            key: TileKey {
                doc: DocKey(1),
                page,
                level,
                tx,
                ty,
            },
            buf: test_buffer(64),
            epoch,
        }
    }

    /// A session link of `pages` notebook pages: no PDF behind them, so no tiles, only ink.
    fn note_link(pages: u32) -> Arc<SessionLink> {
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        link.pages.store(Arc::new(
            (0..pages)
                .map(|i| PageDescriptor {
                    geometry: PageGeometry::note(1404.0, 1872.0),
                    background: Background::None,
                    ..pdf_page(i)
                })
                .collect(),
        ));
        link
    }

    /// `pdf_link` with the PDF's Info, so tiles are planned (the planner plans none before Info).
    fn pdf_link_with_info(pages: u32) -> Arc<SessionLink> {
        let link = pdf_link(pages);
        let page = PdfPageBox {
            crop_w_pt: 612.0,
            crop_h_pt: 792.0,
            rotate: 0,
        };
        link.pdf_info.store(Some(Arc::new(pl_render::geom::PdfInfo {
            pages: vec![page; usize::try_from(pages).unwrap()],
        })));
        link
    }

    /// `viewport_state` as `(epoch, page, level)`.
    fn drawn(b: &CanvasBackend) -> (u64, u32, u8) {
        let s = b.viewport_state();
        (s.epoch, s.page, s.level)
    }

    /// Turns the marks on (the tracker runs only then), writing into a directory the caller keeps.
    /// Each test runs in a process of its own (nextest), so this test alone has them on.
    fn marks_on() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        assert!(crate::app_core::perf::init_at(
            &dir.path().join("marks.jsonl")
        ));
        dir
    }

    /// Hands over every tile `set_viewport` asked for (the render pool's answer, then `take_tiles`).
    fn answer_requests(b: &mut CanvasBackend, page: u32) -> usize {
        let epoch = b.shared.epoch.load(Ordering::Acquire);
        let wanted: Vec<(i8, u16, u16)> = b.requested.keys().copied().collect();
        for &(level, tx, ty) in &wanted {
            b.shared.on_render(tile_at(page, level, tx, ty, epoch));
        }
        b.take_tiles(u32::MAX).len()
    }

    /// Publishes a one-mesh frame of `page` as the latest ink job's, then hands it over.
    fn answer_ink(b: &mut CanvasBackend, page: u32) {
        let job = b.shared.ink_epoch.load(Ordering::Acquire);
        let ink = page_ink(vec![mesh(0, InkClass::Capsule, Blend::Normal)]);
        assert!(b.shared.publish(frame(page, ink, vec![true]), job, None));
        assert!(b.take_ink().iter().any(|r| !r.removed));
    }

    #[test]
    fn the_viewport_is_drawn_once_every_visible_tile_and_the_latest_ink_were_handed_over() {
        let _marks = marks_on();
        let link = pdf_link_with_info(2);
        let mut b = backend(&link);
        assert_eq!(drawn(&b), (0, 0, 0), "nothing yet");
        view(&mut b, 0);
        let (first, page, level) = drawn(&b);
        assert_eq!((page, level), (0, 0));
        assert!(first > 0);
        let wanted: Vec<(i8, u16, u16)> = b.requested.keys().copied().collect();
        assert!(wanted.len() >= 2, "{wanted:?}");
        let epoch = b.shared.epoch.load(Ordering::Acquire);
        let (level, tx, ty) = wanted[0];
        b.shared.on_render(tile_at(0, level, tx, ty, epoch));
        assert_eq!(b.take_tiles(8).len(), 1);
        assert_eq!(drawn(&b), (first, 0, 1), "something of the page is drawn");
        for &(level, tx, ty) in &wanted[1..] {
            b.shared.on_render(tile_at(0, level, tx, ty, epoch));
        }
        assert_eq!(b.take_tiles(u32::MAX).len(), wanted.len() - 1);
        assert_eq!(
            drawn(&b),
            (first, 0, 1),
            "every tile, but the ink job has not answered"
        );
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b), (first, 0, 2));
        // A pan over tiles already handed over: a new epoch, drawn at once (PageCanvas keeps them).
        b.set_viewport(0, -299.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
        let panned = drawn(&b);
        assert!(panned.0 > first);
        assert_eq!((panned.1, panned.2), (0, 2));
        // An unchanged viewport is no new epoch.
        b.set_viewport(0, -299.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
        assert_eq!(drawn(&b), panned);
        // A zoom: tiles of another level are wanted; the page still shows something.
        b.set_viewport(0, -100.0, 0.0, 200.0, 260.0, 3.0, 1.0, true);
        let zoomed = drawn(&b);
        assert!(zoomed.0 > panned.0);
        assert_eq!((zoomed.1, zoomed.2), (0, 1));
        // A page turn: nothing of the new page yet.
        view(&mut b, 1);
        let (_, page, level) = drawn(&b);
        assert_eq!((page, level), (1, 0));
        assert!(answer_requests(&mut b, 1) > 0);
        answer_ink(&mut b, 1);
        assert_eq!(drawn(&b).2, 2);
    }

    #[test]
    fn a_page_without_tiles_is_drawn_once_its_ink_is_handed_over() {
        let _marks = marks_on();
        let link = note_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        assert!(b.requested.is_empty(), "a notebook page has no tiles");
        let (epoch, page, level) = drawn(&b);
        assert!(epoch > 0);
        assert_eq!((page, level), (0, 0), "its ink job runs");
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b), (epoch, 0, 2));
    }

    #[test]
    fn only_the_latest_ink_jobs_frame_settles_the_ink_after_a_device_loss() {
        let _marks = marks_on();
        let link = note_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b).2, 2);
        // Every texture is gone: a new ink job runs, and take_ink hands the old frame over again meanwhile.
        b.invalidate_gpu();
        assert_eq!(drawn(&b).2, 1, "the meshes are being handed over again");
        assert!(b.take_ink().iter().any(|r| !r.removed));
        assert_eq!(
            drawn(&b).2,
            1,
            "the older job's frame does not settle the ink"
        );
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b).2, 2);
    }

    #[test]
    fn every_viewport_change_is_marked_with_its_zoom_when_marks_are_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.jsonl");
        assert!(crate::app_core::perf::init_at(&path));
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        view(&mut b, 0); // unchanged: no mark
        b.set_viewport(0, -100.0, 0.0, 200.0, 260.0, 2.5, 1.0, false);
        assert!(crate::app_core::perf::flush(Duration::from_secs(5)));
        let text = std::fs::read_to_string(&path).unwrap();
        let marks: Vec<&str> = text
            .lines()
            .filter(|l| l.contains("\"m\":\"viewport\""))
            .collect();
        assert_eq!(marks.len(), 2, "{text}");
        assert!(marks[0].ends_with("\"a\":1000}"), "{text}");
        assert!(marks[1].ends_with("\"a\":2500}"), "{text}");
    }

    #[test]
    fn the_tracker_stays_idle_while_marks_are_off() {
        // Review m4: without PAPERLINE_PERF_MARKS no viewport epoch is tracked (no tile list built,
        // sorted or probed on a pan frame).
        let link = pdf_link_with_info(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        assert!(answer_requests(&mut b, 0) > 0);
        answer_ink(&mut b, 0);
        b.set_viewport(0, -299.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
        assert_eq!(drawn(&b), (0, 0, 0));
    }

    /// Page `i` of a PDF described before the document's Info, as `describe_pages` makes it then:
    /// PDF-backed but note-sized (provisional), so the planner plans no tiles for it.
    fn provisional_pdf_page(i: u32) -> PageDescriptor {
        PageDescriptor {
            geometry: PageGeometry {
                kind: PageKind::PdfBacked {
                    pdf_page: i,
                    rotate: 0,
                },
                ..PageGeometry::note(1404.0, 1872.0)
            },
            ..pdf_page(i)
        }
    }

    #[test]
    fn a_pdf_page_described_before_its_info_is_drawn_only_once_its_tiles_are() {
        // Review I1: the canvas can win the race against the pool's Info. That epoch has no tile
        // plan, and the ink job's frame alone must not make it look drawn.
        let _marks = marks_on();
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        link.pages.store(Arc::new(vec![provisional_pdf_page(0)]));
        let mut b = backend(&link);
        view(&mut b, 0);
        assert!(b.requested.is_empty(), "no Info: no tiles planned");
        answer_ink(&mut b, 0);
        let (first, page, level) = drawn(&b);
        assert_eq!(
            (page, level),
            (0, 1),
            "its ink shows, its tiles are not known"
        );
        // The Info arrives (CA43: stored before the pages described from it). A view in between
        // still has the provisional page.
        link.pdf_info.store(Some(Arc::new(pl_render::geom::PdfInfo {
            pages: vec![PdfPageBox {
                crop_w_pt: 612.0,
                crop_h_pt: 792.0,
                rotate: 0,
            }],
        })));
        b.set_viewport(0, -299.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
        let (between, _, level) = drawn(&b);
        assert!(between > first);
        assert!(b.requested.is_empty());
        assert_eq!(level, 1, "Info without the pages described from it");
        // The pages described from the Info, and the session's pages_changed.
        link.pages.store(Arc::new(vec![pdf_page(0)]));
        b.shared.pages_changed();
        view(&mut b, 0);
        let (epoch, _, level) = drawn(&b);
        assert!(epoch > between);
        assert_eq!(level, 1);
        assert!(answer_requests(&mut b, 0) > 0);
        assert_eq!(
            drawn(&b).2,
            1,
            "the new descriptions' ink job has not answered"
        );
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b), (epoch, 0, 2));
    }

    #[test]
    fn a_page_whose_content_is_not_known_yet_is_not_drawn_by_its_ink() {
        let _marks = marks_on();
        // An EPUB page waiting for its PDF.
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        link.pages.store(Arc::new(vec![PageDescriptor {
            geometry: PageGeometry::epub_pending(),
            background: Background::None,
            ..pdf_page(0)
        }]));
        let mut b = backend(&link);
        view(&mut b, 0);
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b).2, 1, "an EPUB page waiting for its PDF");
        // A page not described yet: the document is still loading.
        let link = Arc::new(SessionLink::new(1, DocId(uuid::Uuid::nil()), DocKey(1)));
        let mut b = backend(&link);
        view(&mut b, 0);
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b).2, 1, "a page not described yet");
    }

    #[test]
    fn a_notebook_frame_drawn_without_its_strokes_does_not_settle_the_ink() {
        // Review I1: the ink job's frame of a page whose `.rm` blob is not downloaded draws the
        // template only; the page is not drawn until a frame with its strokes is handed over.
        let _marks = marks_on();
        let link = note_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let job = b.shared.ink_epoch.load(Ordering::Acquire);
        let mut pending = frame(0, page_ink(Vec::new()), Vec::new());
        pending.ink = None;
        pending.content_pending = true;
        assert!(b.shared.publish(pending, job, None));
        assert!(
            b.take_ink().iter().any(|r| !r.removed),
            "its template is handed over"
        );
        assert_eq!(drawn(&b).2, 1, "but not its strokes");
        b.set_viewport(0, -299.0, 0.0, 600.0, 800.0, 1.0, 1.0, true);
        assert_eq!(drawn(&b).2, 1, "a later epoch waits for them too");
        // A later ink job of the page (new descriptions) publishes the strokes.
        link.pages.store(Arc::new(link.pages.load().to_vec()));
        b.shared.pages_changed();
        view(&mut b, 0);
        assert_eq!(drawn(&b).2, 1);
        answer_ink(&mut b, 0);
        assert_eq!(drawn(&b).2, 2);
    }

    #[test]
    fn the_ink_job_flags_a_page_whose_strokes_are_not_here_yet() {
        use pl_store::blobs::BlobCache;
        use pl_store::catalogue::StoreHandle;
        use pl_store::paths::AccountKey;
        let (_root, core) = start_core();
        crate::app_core::install(Arc::clone(&core));
        let rm = pl_format::fixtures::pen_page(3, 15, 2, 8);
        let hash = Hash::of(&rm);
        let link = note_link(1);
        link.pages.store(Arc::new(vec![PageDescriptor {
            rm: Some(hash),
            ..link.pages.load()[0].clone()
        }]));
        let b = backend(&link);
        let run = |page: u32| {
            let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
            ink_job(
                &Arc::downgrade(&b.shared),
                &Arc::downgrade(&link),
                page,
                epoch,
                1.0,
            );
            let frame = lock(&b.shared.frame).clone().expect("the job published");
            assert_eq!(frame.page, page);
            frame
        };
        let f = run(0);
        assert!(f.content_pending, "no blob cache is open");
        assert!(f.ink.is_none());
        let paths = core
            .paths
            .account_dir(&AccountKey::derive("seam://canvas", "f2a"));
        let store = StoreHandle::open(&paths).unwrap();
        let blobs = Arc::new(BlobCache::open(&paths.blobs).unwrap());
        core.sync
            .install_seam_store(store, Arc::clone(&blobs), paths.clone());
        let f = run(0);
        assert!(f.content_pending, "the page's blob is not downloaded");
        assert!(f.ink.is_none());
        assert!(run(1).content_pending, "a page not described");
        blobs.put_verified(&hash, &rm).unwrap();
        let f = run(0);
        assert!(!f.content_pending, "downloaded");
        assert!(f.ink.as_ref().is_some_and(|ink| !ink.meshes.is_empty()));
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
    fn an_over_budget_template_makes_the_page_partial() {
        let link = pdf_link(1);
        let b = backend(&link);
        let mut f = frame(0, page_ink(Vec::new()), Vec::new());
        f.template = Vec::new();
        f.template_over_budget = true;
        assert!(b.shared.publish(f, 0, None));
        assert!(b.page_partial(0));
        let mut f = frame(0, page_ink(Vec::new()), Vec::new());
        f.template_over_budget = false;
        assert!(b.shared.publish(f, 0, None));
        assert!(!b.page_partial(0), "positive control");
    }

    #[test]
    fn two_stores_between_two_viewports_restart_the_ink_job() {
        let link = pdf_link(2);
        let mut b = backend(&link);
        view(&mut b, 0);
        let first = b.shared.ink_epoch.load(Ordering::Acquire);
        view(&mut b, 0);
        assert_eq!(
            b.shared.ink_epoch.load(Ordering::Acquire),
            first,
            "nothing changed: no new job"
        );
        // Two stores before the next set_viewport (the notifier coalesces wakes per frame): the
        // first new list is freed by the second store, so its address may come back, but the
        // list the backend compared against is held, so its address cannot.
        for _ in 0..2 {
            link.pages.store(Arc::new((0..2).map(pdf_page).collect()));
        }
        view(&mut b, 0);
        assert_eq!(
            b.shared.ink_epoch.load(Ordering::Acquire),
            first + 1,
            "new descriptions restart the job"
        );
        for _ in 0..2 {
            link.methods.store(Arc::new(HashMap::new()));
        }
        view(&mut b, 0);
        assert_eq!(
            b.shared.ink_epoch.load(Ordering::Acquire),
            first + 2,
            "new Methods templates restart the job"
        );
        view(&mut b, 0);
        assert_eq!(b.shared.ink_epoch.load(Ordering::Acquire), first + 2);
    }

    /// A decoded image of `w × h` whose pixels are not stored (the budget reads only the size).
    fn sized(w: u32, h: u32) -> RgbaImage {
        RgbaImage {
            width: w,
            height: h,
            data: Vec::new(),
            approximated: false,
        }
    }

    /// `publish_images` on a fresh backend with a fake decoder that "decodes" asset k (its first
    /// byte) to `sizes[k]`, refusing it from its size as `decode_asset` does; `undecodable` assets
    /// are not images; `previous` (asset, w, h) are images of the page's last publish. Returns the
    /// assets published, the over-budget flag and the decodes run.
    fn admit(
        wanted: &[u8],
        sizes: &[(u32, u32)],
        undecodable: &[u8],
        previous: &[(u8, u32, u32)],
    ) -> (Vec<u8>, bool, usize) {
        let link = pdf_link(1);
        let b = backend(&link);
        let previous: Vec<Arc<FrameImage>> = previous
            .iter()
            .map(|&(k, w, h)| {
                Arc::new(FrameImage {
                    id: IMAGE_HANDLE | u64::from(k),
                    asset: [k; 16],
                    width: w,
                    height: h,
                    pixels: Mutex::new(None),
                })
            })
            .collect();
        let wanted: Vec<[u8; 16]> = wanted.iter().map(|&k| [k; 16]).collect();
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let decodes = publish_images(
            &b.shared,
            epoch,
            0,
            &wanted,
            &previous,
            |asset| Some(vec![asset[0]]),
            |bytes, max| {
                let k = bytes[0];
                if undecodable.contains(&k) {
                    return DecodedAsset::NotAnImage;
                }
                let (w, h) = sizes[usize::from(k)];
                if u64::from(w) * u64::from(h) > max {
                    DecodedAsset::TooLarge {
                        width: w,
                        height: h,
                    }
                } else {
                    DecodedAsset::Image(sized(w, h))
                }
            },
        );
        let slot = lock(&b.shared.images);
        let slot = slot.as_ref().unwrap();
        (
            slot.images.iter().map(|i| i.asset[0]).collect(),
            slot.over_budget,
            decodes,
        )
    }

    #[test]
    fn image_assets_stay_within_the_page_pixel_budget_in_z_order() {
        // Five 12 MP photos fit 64 Mi pixels (positive control); the sixth does not, the seventh
        // (small) still fits after it.
        let photo = (4000, 3000);
        let sizes = [photo, photo, photo, photo, photo, photo, (100, 100)];
        let (kept, over, _) = admit(&[0, 1, 2, 3, 4, 5, 6], &sizes, &[], &[]);
        assert_eq!(kept, vec![0, 1, 2, 3, 4, 6]);
        assert!(over, "the page is partial");
        // Exactly the budget fits.
        assert_eq!(admit(&[0], &[(8192, 8192)], &[], &[]), (vec![0], false, 1));
        assert_eq!(admit(&[0, 1], &[(8192, 8192), (1, 1)], &[], &[]).0, vec![0]);
        // The previous publish's images are kept, not decoded again, and still charged.
        let (kept, over, decoded) =
            admit(&[0, 1], &[(8192, 8192), (8, 8)], &[], &[(0, 8192, 8192)]);
        assert_eq!((kept, over, decoded), (vec![0], true, 1));
    }

    #[test]
    fn an_image_left_out_is_tried_again_when_the_budget_frees() {
        // Review round 2, minor 4: A and B, 40 Mi pixels each: B is left out while A shows.
        let sizes = [(8192, 5120), (8192, 5120)];
        assert_eq!(admit(&[0, 1], &sizes, &[], &[]), (vec![0], true, 2));
        // A's layer hidden (a new ink job without A): B is decoded and the page is whole again.
        assert_eq!(admit(&[1], &sizes, &[], &[]), (vec![1], false, 1));
        // A that does not decode frees its share in the same job.
        assert_eq!(admit(&[0, 1], &sizes, &[0], &[]), (vec![1], false, 2));
    }

    /// A page with one stroke and one image placement of asset `[7; 16]`, published as the ink
    /// job publishes its ink.
    fn ink_with_an_image(b: &CanvasBackend) -> u64 {
        let mut ink = page_ink(vec![mesh(0, InkClass::Capsule, Blend::Normal)]);
        ink.images = vec![pl_render::ink::ImagePlacement {
            asset: [7; 16],
            quad: [[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], [0.0, 20.0]],
            layer: 0,
            before_mesh: 1,
        }];
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        assert!(b.shared.publish(frame(0, ink, vec![true]), epoch, None));
        epoch
    }

    #[test]
    fn strokes_show_while_an_image_decode_is_pending() {
        // Review round 3, minor 1: the ink is published first; the image follows when decoded.
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let epoch = ink_with_an_image(&b);
        let (gate_tx, gate_rx) = crossbeam_channel::bounded::<()>(0);
        let shared = Arc::clone(&b.shared);
        let job = std::thread::spawn(move || {
            publish_images(
                &shared,
                epoch,
                0,
                &[[7; 16]],
                &[],
                |_| Some(gpu_pins::png_rgb(3, 2, [200, 100, 50])),
                |bytes, max| {
                    gate_rx.recv().unwrap(); // the decode waits here
                    decode_asset(bytes, max)
                },
            )
        });
        let refs = b.take_ink();
        assert_eq!(
            refs.len(),
            2,
            "the stroke and the template, with the decode pending"
        );
        assert!(b.images(0).is_empty(), "no image yet");
        gate_tx.send(()).unwrap();
        assert_eq!(job.join().unwrap(), 1);
        let pods = b.images(0);
        assert_eq!(pods.len(), 1, "the image after its decode");
        assert_eq!((pods[0].width, pods[0].height), (3, 2));
        assert!(
            b.take_ink().is_empty(),
            "an image publish hands no ink over again"
        );
    }

    #[test]
    fn a_job_for_a_page_flipped_past_stops_after_the_current_image() {
        let link = pdf_link(1);
        let b = backend(&link);
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let mut decodes = 0;
        let ran = publish_images(
            &b.shared,
            epoch,
            0,
            &[[1; 16], [2; 16], [3; 16]],
            &[],
            |asset| Some(vec![asset[0]]),
            |_, _| {
                decodes += 1;
                // The user flips to the next page while this asset decodes.
                b.shared.ink_epoch.fetch_add(1, Ordering::AcqRel);
                DecodedAsset::Image(sized(4, 4))
            },
        );
        assert_eq!((ran, decodes), (1, 1), "no decode after the job went stale");
        assert!(
            lock(&b.shared.images)
                .as_ref()
                .is_some_and(|i| i.images.is_empty()),
            "and nothing it decoded published"
        );
        // Positive control: a current job decodes all three.
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let ran = publish_images(
            &b.shared,
            epoch,
            0,
            &[[1; 16], [2; 16], [3; 16]],
            &[],
            |asset| Some(vec![asset[0]]),
            |_, _| DecodedAsset::Image(sized(4, 4)),
        );
        assert_eq!(ran, 3);
    }

    #[test]
    fn decoded_pixels_leave_the_rust_side_once_taken_and_device_loss_decodes_again() {
        // Review round 3, minor 2. Images decode to pixels held until C++ takes them (a move into
        // the TileBuf it uploads from); dropping that buffer (the QImage cleanup after the upload)
        // leaves none resident. After a device loss the next job decodes the images again.
        let base = RESIDENT_IMAGE_BYTES.load(Ordering::Acquire);
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let epoch = ink_with_an_image(&b);
        assert_eq!(b.take_ink().len(), 2);
        let png = gpu_pins::png_rgb(3, 2, [200, 100, 50]);
        let decode_once = |b: &CanvasBackend, epoch: u64, previous: &[Arc<FrameImage>]| {
            publish_images(
                &b.shared,
                epoch,
                0,
                &[[7; 16]],
                previous,
                |_| Some(png.clone()),
                decode_asset,
            )
        };
        assert_eq!(decode_once(&b, epoch, &[]), 1);
        assert_eq!(
            RESIDENT_IMAGE_BYTES.load(Ordering::Acquire),
            base + 3 * 2 * 4
        );
        let pod = b.images(0)[0];
        assert!(pod.id & IMAGE_HANDLE != 0);
        let buf = b.take_tile_buffer(pod.id);
        assert_eq!(
            &tile_buf_pixels(&buf)[..4],
            &[200, 100, 50, 255],
            "premultiplied RGBA"
        );
        assert_eq!(tile_buf_pixels(&buf).len(), 3 * 2 * 4);
        assert!(
            tile_buf_pixels(&b.take_tile_buffer(pod.id)).is_empty(),
            "taken once"
        );
        assert_eq!(
            RESIDENT_IMAGE_BYTES.load(Ordering::Acquire),
            base + 3 * 2 * 4,
            "held by the buffer until Qt uploads it"
        );
        drop(buf);
        assert_eq!(
            RESIDENT_IMAGE_BYTES.load(Ordering::Acquire),
            base,
            "none after the upload"
        );
        // A new job for the page keeps the image (C++ keeps its texture): same id, no decode.
        let kept = reusable_images(&b.shared, 0);
        assert_eq!(kept.len(), 1);
        assert_eq!(decode_once(&b, epoch, &kept), 0);
        assert_eq!(b.images(0)[0].id, pod.id);
        // Device loss: the textures are gone, so the next job decodes again, under a new id.
        b.invalidate_gpu();
        let previous = reusable_images(&b.shared, 0);
        assert!(previous.is_empty(), "nothing kept after a device loss");
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let _ = ink_with_an_image(&b);
        assert_eq!(decode_once(&b, epoch, &previous), 1);
        let restored = b.images(0);
        assert_eq!(restored.len(), 1);
        assert_ne!(restored[0].id, pod.id);
        assert_eq!(
            tile_buf_pixels(&b.take_tile_buffer(restored[0].id)).len(),
            3 * 2 * 4
        );
        assert_eq!(RESIDENT_IMAGE_BYTES.load(Ordering::Acquire), base);
    }

    /// Asset `[k; 16]` placed on `layer` before mesh `before` (a 30 × 20 quad at x = 40k).
    fn placement(k: u8, layer: u8, before: u32) -> pl_render::ink::ImagePlacement {
        let x = 40.0 * f32::from(k);
        pl_render::ink::ImagePlacement {
            asset: [k; 16],
            quad: [[x, 0.0], [x + 30.0, 0.0], [x + 30.0, 20.0], [x, 20.0]],
            layer,
            before_mesh: before,
        }
    }

    /// C++'s side of the page's images, kept as `PageCanvas::syncImages` keeps it: one texture per
    /// image id, made from pixels taken once (`take_tile_buffer`); the texture of an id no longer
    /// listed is deleted.
    #[derive(Default)]
    struct Textures {
        /// Image id → the asset byte its pixels carry.
        by_id: HashMap<u64, u8>,
        /// Ids listed after their pixels were gone: drawn blank.
        blank: Vec<u64>,
    }

    impl Textures {
        /// One frame of page 0: the (asset, id) pairs drawn, in pod order.
        fn frame(&mut self, b: &mut CanvasBackend) -> Vec<(u8, u64)> {
            let pods = b.images(0);
            let mut drawn = Vec::new();
            for pod in &pods {
                if !self.by_id.contains_key(&pod.id) {
                    let buf = b.take_tile_buffer(pod.id);
                    let Some(&k) = tile_buf_pixels(&buf).first() else {
                        self.blank.push(pod.id);
                        continue;
                    };
                    self.by_id.insert(pod.id, k);
                }
                drawn.push((self.by_id[&pod.id], pod.id));
            }
            let live: HashSet<u64> = pods.iter().map(|p| p.id).collect();
            self.by_id.retain(|id, _| live.contains(id));
            drawn
        }
    }

    /// One ink job for page 0 of `b`, as `ink_job` runs it: a new epoch; the ink (one mesh per
    /// layer of `visible`, with `images` placed among them) published and taken; then the images
    /// half on a thread of its own. Asset k's file is missing when k is in `absent`, is not an
    /// image when in `undecodable`, else decodes to 1 × 1 pixels of value k. The canvas draws a
    /// frame (`gpu`) before each decode, after the publish that precedes it, and one after the
    /// job. Returns those frames and the decodes run.
    fn image_job(
        b: &mut CanvasBackend,
        gpu: &mut Textures,
        images: Vec<pl_render::ink::ImagePlacement>,
        visible: Vec<bool>,
        absent: &[u8],
        undecodable: &[u8],
    ) -> (Vec<Vec<(u8, u64)>>, usize) {
        b.shared.ink_epoch.fetch_add(1, Ordering::AcqRel); // as start_ink does
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let layers = u8::try_from(visible.len()).unwrap();
        let mut ink = page_ink(
            (0..layers)
                .map(|l| mesh(l, InkClass::Capsule, Blend::Normal))
                .collect(),
        );
        ink.images = images;
        let frame = frame(0, ink, visible);
        let wanted = frame.wanted_images();
        assert!(b.shared.publish(frame, epoch, None));
        let _ = b.take_ink();
        let previous = reusable_images(&b.shared, 0);
        let (at_tx, at_rx) = crossbeam_channel::bounded::<()>(0);
        let (go_tx, go_rx) = crossbeam_channel::bounded::<()>(0);
        let shared = Arc::clone(&b.shared);
        let (absent, undecodable) = (absent.to_vec(), undecodable.to_vec());
        let job = std::thread::spawn(move || {
            publish_images(
                &shared,
                epoch,
                0,
                &wanted,
                &previous,
                |asset| (!absent.contains(&asset[0])).then(|| vec![asset[0]]),
                |bytes, _| {
                    at_tx.send(()).unwrap(); // the canvas draws a frame now
                    go_rx.recv().unwrap();
                    let k = bytes[0];
                    if undecodable.contains(&k) {
                        return DecodedAsset::NotAnImage;
                    }
                    DecodedAsset::Image(RgbaImage {
                        width: 1,
                        height: 1,
                        data: vec![k, k, k, 255],
                        approximated: false,
                    })
                },
            )
        });
        let mut frames = Vec::new();
        while at_rx.recv().is_ok() {
            frames.push(gpu.frame(b));
            go_tx.send(()).unwrap();
        }
        let decodes = job.join().unwrap();
        frames.push(gpu.frame(b));
        (frames, decodes)
    }

    /// A new job after `first` (whose last frame drew image `kept` alone): every frame of the new
    /// job still draws `kept` under its id, its pixels are never needed again, and the last frame
    /// draws `then` (assets in pod order).
    fn assert_kept_throughout(
        gpu: &Textures,
        first: &[Vec<(u8, u64)>],
        kept: u8,
        frames: &[Vec<(u8, u64)>],
        then: &[u8],
    ) {
        let id = match first.last().unwrap().as_slice() {
            [(k, id)] if *k == kept => *id,
            other => panic!("the first job ends with {other:?}"),
        };
        assert!(frames.len() >= 2, "a frame during a decode and one after");
        for (i, f) in frames.iter().enumerate() {
            assert!(
                f.contains(&(kept, id)),
                "frame {i} of {} lists {f:?}: the kept image must stay listed",
                frames.len()
            );
        }
        let last: Vec<u8> = frames.last().unwrap().iter().map(|&(k, _)| k).collect();
        assert_eq!(last, then);
        assert!(gpu.blank.is_empty(), "drawn blank: {:?}", gpu.blank);
    }

    #[test]
    fn an_undecodable_earlier_asset_never_blanks_a_kept_image_on_a_retessellation() {
        // Review round 4, I1: A (not an image) before B. Every re-tessellation (a zoom past ×2)
        // runs a job that tries A again; B, kept from the first job, stays listed throughout.
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let mut gpu = Textures::default();
        let images = || vec![placement(1, 0, 0), placement(2, 0, 1)];
        let (first, decodes) = image_job(&mut b, &mut gpu, images(), vec![true], &[], &[1]);
        assert_eq!(decodes, 2);
        for _ in 0..3 {
            let (frames, decodes) = image_job(&mut b, &mut gpu, images(), vec![true], &[], &[1]);
            assert_eq!(decodes, 1, "A is tried again, B is kept");
            assert_kept_throughout(&gpu, &first, 2, &frames, &[2]);
        }
    }

    #[test]
    fn an_earlier_asset_arriving_later_never_blanks_a_kept_image() {
        // A's file is not downloaded yet: B shows alone. When it arrives, the next job decodes A
        // while B stays.
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let mut gpu = Textures::default();
        let images = || vec![placement(1, 0, 0), placement(2, 0, 1)];
        let (first, _) = image_job(&mut b, &mut gpu, images(), vec![true], &[1], &[]);
        let (frames, decodes) = image_job(&mut b, &mut gpu, images(), vec![true], &[], &[]);
        assert_eq!(decodes, 1);
        assert_kept_throughout(&gpu, &first, 2, &frames, &[1, 2]);
    }

    #[test]
    fn an_image_added_in_front_while_open_never_blanks_a_kept_image() {
        // A sync adds A in front of B while the page is open: new ink, and a job that decodes A.
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let mut gpu = Textures::default();
        let (first, _) = image_job(
            &mut b,
            &mut gpu,
            vec![placement(2, 0, 1)],
            vec![true],
            &[],
            &[],
        );
        let (frames, decodes) = image_job(
            &mut b,
            &mut gpu,
            vec![placement(1, 0, 0), placement(2, 0, 1)],
            vec![true],
            &[],
            &[],
        );
        assert_eq!(decodes, 1);
        assert_kept_throughout(&gpu, &first, 2, &frames, &[1, 2]);
    }

    #[test]
    fn a_layer_shown_again_under_an_image_never_blanks_a_kept_image() {
        // A on layer 0 (hidden), B on layer 1. Showing layer 0 again decodes A under B.
        let link = pdf_link(1);
        let mut b = backend(&link);
        view(&mut b, 0);
        let mut gpu = Textures::default();
        let images = || vec![placement(1, 0, 1), placement(2, 1, 2)];
        let (first, _) = image_job(&mut b, &mut gpu, images(), vec![false, true], &[], &[]);
        let (frames, decodes) = image_job(&mut b, &mut gpu, images(), vec![true, true], &[], &[]);
        assert_eq!(decodes, 1);
        assert_kept_throughout(&gpu, &first, 2, &frames, &[1, 2]);
    }

    #[test]
    fn a_kept_image_leaves_only_with_the_final_publish() {
        // B, kept, fills the page's pixel budget; A, new and earlier in z-order, now takes the
        // budget first. B stays listed while A decodes and leaves with the final publish.
        let link = pdf_link(1);
        let b = backend(&link);
        let kept = Arc::new(FrameImage {
            id: IMAGE_HANDLE | 2,
            asset: [2; 16],
            width: 8192,
            height: 8192,
            pixels: Mutex::new(None),
        });
        let listed = || {
            lock(&b.shared.images)
                .as_ref()
                .map(|s| s.images.iter().map(|i| i.asset[0]).collect::<Vec<_>>())
        };
        let mut during = Vec::new();
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let decodes = publish_images(
            &b.shared,
            epoch,
            0,
            &[[1; 16], [2; 16]],
            &[kept],
            |asset| Some(vec![asset[0]]),
            |_, _| {
                during.push(listed());
                DecodedAsset::Image(sized(4, 4))
            },
        );
        assert_eq!(decodes, 1);
        assert_eq!(during, vec![Some(vec![2])], "B listed while A decodes");
        assert_eq!(listed(), Some(vec![1]), "the final publish leaves B out");
        assert!(lock(&b.shared.images).as_ref().unwrap().over_budget);
    }

    #[test]
    fn page_partial_follows_images_left_out() {
        let link = pdf_link(1);
        let b = backend(&link);
        assert!(b.shared.publish_images(
            PageImages {
                page: 0,
                images: Vec::new(),
                over_budget: true,
                undrawable: false,
            },
            0
        ));
        assert!(b.page_partial(0));
        assert!(!b.page_partial(1), "only that page");
        assert!(b.shared.publish_images(
            PageImages {
                page: 0,
                images: Vec::new(),
                over_budget: false,
                undrawable: false,
            },
            0
        ));
        assert!(!b.page_partial(0), "positive control");
    }

    /// A 4 × 3 PNG that decodes (synthetic).
    fn good_png() -> Vec<u8> {
        crate::app_core::seams::synthetic_png(4, 3, |_, _| [200, 100, 50])
    }

    /// The document's file of image asset `[k; 16]` (`<doc>/<asset uuid>.png`, as `asset_file`
    /// finds it), with blob hash `Hash([k; 32])`.
    fn asset_row(k: u8) -> FileRow {
        let asset = uuid::Uuid::from_bytes([k; 16]).hyphenated().to_string();
        FileRow {
            name: format!("{}/{asset}.png", uuid::Uuid::from_u128(0xd0c)),
            hash: Hash([k; 32]),
            size: 1,
            cached: true,
        }
    }

    /// One image publish of `page` on `b`, as `resolve_images` runs it: the assets `[k; 16]` of
    /// `wanted` (z-order) read through `asset_bytes` from the document's `files` and the blob
    /// cache `blobs`, and decoded by pl-render's `decode_asset`.
    fn publish_assets(
        b: &CanvasBackend,
        page: u32,
        wanted: &[u8],
        files: &[FileRow],
        blobs: &HashMap<Hash, Vec<u8>>,
    ) {
        publish_assets_decoded(b, page, wanted, files, blobs, decode_asset);
    }

    /// [`publish_assets`] with `decode` instead of `decode_asset`. Returns what `page_partial`
    /// said for `page` as each decode began, that is after the publish before it.
    fn publish_assets_decoded(
        b: &CanvasBackend,
        page: u32,
        wanted: &[u8],
        files: &[FileRow],
        blobs: &HashMap<Hash, Vec<u8>>,
        mut decode: impl FnMut(&[u8], u64) -> DecodedAsset,
    ) -> Vec<bool> {
        let wanted: Vec<[u8; 16]> = wanted.iter().map(|&k| [k; 16]).collect();
        let previous = reusable_images(&b.shared, page);
        let epoch = b.shared.ink_epoch.load(Ordering::Acquire);
        let mut seen = Vec::new();
        publish_images(
            &b.shared,
            epoch,
            page,
            &wanted,
            &previous,
            |asset| asset_bytes(files, asset, |hash| blobs.get(hash).cloned()),
            |bytes, max| {
                seen.push(b.page_partial(page));
                decode(bytes, max)
            },
        );
        seen
    }

    /// The assets (first byte) of the images published for `page`.
    fn published(b: &CanvasBackend, page: u32) -> Vec<u8> {
        lock(&b.shared.images)
            .as_ref()
            .filter(|i| i.page == page)
            .map(|i| i.images.iter().map(|i| i.asset[0]).collect())
            .unwrap_or_default()
    }

    /// G58: page 0 of a two-page document places asset 1 (a PNG that decodes) and asset 2, whose
    /// file entry is there when `file2` and whose blob is `blob2`. Returns the backend after the
    /// publish.
    fn page_with_asset_2(file2: bool, blob2: Option<Vec<u8>>) -> CanvasBackend {
        let link = pdf_link(2);
        let b = backend(&link);
        let mut files = vec![asset_row(1)];
        if file2 {
            files.push(asset_row(2));
        }
        let mut blobs = HashMap::from([(Hash([1; 32]), good_png())]);
        if let Some(bytes) = blob2 {
            blobs.insert(Hash([2; 32]), bytes);
        }
        publish_assets(&b, 0, &[1, 2], &files, &blobs);
        b
    }

    /// Asset 2 of [`page_with_asset_2`] is left out: page 0 is partial, as its export is
    /// `incomplete` (CA85 rule 8), and page 1 is not.
    fn assert_left_out(b: &CanvasBackend, what: &str) {
        assert_eq!(published(b, 0), vec![1], "{what}: only asset 1 draws");
        assert!(b.page_partial(0), "{what}: page 0 is partial");
        assert!(!b.page_partial(1), "{what}: only page 0");
    }

    #[test]
    fn an_image_neither_png_nor_jpeg_makes_its_page_partial() {
        // A binary PPM: MuPDF reads it, but only PNG and JPEG are decoded (G52).
        let mut ppm = b"P6\n2 2\n255\n".to_vec();
        ppm.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        assert_left_out(&page_with_asset_2(true, Some(ppm)), "PPM");
    }

    #[test]
    fn a_png_that_does_not_decode_makes_its_page_partial() {
        // The PNG signature, then no IHDR chunk: MuPDF does not read it as an image.
        let mut png = good_png()[..8].to_vec();
        png.extend_from_slice(b"no chunks of a PNG follow its signature");
        assert_left_out(
            &page_with_asset_2(true, Some(png)),
            "PNG that does not decode",
        );
    }

    #[test]
    fn an_image_whose_blob_is_missing_makes_its_page_partial() {
        assert_left_out(&page_with_asset_2(true, None), "blob missing");
    }

    #[test]
    fn an_image_without_a_file_entry_makes_its_page_partial() {
        // Its blob is cached, but the document lists no file for the asset.
        assert_left_out(
            &page_with_asset_2(false, Some(good_png())),
            "file entry missing",
        );
    }

    #[test]
    fn a_page_whose_images_all_draw_is_not_partial() {
        // Positive control for the four above: asset 2 is a PNG that decodes.
        let b = page_with_asset_2(true, Some(good_png()));
        assert_eq!(published(&b, 0), vec![1, 2]);
        assert!(!b.page_partial(0));
        assert!(!b.page_partial(1));
    }

    #[test]
    fn a_page_published_again_with_every_image_drawn_is_no_longer_partial() {
        // G58, stale state: the flag belongs to the publish, so a later publish of the page that
        // draws every image clears it.
        let link = pdf_link(2);
        let b = backend(&link);
        let files = vec![asset_row(1), asset_row(2)];
        let mut blobs = HashMap::from([
            (Hash([1; 32]), good_png()),
            (Hash([2; 32]), b"GIF89a".to_vec()),
        ]);
        publish_assets(&b, 0, &[1, 2], &files, &blobs);
        assert!(b.page_partial(0), "asset 2 does not draw");
        // The page places asset 1 alone now (asset 2 deleted on the tablet, or its layer hidden).
        publish_assets(&b, 0, &[1], &files, &blobs);
        assert_eq!(published(&b, 0), vec![1]);
        assert!(
            !b.page_partial(0),
            "the undrawable image is no longer placed"
        );
        // Asset 2's blob missing, then arriving: the next publish draws it.
        blobs.remove(&Hash([2; 32]));
        publish_assets(&b, 0, &[1, 2], &files, &blobs);
        assert!(b.page_partial(0), "asset 2's blob is missing");
        blobs.insert(Hash([2; 32]), good_png());
        publish_assets(&b, 0, &[1, 2], &files, &blobs);
        assert_eq!(published(&b, 0), vec![1, 2]);
        assert!(!b.page_partial(0), "every image draws");
    }

    #[test]
    fn a_partial_page_stays_partial_while_its_job_runs_again() {
        // G58: the page's job runs again (a zoom past the retessellation step, a layer shown) and
        // publishes what is ready before each decode. An image left out is still left out then, so
        // the page stays partial, and only the job's final publish says it is whole: the
        // "incomplete" chip does not blink off while the image decodes again.
        let link = pdf_link(2);
        let b = backend(&link);
        let files = vec![asset_row(1), asset_row(2), asset_row(3)];
        let mut blobs = HashMap::from([
            (Hash([1; 32]), good_png()),
            (Hash([2; 32]), b"GIF89a".to_vec()),
            (Hash([3; 32]), good_png()),
        ]);
        publish_assets(&b, 0, &[1, 2], &files, &blobs);
        assert!(b.page_partial(0), "asset 2 does not draw");
        // Asset 1 is kept and asset 2 decoded again.
        let seen = publish_assets_decoded(&b, 0, &[1, 2], &files, &blobs, decode_asset);
        assert_eq!(
            seen,
            vec![true],
            "asset 2 is still left out while it decodes"
        );
        assert!(b.page_partial(0));
        blobs.insert(Hash([2; 32]), good_png());
        let seen = publish_assets_decoded(&b, 0, &[1, 2], &files, &blobs, decode_asset);
        assert_eq!(seen, vec![true], "partial until the final publish");
        assert_eq!(published(&b, 0), vec![1, 2]);
        assert!(!b.page_partial(0), "every image draws");
        // The same for an image past the page's budget, which marks the page partial too. A whole
        // page stays whole while its job runs (positive control: the first `false`).
        let too_large = |_: &[u8], _: u64| DecodedAsset::TooLarge {
            width: 9000,
            height: 9000,
        };
        let seen = publish_assets_decoded(&b, 0, &[1, 2, 3], &files, &blobs, too_large);
        assert_eq!(seen, vec![false], "the page was whole");
        assert!(b.page_partial(0), "asset 3 is past the budget");
        let seen = publish_assets_decoded(&b, 0, &[1, 2, 3], &files, &blobs, too_large);
        assert_eq!(
            seen,
            vec![true],
            "asset 3 is still left out while it decodes"
        );
        let seen = publish_assets_decoded(&b, 0, &[1, 2, 3], &files, &blobs, decode_asset);
        assert_eq!(seen, vec![true], "partial until the final publish");
        assert_eq!(published(&b, 0), vec![1, 2, 3]);
        assert!(!b.page_partial(0), "every image draws");
        assert!(!b.page_partial(1), "only page 0");
    }

    #[test]
    fn images_decode_on_an_app_core_pool_and_shutdown_is_clean_with_a_decode_in_flight() {
        // The ink job decodes on core.interactive (canvas_backend's start_ink spawns ink_job
        // there); nothing else decodes canvas images. A big decode still running while the core
        // shuts down neither blocks the shutdown nor fails: its thread is the pool's and it
        // touches nothing the shutdown tears down.
        let (_root, core) = start_core();
        let big = gpu_pins::png_rgb(4096, 4096, [10, 20, 30]);
        let (started_tx, started_rx) = crossbeam_channel::bounded(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        core.interactive.spawn(move || {
            let thread = std::thread::current().name().map(str::to_owned);
            started_tx.send(()).unwrap();
            let decoded = decode_asset(&big, PAGE_IMAGE_PIXELS);
            let ok = matches!(&decoded, DecodedAsset::Image(i) if i.width == 4096 && i.data.len() == 4096 * 4096 * 4);
            done_tx.send((thread, ok)).unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let t = Instant::now();
        core.shutdown(Duration::from_millis(500));
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "shutdown returned in {:?}",
            t.elapsed()
        );
        drop(core);
        let (thread, ok) = done_rx.recv_timeout(Duration::from_secs(120)).unwrap();
        assert!(
            thread.as_deref().is_some_and(|n| n.starts_with("pl-ui-")),
            "decoded on {thread:?}"
        );
        assert!(ok, "the decode finished cleanly after the shutdown");
    }

    #[test]
    fn the_cpp_canvas_tests_name_the_seam_documents() {
        let ids = |seed: u64, notebooks: u32, pdfs: u32, epubs: u32| {
            let shape = LibraryShape {
                notebooks,
                pdfs,
                epubs,
                folders: 0,
            };
            // install_library builds the library of the seed without the image bit.
            let docs = pl_format::fixtures::library(
                seed & !crate::app_core::seams::WITH_IMAGES,
                &shape,
                &|kind, _seed, pages| match kind {
                    PayloadKind::Pdf => {
                        crate::app_core::seams::synthetic_pdf(pages, 612.0, 792.0, true, true)
                    }
                    PayloadKind::EpubPdf => {
                        crate::app_core::seams::synthetic_pdf(pages, 445.0, 594.0, true, false)
                    }
                    PayloadKind::Epub => Vec::new(),
                },
            );
            let has = |d: &pl_format::fixtures::FixtureDoc, ext: &str| {
                d.files.iter().any(|(n, _)| n.ends_with(ext))
            };
            let find = |f: &dyn Fn(&pl_format::fixtures::FixtureDoc) -> bool| {
                docs.iter().find(|d| f(d)).map(|d| d.id.0.to_string())
            };
            (
                find(&|d| has(d, ".rm") && !has(d, ".pdf")),
                find(&|d| has(d, ".pdf") && !has(d, ".epub")),
                find(&|d| has(d, ".epub")),
            )
        };
        let (notebook_5, _, _) = ids(5, 1, 0, 0);
        let (notebook_9, pdf_9, _) = ids(9, 1, 1, 0);
        // tst_canvas_gpu adds an EPUB (a 445 x 594 pt PDF beside the 612 x 792 one, review I2)
        // and the image document (the seed bit, review round 4); the others keep their ids.
        let (notebook_9e, pdf_9e, epub_9) = ids(9 | crate::app_core::seams::WITH_IMAGES, 1, 1, 1);
        assert_eq!(
            (
                notebook_5.as_deref(),
                notebook_9.as_deref(),
                pdf_9.as_deref(),
                notebook_9e.as_deref(),
                pdf_9e.as_deref(),
                epub_9.as_deref()
            ),
            (
                Some(SEAM_NOTEBOOK_5),
                Some(SEAM_NOTEBOOK_9),
                Some(SEAM_PDF_9),
                Some(SEAM_NOTEBOOK_9),
                Some(SEAM_PDF_9),
                Some(SEAM_EPUB_9)
            )
        );
        assert_eq!(
            crate::app_core::seams::image_document()
                .unwrap()
                .id
                .0
                .to_string(),
            SEAM_IMAGES
        );
    }

    // --- typed text (E12) ---

    /// The typed-text document `tests/cpp/tst_textlayout.cpp` and `tests/cpp/tst_canvas_gpu.cpp`
    /// open: the one a seam library adds with [`crate::app_core::seams::WITH_TYPED_TEXT`]. C++
    /// cannot list the seam library, so the tests name it; this fails when the fixture generator
    /// changes it.
    const SEAM_TYPED_TEXT: &str = "270e9702-2c08-410e-8387-01bd078e2378";

    #[test]
    fn the_cpp_tests_name_the_typed_text_seam_document() {
        let doc = crate::app_core::seams::typed_text_document().unwrap();
        assert_eq!(doc.id.0.to_string(), SEAM_TYPED_TEXT);
        let pages: Vec<RmFile> = doc
            .files
            .iter()
            .filter(|(n, _)| n.ends_with(".rm"))
            .map(|(_, bytes)| RmFile::parse(bytes).unwrap())
            .collect();
        assert_eq!(pages.len(), 2);
        // Page 1: the typed-text fixture (its anchored group and checked checkbox); page 2 a
        // different text, so a test can tell the two layouts apart.
        let paragraphs = |f: &RmFile| f.scene().unwrap().text().map(|t| t.paragraphs.len());
        assert_eq!(paragraphs(&pages[0]), Some(10));
        assert_eq!(paragraphs(&pages[1]), Some(2));
        assert_eq!(ink_of_file(&pages[0]).anchored.len(), 1);
        // The seed bit the C++ tests set (`kWithTypedText`).
        assert_eq!(crate::app_core::seams::WITH_TYPED_TEXT, 1 << 62);
        for test in ["tst_textlayout.cpp", "tst_canvas_gpu.cpp"] {
            let cpp = std::fs::read_to_string(format!(
                "{}/../../tests/cpp/{test}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            assert!(
                cpp.contains(&format!("\"{SEAM_TYPED_TEXT}\"")),
                "{test} names the document"
            );
            assert!(cpp.contains("kWithTypedText = "), "{test}");
            assert!(cpp.contains(") << 62;"), "{test}: the seed bit");
        }
    }

    fn ink_of_file(file: &RmFile) -> PageInk {
        let scene = file.scene().unwrap();
        pl_render::ink::tessellate_page(&scene, &pl_render::pens::PenRegistry::builtin(), 0.25, 1)
    }

    /// The typed-text fixture's file (the scene borrows it).
    fn typed_file(seed: u64) -> RmFile {
        RmFile::parse(&pl_format::fixtures::typed_text_page(seed)).unwrap()
    }

    /// The fixture's text block, as the ink job builds it.
    fn typed_block(file: &RmFile) -> Arc<Block> {
        let scene = file.scene().unwrap();
        text_frame(&scene, &ink_of_file(file)).expect("a page with typed text has a block")
    }

    fn text_frame_of(page: u32, block: Arc<Block>) -> InkFrame {
        let mut f = frame(page, page_ink(Vec::new()), Vec::new());
        f.text = Some(block);
        f.text_stamp = TEXT_STAMP.fetch_add(1, Ordering::AcqRel) + 1;
        f
    }

    fn anchor_group(counter: u64, origin_x: f32) -> pl_render::ink::AnchoredGroup {
        pl_render::ink::AnchoredGroup {
            anchor_char: pl_format::crdt::CrdtId { author: 0, counter },
            origin_x,
            mesh_range: 0..0,
        }
    }

    #[test]
    fn text_block_is_the_ink_jobs_block_and_follows_hide_text() {
        let link = pdf_link(3);
        let b = backend(&link);
        assert!(
            !b.text_block(0).present,
            "nothing until the ink job published"
        );
        let file = typed_file(3);
        let block = typed_block(&file);
        assert!(
            b.shared
                .publish(text_frame_of(1, Arc::clone(&block)), 0, None)
        );
        assert!(!b.text_block(0).present, "another page's frame");
        let desc = b.text_block(1);
        assert!(desc.present && !desc.hidden);
        assert_eq!(
            (desc.x, desc.y, desc.width, desc.content_hash),
            (block.x, block.y, block.width, block.content_hash)
        );
        assert_eq!(desc.paragraphs.len(), block.paragraphs.len());
        for (d, p) in desc.paragraphs.iter().zip(&block.paragraphs) {
            assert_eq!(
                (d.style, d.level, d.checked),
                (p.code as u8, p.level, p.checked)
            );
            let runs: Vec<(String, bool, bool)> = d
                .runs
                .iter()
                .map(|r| (r.text.clone(), r.bold, r.italic))
                .collect();
            assert!(runs == p.runs, "every run with its flags");
        }
        assert_eq!(desc.anchors.len(), 1);
        let (req, want) = (desc.anchors[0], block.anchors[0]);
        assert_eq!(
            (req.group, req.paragraph, req.offset, req.origin_x),
            (want.group, want.paragraph, want.offset, want.origin_x)
        );
        assert_eq!(
            (req.paragraph, req.origin_x),
            (4, -460.0),
            "the fixture's anchor"
        );
        // "Hide typed text" keeps the block (the anchored groups still need their positions).
        link.hidden.store(HIDE_TEXT, Ordering::Release);
        let hidden = b.text_block(1);
        assert!(hidden.present && hidden.hidden);
        assert_eq!(hidden.paragraphs.len(), desc.paragraphs.len());
        link.hidden.store(HIDE_TEMPLATE, Ordering::Release);
        assert!(!b.text_block(1).hidden, "another hidden bit");
    }

    #[test]
    fn text_find_hits_are_the_pages_typed_hits_unless_typed_text_is_hidden() {
        use pl_render::text::find::TextHit;

        // E13 draws E10's typed-text hits of the shown document page.
        let link = pdf_link(3);
        let b = backend(&link);
        assert!(b.text_find_hits(1).is_empty(), "no find");
        let hit = |paragraph, start, len| TextHit {
            paragraph,
            start,
            len,
        };
        link.text_hits.store(Arc::new(HashMap::from([
            (1, vec![hit(2, 1, 4), hit(9, 0, 3)]),
            (2, vec![hit(0, 5, 1)]),
        ])));
        let of = |page| -> Vec<(u32, u32, u32)> {
            b.text_find_hits(page)
                .iter()
                .map(|h| (h.paragraph, h.start, h.len))
                .collect()
        };
        assert_eq!(of(1), vec![(2, 1, 4), (9, 0, 3)], "in E10's order");
        assert_eq!(of(2), vec![(0, 5, 1)]);
        assert!(of(0).is_empty(), "a page without hits");
        // Hidden typed text shows no highlights; another hidden bit changes nothing.
        link.hidden.store(HIDE_TEXT, Ordering::Release);
        assert!(of(1).is_empty());
        link.hidden
            .store(HIDE_TEMPLATE | HIDE_HIGHLIGHTS, Ordering::Release);
        assert_eq!(of(1).len(), 2);
        // Closing the find empties the map.
        link.text_hits.store(Arc::default());
        assert!(of(1).is_empty());
        // A canvas without a session has none.
        let (cpu, meshes) = caches();
        assert!(
            CanvasBackend::new(None, cpu, meshes)
                .text_find_hits(1)
                .is_empty()
        );
    }

    #[test]
    fn text_stamps_change_only_with_the_block_or_the_hidden_bit() {
        let link = pdf_link(3);
        let b = backend(&link);
        assert_eq!(b.text_stamp(0), 0, "no frame");
        let file = typed_file(3);
        let block = typed_block(&file);
        let (text, stamp) = stamped(&b.shared, 1, Some(Arc::clone(&block)));
        assert!(stamp != 0);
        let mut f = frame(1, page_ink(Vec::new()), Vec::new());
        (f.text, f.text_stamp) = (text, stamp);
        assert!(b.shared.publish(f, 0, None));
        let first = b.text_stamp(1);
        assert!(first != 0);
        assert_eq!(b.text_stamp(0), 0, "another page");
        // A later job of the page that built an equal block (a zoom, a layer toggle) keeps it.
        let (again, same) = stamped(&b.shared, 1, Some(Arc::new((*block).clone())));
        assert_eq!(same, stamp);
        assert!(
            Arc::ptr_eq(again.as_ref().unwrap(), &block),
            "the kept block"
        );
        // The hidden bit is part of the stamp; another bit is not.
        link.hidden.store(HIDE_TEXT, Ordering::Release);
        assert_eq!(b.text_stamp(1), first | 1);
        link.hidden.store(HIDE_TEMPLATE, Ordering::Release);
        assert_eq!(b.text_stamp(1), first);
        // Changed text: a new stamp; another page or no block: none kept.
        let edited = typed_block(&typed_file(3));
        let mut other = (*edited).clone();
        other.paragraphs[0].runs[0].0.push('!');
        let (_, changed) = stamped(&b.shared, 1, Some(Arc::new(other)));
        assert!(changed != stamp && changed != 0);
        let (_, elsewhere) = stamped(&b.shared, 2, Some(edited));
        assert!(elsewhere != stamp);
        assert!(matches!(stamped(&b.shared, 1, None), (None, 0)));
        // A page without a block has no stamp.
        assert!(b.shared.publish(InkFrame::empty(1), 0, None));
        assert_eq!(b.text_stamp(1), 0);
    }

    #[test]
    fn text_frames_cover_text_pages_and_pages_of_anchors_only() {
        let file = typed_file(3);
        let scene = file.scene().unwrap();
        let mut ink = page_ink(Vec::new());
        assert!(text_frame(&scene, &ink).is_some(), "typed text alone");
        // A page with neither typed text nor anchored groups has no block.
        let pen = RmFile::parse(&pl_format::fixtures::pen_page(3, 15, 2, 8)).unwrap();
        let pen_scene = pen.scene().unwrap();
        assert!(pen_scene.text().is_none());
        assert!(text_frame(&pen_scene, &ink).is_none());
        // Groups hanging off text the page does not have: requests only, each not found.
        ink.anchored = vec![anchor_group(5, -460.0), anchor_group(6, 12.0)];
        let block = text_frame(&pen_scene, &ink).expect("anchored groups alone");
        assert!(block.paragraphs.is_empty() && !block.truncated);
        let reqs: Vec<(u32, u32, f32)> = block
            .anchors
            .iter()
            .map(|a| (a.group, a.paragraph, a.origin_x))
            .collect();
        assert_eq!(
            reqs,
            [(0, ANCHOR_NOT_FOUND, -460.0), (1, ANCHOR_NOT_FOUND, 12.0)]
        );
        // Requests stop at MAX_ANCHOR_REQUESTS here too (review R2-M4).
        ink.anchored = vec![anchor_group(5, 1.0); MAX_ANCHOR_REQUESTS + 2];
        let block = text_frame(&pen_scene, &ink).expect("anchored groups alone");
        assert_eq!(block.anchors.len(), MAX_ANCHOR_REQUESTS);
    }

    #[test]
    fn set_text_lines_stores_export_lines_and_trusted_anchor_offsets() {
        let link = pdf_link(8);
        let mut b = backend(&link);
        let file = typed_file(3);
        let mut block = (*typed_block(&file)).clone();
        // A group the text does not have, a third, and one past the lookup limit.
        block.anchors.push(AnchorRequest {
            group: 1,
            paragraph: ANCHOR_NOT_FOUND,
            offset: 0,
            char_id: pl_format::crdt::CrdtId::ANCHOR_TOP,
            origin_x: 7.0,
        });
        block.anchors.push(AnchorRequest {
            group: 2,
            paragraph: 1,
            offset: 2,
            char_id: pl_format::crdt::CrdtId {
                author: 1,
                counter: 77,
            },
            origin_x: -3.5,
        });
        block.anchors.push(AnchorRequest {
            group: 3,
            paragraph: ANCHOR_UNRESOLVED,
            offset: 0,
            char_id: pl_format::crdt::CrdtId {
                author: 1,
                counter: 78,
            },
            origin_x: 21.0,
        });
        let block = Arc::new(block);
        // No frame for the page: nothing is stored.
        b.set_text_lines(4, Vec::new(), Vec::new());
        assert!(lock(&link.text_lines).is_empty());
        assert!(
            b.shared
                .publish(text_frame_of(4, Arc::clone(&block)), 0, None)
        );
        let line = |face: u8, text: &str, strike: bool| TextLineDesc {
            paragraph: 0,
            first_char: 0,
            char_count: u32::try_from(text.chars().count()).unwrap(),
            x: -468.0,
            baseline_y: 300.0,
            size_px: 64.0,
            face,
            text: text.to_owned(),
            strike,
        };
        let pos = |group: u32, x: f32, y: f32| AnchorPos { group, x, y };
        b.set_text_lines(
            4,
            vec![
                line(6, "Synthetic", false),
                line(5, "medium italic", false),
                line(0, "done", true),
            ],
            vec![
                // C++'s x is not trusted: the request's origin_x is stored.
                pos(0, 999.0, 1234.5),
                // A group whose character the text does not have keeps the fallback.
                pos(1, 7.0, 0.0),
                // A second answer for group 0 is ignored.
                pos(0, 0.0, 1.0),
                // A group past the lookup limit is stored where the screen puts it.
                pos(3, 21.0, 555.0),
                // One for no group is ignored.
                pos(9, 0.0, 1.0),
            ],
        );
        let stored = lock(&link.text_lines)
            .get(&4)
            .cloned()
            .expect("page 4 stored");
        let fonts: Vec<pl_render::vector::FontFace> = stored.0.iter().map(|l| l.font).collect();
        assert_eq!(
            fonts,
            [
                pl_render::vector::FontFace::SerifRegular,
                pl_render::vector::FontFace::PlexMediumItalic,
                pl_render::vector::FontFace::PlexRegular,
            ]
        );
        assert!(stored.0.iter().map(|l| l.text.as_str()).eq([
            "Synthetic",
            "medium italic",
            "done"
        ]));
        assert!(stored.0[2].strike && !stored.0[0].strike);
        assert_eq!(
            (stored.0[0].x, stored.0[0].baseline_y, stored.0[0].size_px),
            (-468.0, 300.0, 64.0)
        );
        assert_eq!(
            *stored.1,
            vec![
                AnchorOffset {
                    char_id: block.anchors[0].char_id,
                    x: -460.0,
                    y: 1234.5,
                },
                AnchorOffset {
                    char_id: block.anchors[3].char_id,
                    x: 21.0,
                    y: 0.0,
                },
            ]
        );
        // A non-finite top stores nothing; anchors arrive only for the requests there are.
        b.set_text_lines(
            4,
            Vec::new(),
            vec![pos(2, 0.0, f32::NAN), pos(0, 0.0, 10.0)],
        );
        let stored = lock(&link.text_lines).get(&4).cloned().unwrap();
        assert!(stored.0.is_empty());
        assert_eq!(stored.1.len(), 1);
        assert_eq!((stored.1[0].x, stored.1[0].y), (-460.0, 10.0));
        // Only the laid-out page and TEXT_WINDOW pages either side are kept.
        for page in [0, 1, 2, 3, 5, 6, 7] {
            assert!(
                b.shared
                    .publish(text_frame_of(page, Arc::clone(&block)), 0, None)
            );
            b.set_text_lines(page, vec![line(0, "x", false)], Vec::new());
        }
        let mut kept: Vec<u32> = lock(&link.text_lines).keys().copied().collect();
        kept.sort_unstable();
        assert_eq!(kept, [5, 6, 7], "page 7 laid out last: 5..=9 kept");
        // A page that loses its block (a newer version without typed text) drops its lines, so
        // export and thumbnails stop drawing them (review M2); the others stay.
        assert!(b.shared.publish(InkFrame::empty(6), 0, None));
        let mut kept: Vec<u32> = lock(&link.text_lines).keys().copied().collect();
        kept.sort_unstable();
        assert_eq!(kept, [5, 7]);
    }

    #[test]
    fn a_truncated_block_makes_the_page_partial() {
        let link = pdf_link(3);
        let b = backend(&link);
        let file = typed_file(3);
        let mut block = (*typed_block(&file)).clone();
        assert!(
            b.shared
                .publish(text_frame_of(1, Arc::new(block.clone())), 0, None)
        );
        assert!(!b.page_partial(1), "a whole block (positive control)");
        block.truncated = true;
        assert!(b.shared.publish(text_frame_of(1, Arc::new(block)), 0, None));
        assert!(b.page_partial(1));
        assert!(!b.page_partial(0), "another page");
    }

    #[test]
    fn lines_from_desc_bounds_the_lines_kept() {
        let many: Vec<TextLineDesc> = (0..MAX_TEXT_LINES + 3)
            .map(|_| TextLineDesc::default())
            .collect();
        let (lines, anchors) = lines_from_desc(many, Vec::new(), &[]);
        assert_eq!(lines.len(), MAX_TEXT_LINES);
        assert!(anchors.is_empty());
    }

    fn logs_of(f: impl FnOnce()) -> String {
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        String::from_utf8(lock(&capture.0).clone()).unwrap()
    }

    #[test]
    fn text_limits_are_logged_once_per_page_with_ids_and_counts_only() {
        let link = pdf_link(3);
        let b = backend(&link);
        let file = typed_file(3);
        let scene = file.scene().unwrap();
        let mut ink = page_ink(Vec::new());
        ink.anchored = vec![
            anchor_group(0xFFFF_FFFF_FFFE, -460.0),
            anchor_group(4242, 1.0),
        ];
        let block = text_frame(&scene, &ink).unwrap();
        let logged = logs_of(|| {
            log_text_limits(&b.shared, 1, &block, 2);
            log_text_limits(&b.shared, 1, &block, 2);
            log_text_limits(&b.shared, 2, &block, 2);
        });
        assert_eq!(logged.lines().count(), 2, "once per page: {logged}");
        assert!(logged.contains("missing=2"), "{logged}");
        assert!(logged.contains("first_counter=281474976710654"), "{logged}");
        // A cut block and groups past the lookup limit: one warning each, once per page and text.
        let mut cut = (*typed_block(&file)).clone();
        cut.truncated = true;
        let logged = logs_of(|| {
            for _ in 0..3 {
                log_text_limits(&b.shared, 3, &cut, MAX_ANCHORS + 1);
            }
        });
        assert_eq!(logged.lines().count(), 2, "{logged}");
        assert!(
            logged.contains("paragraphs=10") && logged.contains("groups=65537"),
            "{logged}"
        );
        for logged in [&logged] {
            for word in ["Synthetic", "notebook", "Plain", "task"] {
                assert!(!logged.contains(word), "no text in the log: {logged}");
            }
        }
        // A whole page whose anchors are all found logs nothing.
        let quiet = typed_block(&file);
        assert!(logs_of(|| log_text_limits(&b.shared, 0, &quiet, 1)).is_empty());
    }

    /// pl-render's export is the reference for typed text (controller ruling, E12 review I3 and
    /// M7): the screen lays a tab out as the face's .notdef glyph (as U+E000, which no bundled face
    /// maps) and a soft hyphen as Source Serif 4's hyphen or, in IBM Plex Sans, as U+200B, because
    /// pl-render draws them so. This pins pl-render's side with the bundled fonts: each pair of
    /// lines rasterises to the same pixels.
    #[test]
    fn the_export_draws_tabs_and_soft_hyphens_as_the_screen_lays_them_out() {
        use pl_render::export::{ExportPage, render_page_cpu};
        use pl_render::geom::{NOTE_H, NOTE_W, PageGeometry};
        use pl_render::vector::FontFace;
        let fonts = crate::app_core::fonts::font_set(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts"
        )));
        assert_eq!(fonts.files.len(), 10, "every typed-text face bundled");
        let pens = pl_render::pens::PenRegistry::builtin();
        let raster = |face: FontFace, text: &str| {
            let page = ExportPage {
                desc: PageDescriptor {
                    doc: DocKey(1),
                    page: PageId(uuid::Uuid::nil()),
                    number: 1,
                    geometry: PageGeometry::note(NOTE_W, NOTE_H),
                    rm: None,
                    template: None,
                    background: Background::None,
                },
                rm_bytes: None,
                template: None,
                text: vec![TextLine {
                    x: -400.0,
                    baseline_y: 200.0,
                    size_px: 64.0,
                    font: face,
                    text: text.to_owned(),
                    strike: false,
                }],
                hide_template: false,
                anchors: Vec::new(),
                images: Vec::new(),
            };
            render_page_cpu(&page, &pens, &fonts, None, 702)
                .unwrap()
                .data
        };
        let plex = [
            FontFace::PlexRegular,
            FontFace::PlexBold,
            FontFace::PlexItalic,
            FontFace::PlexBoldItalic,
            FontFace::PlexMedium,
            FontFace::PlexMediumItalic,
        ];
        let serif = [
            FontFace::SerifRegular,
            FontFace::SerifBold,
            FontFace::SerifItalic,
            FontFace::SerifBoldItalic,
        ];
        for face in plex.iter().chain(&serif) {
            // No bundled face maps U+0009 (nor U+E000): pl-render draws its .notdef glyph, with
            // that glyph's advance, which is what the screen draws for both.
            assert!(
                raster(*face, "ab\tcd") == raster(*face, "ab\u{E000}cd"),
                "{face:?}: a tab is the face's .notdef"
            );
            assert!(
                raster(*face, "ab\tcd") != raster(*face, "ab cd"),
                "{face:?}: not a space (positive control)"
            );
            assert!(
                raster(*face, "ab\tcd") != raster(*face, "abcd"),
                "{face:?}: positive control"
            );
        }
        for face in plex {
            assert!(
                raster(face, "ab\u{AD}cd") == raster(face, "ab\u{200B}cd"),
                "{face:?}: a soft hyphen is zero-width and empty"
            );
            assert!(
                raster(face, "ab\u{AD}cd") == raster(face, "abcd"),
                "{face:?}"
            );
        }
        for face in serif {
            assert!(
                raster(face, "ab\u{AD}cd") == raster(face, "ab-cd"),
                "{face:?}: a soft hyphen is the hyphen"
            );
            assert!(
                raster(face, "ab\u{AD}cd") != raster(face, "abcd"),
                "{face:?}"
            );
        }
    }

    /// The pages the C++ GPU tests draw on the GPU and compare with pl-render's CPU raster
    /// (`tests/cpp/tst_inkmaterial.cpp`: `a_dense_pencil_stroke_matches_pl_render`,
    /// `an_eraser_layer_matches_pl_render`; review I1 and I6). C++ cannot call pl-render, so this
    /// test writes what both sides need into a marked block of that file: pl-render's meshes for the
    /// page (`tessellate_page`) and the CPU raster's colour at chosen points (`render_page_cpu`, one
    /// pixel per page unit), with what each point must show checked here first. It fails when
    /// pl-render's output changes; `PAPERLINE_UPDATE_PINS=1` writes the new block.
    mod gpu_pins {
        use super::*;
        use pl_format::crdt::{CrdtId, Lww};
        use pl_format::rm::blocks::{
            BlockView, GroupItem, ItemEnvelope, Line, LineItem, Point, SceneTreeOp, TreeNode,
            encode_block,
        };
        use pl_render::export::{AnchorOffset, ExportPage, RgbaImage, render_page_cpu};
        use pl_render::geom::{NOTE_H, NOTE_W};
        use pl_render::ink::tessellate_page;
        use pl_render::pens::PenRegistry;
        use pl_render::vector::FontSet;
        use std::fmt::Write as _;

        const NULL: CrdtId = CrdtId {
            author: 0,
            counter: 0,
        };
        const LAYER_1: CrdtId = CrdtId {
            author: 0,
            counter: 11,
        };
        const MECHANICAL_PENCIL: u32 = 13;
        const HIGHLIGHTER: u32 = 18;
        const ERASER: u32 = 6;
        /// The image asset's colour (an 8 x 8 opaque PNG).
        const IMAGE_RGB: [u8; 3] = [40, 120, 200];
        /// The anchored group: its stored x origin and where the layout put its line.
        const ORIGIN_X: f32 = -100.0;
        const ANCHOR_Y: f32 = 500.0;
        const BEGIN: &str = "// --- BEGIN PINNED pl-render rasters ---";
        const END: &str = "// --- END PINNED pl-render rasters ---";

        fn id(counter: u64) -> CrdtId {
            CrdtId { author: 1, counter }
        }

        fn line(tool: u32, color: u32, width: u16, points: &[[f32; 2]]) -> Line {
            Line {
                tool,
                color,
                thickness_scale: 2.0,
                starting_length: 0.0,
                points: points
                    .iter()
                    .map(|&[x, y]| Point {
                        x,
                        y,
                        speed: 10,
                        width,
                        direction: 0,
                        pressure: 128,
                    })
                    .collect(),
                argb: None,
                move_id: None,
            }
        }

        /// Points every `step` units from `a` to `b` (both included).
        fn walk(a: [f32; 2], b: [f32; 2], step: f32) -> Vec<[f32; 2]> {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let n = ((dx.hypot(dy) / step).ceil() as usize).max(1);
            (0..=n)
                .map(|k| {
                    let t = k as f32 / n as f32;
                    [a[0] + dx * t, a[1] + dy * t]
                })
                .collect()
        }

        fn line_block(parent: CrdtId, item: CrdtId, left: CrdtId, value: Line) -> Vec<u8> {
            let view = BlockView::Line(LineItem {
                envelope: ItemEnvelope {
                    parent,
                    id: item,
                    left,
                    right: NULL,
                    deleted_length: 0,
                },
                line: Some(value),
            });
            encode_block(&view, 0x05, 2, 2).unwrap()
        }

        /// A file of `blocks` (each a whole block, header included).
        fn file(blocks: &[Vec<u8>]) -> Vec<u8> {
            let mut out = pl_format::rm::file::HEADER.to_vec();
            for b in blocks {
                out.extend_from_slice(b);
            }
            out
        }

        /// `fixture` with its blocks re-encoded: the lines of layer 1 replaced by `lines` in order,
        /// `tree` and `nodes` added after the last tree op and tree node, `items` at the end.
        fn rebuild(
            fixture: &[u8],
            mut lines: Vec<Line>,
            tree: Vec<Vec<u8>>,
            nodes: Vec<Vec<u8>>,
            items: Vec<Vec<u8>>,
        ) -> (Vec<u8>, Vec<CrdtId>) {
            let rm = RmFile::parse(fixture).unwrap();
            lines.reverse();
            let mut blocks = Vec::new();
            let mut ids = Vec::new();
            let (mut last_tree, mut last_node) = (0, 0);
            for b in rm.blocks() {
                let h = b.header();
                if let Some(BlockView::Line(item)) = b.view()
                    && item.envelope.parent == LAYER_1
                    && item.line.is_some()
                    && let Some(value) = lines.pop()
                {
                    ids.push(item.envelope.id);
                    blocks.push(line_block(
                        LAYER_1,
                        item.envelope.id,
                        item.envelope.left,
                        value,
                    ));
                    continue;
                }
                let mut whole = h.len.to_le_bytes().to_vec();
                whole.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
                whole.extend_from_slice(b.raw());
                blocks.push(whole);
                match h.kind {
                    0x01 => last_tree = blocks.len(),
                    0x02 => last_node = blocks.len(),
                    _ => {}
                }
            }
            assert!(
                lines.is_empty(),
                "the fixture has fewer lines than replacements"
            );
            for (i, n) in nodes.into_iter().enumerate() {
                blocks.insert(last_node + i, n);
            }
            for (i, t) in tree.into_iter().enumerate() {
                blocks.insert(last_tree + i, t);
            }
            blocks.extend(items);
            (file(&blocks), ids)
        }

        /// An opaque RGB PNG of `w × h` in one colour (stored deflate blocks).
        pub(super) fn png_rgb(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
            png_solid(w, h, rgb)
        }

        fn png_solid(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
            crate::app_core::seams::synthetic_png(w, h, |_, _| rgb)
        }

        fn note_page(
            rm: Vec<u8>,
            anchors: Vec<AnchorOffset>,
            images: Vec<([u8; 16], Arc<[u8]>)>,
        ) -> ExportPage {
            ExportPage {
                desc: PageDescriptor {
                    doc: DocKey(1),
                    page: PageId(uuid::Uuid::nil()),
                    number: 1,
                    geometry: PageGeometry::note(NOTE_W, NOTE_H),
                    rm: None,
                    template: None,
                    background: Background::None,
                },
                rm_bytes: Some(Arc::from(rm)),
                template: None,
                text: Vec::new(),
                hide_template: false,
                anchors,
                images,
            }
        }

        /// pl-render's CPU raster at one pixel per page unit.
        fn raster(page: &ExportPage) -> RgbaImage {
            let fonts = FontSet { files: Vec::new() };
            render_page_cpu(page, &PenRegistry::builtin(), &fonts, None, NOTE_W as u32).unwrap()
        }

        /// The raster's colour at page point `p` (a pixel centre).
        fn at(img: &RgbaImage, p: [f32; 2]) -> [u8; 3] {
            let i = (p[0] + NOTE_W / 2.0).floor() as usize;
            let j = p[1].floor() as usize;
            let k = (j * img.width as usize + i) * 4;
            [img.data[k], img.data[k + 1], img.data[k + 2]]
        }

        fn ink_of(rm: &[u8]) -> PageInk {
            let rm = RmFile::parse(rm).unwrap();
            let scene = rm.scene().unwrap();
            tessellate_page(&scene, &PenRegistry::builtin(), INK_TOLERANCE_PX, 1)
        }

        /// The regions `tests/cpp/tst_canvas_gpu.cpp` samples on the image seam document (page
        /// units: x0, y0, x1, y1) and the colour each shows there.
        const IMAGE_REGIONS: [([f32; 4], [u8; 3]); 7] = [
            ([-290.0, 410.0, -10.0, 790.0], [220, 40, 40]), // kALeft
            ([10.0, 410.0, 290.0, 590.0], [40, 160, 40]),   // kARightAboveB
            ([110.0, 610.0, 290.0, 790.0], [40, 60, 220]),  // kBOverA
            ([310.0, 610.0, 490.0, 790.0], [40, 60, 220]),  // kBTopBesideA
            ([110.0, 810.0, 490.0, 990.0], [230, 200, 30]), // kBBottom
            ([-490.0, 1210.0, -360.0, 1390.0], [220, 40, 40]), // kA2Left
            ([-340.0, 1210.0, -210.0, 1390.0], [40, 160, 40]), // kA2Right
        ];
        /// Beside image A (kLeftOfA, kAboveA): neither of A's colours.
        const BESIDE_A: [[f32; 4]; 2] = [
            [-360.0, 410.0, -320.0, 790.0],
            [-290.0, 340.0, 290.0, 380.0],
        ];

        /// How many points of a 5 × 5 grid over `region` show `rgb` (within 12 per channel).
        fn grid_matches(img: &RgbaImage, region: [f32; 4], rgb: [u8; 3]) -> usize {
            let mut matching = 0;
            for i in 0..5_u8 {
                for j in 0..5_u8 {
                    let p = [
                        region[0] + (region[2] - region[0]) * f32::from(i) / 4.0,
                        region[1] + (region[3] - region[1]) * f32::from(j) / 4.0,
                    ];
                    let c = at(img, p);
                    if c.iter().zip(rgb).all(|(&x, y)| x.abs_diff(y) <= 12) {
                        matching += 1;
                    }
                }
            }
            matching
        }

        #[test]
        fn the_image_seam_document_draws_what_the_canvas_test_expects() {
            // Review round 4: the document tst_canvas_gpu draws. Its page places A, B and A again
            // in that z-order, each asset is a file pl-logic's lookup finds and pl-render decodes,
            // and pl-render's raster shows at the test's regions the colours the test expects of
            // the GPU (B over A where they overlap).
            let doc = crate::app_core::seams::image_document().unwrap();
            let rm = doc
                .files
                .iter()
                .find(|(n, _)| n.ends_with(".rm"))
                .unwrap()
                .1
                .clone();
            let ink = ink_of(&rm);
            let quads: Vec<[[f32; 2]; 4]> = ink.images.iter().map(|p| p.quad).collect();
            assert_eq!(
                quads,
                vec![
                    [
                        [-300.0, 400.0],
                        [300.0, 400.0],
                        [300.0, 800.0],
                        [-300.0, 800.0]
                    ],
                    [
                        [100.0, 600.0],
                        [500.0, 600.0],
                        [500.0, 1000.0],
                        [100.0, 1000.0]
                    ],
                    [
                        [-500.0, 1200.0],
                        [-200.0, 1200.0],
                        [-200.0, 1400.0],
                        [-500.0, 1400.0]
                    ],
                ]
            );
            let (a, b) = (ink.images[0].asset, ink.images[1].asset);
            assert_ne!(a, b);
            assert_eq!(ink.images[2].asset, a, "A placed twice");
            let meshes = u32::try_from(ink.meshes.len()).unwrap();
            let before: Vec<u32> = ink.images.iter().map(|p| p.before_mesh).collect();
            assert!(
                before[0] > 0 && before[0] < meshes && before[1..] == [meshes, meshes],
                "A between the strokes, B and A again above them: {before:?} of {meshes}"
            );
            let rows: Vec<pl_store::catalogue::FileRow> = doc
                .files
                .iter()
                .map(|(name, bytes)| pl_store::catalogue::FileRow {
                    name: name.clone(),
                    hash: Hash::of(bytes),
                    size: bytes.len() as u64,
                    cached: true,
                })
                .collect();
            let bytes_of = |asset: &[u8; 16]| -> Arc<[u8]> {
                let row = asset_file(&rows, asset).expect("the asset's file");
                let (_, bytes) = doc.files.iter().find(|(n, _)| *n == row.name).unwrap();
                match decode_asset(bytes, PAGE_IMAGE_PIXELS) {
                    DecodedAsset::Image(image) => assert_eq!((image.width, image.height), (64, 64)),
                    _ => panic!("the asset decodes"),
                }
                Arc::from(bytes.as_slice())
            };
            let images = vec![(a, bytes_of(&a)), (b, bytes_of(&b))];
            let img = raster(&note_page(rm, Vec::new(), images));
            for (region, rgb) in IMAGE_REGIONS {
                let n = grid_matches(&img, region, rgb);
                assert!(n >= 20, "{region:?}: {n} of 25 show {rgb:?}");
            }
            for region in BESIDE_A {
                assert_eq!(grid_matches(&img, region, IMAGE_REGIONS[0].1), 0);
                assert_eq!(grid_matches(&img, region, IMAGE_REGIONS[1].1), 0);
            }
        }

        fn hex(bytes: &[u8]) -> String {
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        }

        /// `hex` as adjacent C++ string literals of 64 characters, one per line.
        fn literal(hex: &str, indent: &str) -> String {
            if hex.is_empty() {
                return "\"\"".to_owned();
            }
            hex.as_bytes()
                .chunks(64)
                .map(|c| format!("\"{}\"", std::str::from_utf8(c).unwrap()))
                .collect::<Vec<_>>()
                .join(&format!("\n{indent}"))
        }

        fn f(v: f32) -> String {
            let s = format!("{v:?}");
            format!("{s}F")
        }

        /// A mesh in the C++ form: capsule quads as one 32-byte record per segment (p0, p1, r0,
        /// r1, rgba, the corner word without its corner index), anything else as raw vertices and
        /// indices.
        fn mesh_entry(ink: &PageInk, i: usize) -> String {
            let m = &ink.meshes[i];
            let anchor = ink
                .anchored
                .iter()
                .position(|g| g.mesh_range.contains(&(i as u32)))
                .map_or(-1, |g| g as i32);
            let quads = m.vertices.len().is_multiple_of(4)
                && m.indices.len() == m.vertices.len() / 4 * 6
                && m.vertices
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .enumerate()
                    .all(|(q, v)| {
                        let b = (q * 4) as u16;
                        m.indices[q * 6..q * 6 + 6] == [b, b + 1, b + 2, b + 2, b + 1, b + 3]
                            && (0..4).all(|c| {
                                v[c].corner & 0xFF == c as u32
                                    && v[c].p0 == v[0].p0
                                    && v[c].p1 == v[0].p1
                                    && v[c].rgba == v[0].rgba
                                    && v[c].corner >> 8 == v[0].corner >> 8
                            })
                    });
            let mut data = Vec::new();
            let mut indices = Vec::new();
            if quads {
                for v in m.vertices.as_chunks::<4>().0.iter().map(|q| q[0]) {
                    for x in [v.p0[0], v.p0[1], v.p1[0], v.p1[1], v.r0, v.r1] {
                        data.extend_from_slice(&x.to_le_bytes());
                    }
                    data.extend_from_slice(&v.rgba.to_le_bytes());
                    data.extend_from_slice(&(v.corner & !0xFF).to_le_bytes());
                }
            } else {
                for v in &m.vertices {
                    for x in [v.p0[0], v.p0[1], v.p1[0], v.p1[1], v.r0, v.r1] {
                        data.extend_from_slice(&x.to_le_bytes());
                    }
                    data.extend_from_slice(&v.rgba.to_le_bytes());
                    data.extend_from_slice(&v.corner.to_le_bytes());
                }
                for x in &m.indices {
                    indices.extend_from_slice(&x.to_le_bytes());
                }
            }
            let starts: Vec<u8> = if needs_per_stroke(m) {
                stroke_starts(&m.vertices)
                    .iter()
                    .flat_map(|s| s.to_le_bytes())
                    .collect()
            } else {
                Vec::new()
            };
            let ind = "     ";
            format!(
                "    {{{}, {}, {}, {}, {},\n     {},\n     {},\n     {}}},\n",
                m.class as u8,
                m.blend as u8,
                m.layer,
                anchor,
                if quads { m.vertices.len() / 4 } else { 0 },
                literal(&hex(&data), ind),
                literal(&hex(&indices), ind),
                literal(&hex(&starts), ind)
            )
        }

        struct Sample {
            p: [f32; 2],
            rgb: [u8; 3],
            tolerance: u8,
        }

        fn samples(name: &str, list: &[Sample]) -> String {
            let mut out = format!("const PinnedSample {name}[] = {{\n");
            for s in list {
                let _ = writeln!(
                    out,
                    "    {{{}, {}, 0x{:02X}{:02X}{:02X}, {}}},",
                    f(s.p[0]),
                    f(s.p[1]),
                    s.rgb[0],
                    s.rgb[1],
                    s.rgb[2],
                    s.tolerance
                );
            }
            out.push_str("};\n");
            out
        }

        fn grey_dark(c: [u8; 3]) -> bool {
            c.iter().all(|&v| (40..=150).contains(&v))
        }

        /// Page 1 (review I1): one dense mechanical-pencil zigzag, its points closer together than
        /// its radius, sampled on each leg's centreline just past each join.
        fn dense_pencil() -> String {
            let joins = [
                [-150.5_f32, 160.5],
                [-60.5, 250.5],
                [29.5, 160.5],
                [119.5, 250.5],
            ];
            let mut points = Vec::new();
            for leg in joins.windows(2) {
                let mut w = walk(leg[0], leg[1], 1.0);
                if !points.is_empty() {
                    w.remove(0);
                }
                points.extend(w);
            }
            let base = pl_format::fixtures::pen_page(7, MECHANICAL_PENCIL, 1, 2);
            let (rm, _) = rebuild(
                &base,
                vec![line(MECHANICAL_PENCIL, 0, 16, &points)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
            let ink = ink_of(&rm);
            assert_eq!(ink.meshes.len(), 1);
            let m = &ink.meshes[0];
            assert!(needs_per_stroke(m), "{:?} {:?}", m.class, m.blend);
            let r = m.vertices[0].r0;
            assert!(
                r > 1.5,
                "segments (1 unit) are shorter than the radius ({r})"
            );
            let img = raster(&note_page(rm, Vec::new(), Vec::new()));
            let mut list = Vec::new();
            for k in 1..3 {
                let j = joins[k];
                let next = joins[k + 1];
                let len = (next[0] - j[0]).hypot(next[1] - j[1]);
                let dir = [(next[0] - j[0]) / len, (next[1] - j[1]) / len];
                for d in [r, 2.0 * r, 20.0] {
                    let p = [
                        (j[0] + dir[0] * d).floor() + 0.5,
                        (j[1] + dir[1] * d).floor() + 0.5,
                    ];
                    let rgb = at(&img, p);
                    assert!(grey_dark(rgb), "fully covered pencil at {p:?}: {rgb:?}");
                    list.push(Sample {
                        p,
                        rgb,
                        tolerance: 25,
                    });
                }
            }
            let white = [0.5, 300.5];
            assert_eq!(at(&img, white), [255, 255, 255]);
            list.push(Sample {
                p: white,
                rgb: [255, 255, 255],
                tolerance: 6,
            });
            let mut out = String::from("const PinnedMesh kPencilMeshes[] = {\n");
            out.push_str(&mesh_entry(&ink, 0));
            out.push_str("};\n");
            out.push_str(&samples("kPencilSamples", &list));
            out
        }

        /// Page 2 (review I6): one layer of mechanical pencil, an image, a highlighter (multiply),
        /// an anchored group, an eraser crossing all of them, and pencil drawn after the eraser.
        fn eraser_layer() -> String {
            let pencil =
                |a: [f32; 2], b: [f32; 2]| line(MECHANICAL_PENCIL, 0, 16, &walk(a, b, 2.0));
            let group_node = id(1001);
            let char_id = id(1002);
            let ts = id(1003);
            let (highlighter, group_item, eraser, after) = (id(1010), id(1011), id(1012), id(1013));
            let tree = vec![
                encode_block(
                    &BlockView::SceneTree(SceneTreeOp {
                        tree_id: group_node,
                        node_id: NULL,
                        is_update: true,
                        parent_id: LAYER_1,
                    }),
                    0x01,
                    1,
                    1,
                )
                .unwrap(),
            ];
            let nodes = vec![
                encode_block(
                    &BlockView::TreeNode(TreeNode {
                        node_id: group_node,
                        label: Some(Lww {
                            ts,
                            value: String::new(),
                        }),
                        visible: Some(Lww {
                            ts: NULL,
                            value: true,
                        }),
                        anchor_id: Some(Lww { ts, value: char_id }),
                        anchor_type: Some(Lww { ts, value: 1 }),
                        anchor_threshold: Some(Lww { ts, value: 12.5 }),
                        anchor_origin_x: Some(Lww {
                            ts,
                            value: ORIGIN_X,
                        }),
                    }),
                    0x02,
                    1,
                    2,
                )
                .unwrap(),
            ];
            let base = pl_format::fixtures::image_page(11);
            // Layer 1 of the fixture: a line, the image (-300..300 x 400..800), a line.
            let first = pencil([-150.5, 340.5], [150.5, 340.5]);
            let second = pencil([-150.5, 380.5], [150.5, 580.5]);
            let probe = rebuild(
                &base,
                vec![first.clone(), second.clone()],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
            .1;
            let last = probe[1];
            let items = vec![
                line_block(
                    LAYER_1,
                    highlighter,
                    last,
                    line(
                        HIGHLIGHTER,
                        3,
                        40,
                        &walk([-180.5, 470.5], [180.5, 470.5], 4.0),
                    ),
                ),
                encode_block(
                    &BlockView::GroupItem(GroupItem {
                        envelope: ItemEnvelope {
                            parent: LAYER_1,
                            id: group_item,
                            left: highlighter,
                            right: NULL,
                            deleted_length: 0,
                        },
                        node: Some(group_node),
                    }),
                    0x04,
                    1,
                    1,
                )
                .unwrap(),
                // Relative to the anchor: drawn from (-150, 500) to (100, 500).
                line_block(
                    group_node,
                    id(1020),
                    NULL,
                    line(
                        MECHANICAL_PENCIL,
                        0,
                        16,
                        &walk([-50.5, 0.5], [200.5, 0.5], 2.0),
                    ),
                ),
                line_block(
                    LAYER_1,
                    eraser,
                    group_item,
                    line(ERASER, 0, 40, &walk([0.5, 320.5], [0.5, 600.5], 4.0)),
                ),
                line_block(
                    LAYER_1,
                    after,
                    eraser,
                    pencil([-150.5, 560.5], [150.5, 560.5]),
                ),
            ];
            let (rm, _) = rebuild(&base, vec![first, second], tree, nodes, items);
            let ink = ink_of(&rm);
            assert_eq!(ink.images.len(), 1, "the fixture's image");
            assert_eq!(ink.anchored.len(), 1, "the anchored group");
            assert!(
                ink.meshes.iter().any(|m| m.class == InkClass::Eraser),
                "an eraser mesh"
            );
            assert!(ink.meshes.iter().all(|m| m.layer == 0), "one layer");
            let png = png_solid(8, 8, IMAGE_RGB);
            let asset = ink.images[0].asset;
            let page = note_page(
                rm.clone(),
                vec![AnchorOffset {
                    char_id,
                    x: ORIGIN_X,
                    y: ANCHOR_Y,
                }],
                vec![(asset, Arc::from(png.clone()))],
            );
            let img = raster(&page);
            let mut list = Vec::new();
            let mut pin =
                |p: [f32; 2], tolerance: u8, check: &dyn Fn([u8; 3]) -> bool, what: &str| {
                    let rgb = at(&img, p);
                    assert!(check(rgb), "{what} at {p:?}: {rgb:?}");
                    list.push(Sample { p, rgb, tolerance });
                };
            let white = |c: [u8; 3]| c.iter().all(|&v| v >= 250);
            let image = |c: [u8; 3]| c.iter().zip(IMAGE_RGB).all(|(&a, b)| a.abs_diff(b) <= 3);
            pin([-100.5, 340.5], 25, &grey_dark, "pencil");
            pin([0.5, 340.5], 8, &white, "pencil under the eraser");
            pin([-150.5, 430.5], 8, &image, "the image");
            pin([0.5, 430.5], 8, &white, "the image under the eraser");
            pin(
                [-120.5, 470.5],
                12,
                &|c: [u8; 3]| c.iter().zip(IMAGE_RGB).all(|(&a, b)| a <= b) && !image(c),
                "highlighter over the image",
            );
            pin([0.5, 470.5], 8, &white, "highlighter under the eraser");
            pin(
                [-100.5, 500.5],
                25,
                &|c: [u8; 3]| c.iter().zip(IMAGE_RGB).all(|(&a, b)| a < b),
                "anchored pencil over the image",
            );
            pin([0.5, 500.5], 8, &white, "anchored pencil under the eraser");
            pin(
                [0.5, 560.5],
                25,
                &grey_dark,
                "pencil drawn after the eraser, over the paper it returned",
            );
            pin([-180.5, 620.5], 8, &image, "the image's lower part");
            let mut out = String::from("const PinnedMesh kLayerMeshes[] = {\n");
            for i in 0..ink.meshes.len() {
                out.push_str(&mesh_entry(&ink, i));
            }
            out.push_str("};\n");
            let p = &ink.images[0];
            let _ = writeln!(
                out,
                "const PinnedImage kLayerImage = {{{}, {}, {}, {}, {}, {}, {}}};",
                p.before_mesh,
                f(p.quad[0][0]),
                f(p.quad[0][1]),
                f(p.quad[1][0]),
                f(p.quad[1][1]),
                f(p.quad[2][0]),
                f(p.quad[2][1])
            );
            let _ = writeln!(
                out,
                "const char *const kLayerPng =\n    {};",
                literal(&hex(&png), "    ")
            );
            let _ = writeln!(
                out,
                "const float kLayerAnchor[2] = {{{}, {}}};",
                f(ORIGIN_X),
                f(ANCHOR_Y)
            );
            out.push_str(&samples("kLayerSamples", &list));
            out
        }

        #[test]
        fn the_cpp_gpu_tests_pin_pl_render_rasters() {
            let generated = format!(
                "// SPDX-License-Identifier: AGPL-3.0-or-later\n\
                 // Generated: `PAPERLINE_UPDATE_PINS=1 cargo nextest run -p pl_bridge gpu_pins` \
                 (crates/pl_bridge/src/canvas.rs, gpu_pins)\n\
                 // writes this file: pl-render's meshes (tessellate_page) and CPU raster colours \
                 (render_page_cpu, one pixel per\n\
                 // page unit) for two synthetic pages, included by tst_inkmaterial.cpp. Do not \
                 edit. The test fails when a mesh\n\
                 // or a sample point changes, or a sample colour moves by more than \
                 {SAMPLE_LEVELS} levels in a channel.\n\
                 // clang-format off\n{BEGIN}\n{}{}{END}\n// clang-format on\n",
                dense_pencil(),
                eraser_layer()
            );
            let path = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/cpp/tst_inkmaterial_pins.inc"
            );
            let stored = std::fs::read_to_string(path).unwrap_or_default();
            if let Err(why) = same_pins(&stored, &generated) {
                if std::env::var_os("PAPERLINE_UPDATE_PINS").is_some() {
                    std::fs::write(path, &generated).unwrap();
                    return;
                }
                panic!(
                    "{path} is not current ({why}): run with PAPERLINE_UPDATE_PINS=1 and rerun \
                     the GPU tests\n{generated}"
                );
            }
        }

        /// How far a stored sample colour may be from this host's, per channel: C9's measured noise
        /// of the CPU raster between hosts and compilers (pl-render tests/thumbs.rs `PIXEL_LEVELS`:
        /// shifting a page transform by libm/compiler-sized amounts moved no channel by more than 8).
        /// The GPU tests compare with their own, wider tolerances.
        const SAMPLE_LEVELS: u8 = 8;

        /// A sample line `{x, y, 0xRRGGBB, tolerance},`: its text without the colour, and the colour.
        fn sample(line: &str) -> Option<(String, [u8; 3])> {
            let t = line.trim();
            let inner = t.strip_prefix('{')?.strip_suffix("},")?;
            let fields: Vec<&str> = inner.split(", ").collect();
            let [x, y, rgb, tolerance] = fields.as_slice() else {
                return None;
            };
            let hex = rgb.strip_prefix("0x")?;
            if hex.len() != 6 {
                return None;
            }
            let v = u32::from_str_radix(hex, 16).ok()?;
            let rgb = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
            Some((format!("{x}, {y}, {tolerance}"), rgb))
        }

        /// The stored pins against the generated ones: every line equal, except that a sample's
        /// colour may differ by up to [`SAMPLE_LEVELS`] per channel.
        fn same_pins(stored: &str, generated: &str) -> Result<(), String> {
            let (a, b): (Vec<&str>, Vec<&str>) =
                (stored.lines().collect(), generated.lines().collect());
            if a.len() != b.len() {
                return Err(format!("{} lines, {} expected", a.len(), b.len()));
            }
            for (n, (s, g)) in a.iter().zip(&b).enumerate() {
                if s == g {
                    continue;
                }
                match (sample(s), sample(g)) {
                    (Some((sk, sc)), Some((gk, gc)))
                        if sk == gk
                            && sc
                                .iter()
                                .zip(gc)
                                .all(|(&p, q)| p.abs_diff(q) <= SAMPLE_LEVELS) => {}
                    _ => return Err(format!("line {}: {s:?}, generated {g:?}", n + 1)),
                }
            }
            Ok(())
        }

        #[test]
        fn pins_hold_within_the_sample_tolerance_and_nowhere_else() {
            let base = "const X[] = {\n    {1.5F, 2.5F, 0x808080, 25},\n};";
            assert!(same_pins(base, base).is_ok());
            let near = base.replace("0x808080", "0x888078");
            assert!(same_pins(&near, base).is_ok(), "8 levels either way");
            let far = base.replace("0x808080", "0x898080");
            assert!(same_pins(&far, base).is_err(), "9 levels");
            let moved = base.replace("1.5F", "2.5F");
            assert!(same_pins(&moved, base).is_err(), "a sample point");
            let mesh = "    \"00ff\"";
            assert!(
                same_pins(mesh, "    \"00fe\"").is_err(),
                "mesh data is exact"
            );
            assert!(same_pins("", base).is_err());
        }
    }
}
