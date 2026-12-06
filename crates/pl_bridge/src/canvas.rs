// SPDX-License-Identifier: AGPL-3.0-or-later
//! `CanvasBackend`: the C++-facing half of `PageCanvas` (contract C7 + CR-E1-7). Called from the
//! GUI thread (viewport, hit tests) and from the render thread inside `updatePaintNode` while the
//! GUI thread is blocked (`take_*`, mesh slices); never both at once.
//!
//! Task E1 declares the final bridge with an inert backend: every query returns an empty value and
//! the `take_*` calls return empty vectors. Task E11 fills it (E12: `text_block`, `set_text_lines`).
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

/// The canvas side of one session (Task E11 gives it state).
struct CanvasBackend;

/// The pixels of one tile, handed to C++ for upload.
struct TileBuf(Vec<u8>);

fn canvas_backend_for(_session_id: u64) -> Box<CanvasBackend> {
    Box::new(CanvasBackend)
}

fn tile_buf_pixels(buf: &TileBuf) -> &[u8] {
    &buf.0
}

impl CanvasBackend {
    #[allow(clippy::too_many_arguments)]
    fn set_viewport(
        &mut self,
        _page: u32,
        _x: f32,
        _y: f32,
        _w: f32,
        _h: f32,
        _zoom: f32,
        _dpr: f32,
        _settled: bool,
    ) {
    }
    fn take_tiles(&mut self, _max: u32) -> Vec<ReadyTile> {
        Vec::new()
    }
    fn take_tile_buffer(&mut self, _handle: u64) -> Box<TileBuf> {
        Box::new(TileBuf(Vec::new()))
    }
    fn take_ink(&mut self) -> Vec<InkMeshRef> {
        Vec::new()
    }
    fn mesh_vertices(&self, _mesh: &InkMeshRef) -> &[InkVertexPod] {
        &[]
    }
    fn mesh_indices(&self, _mesh: &InkMeshRef) -> &[u16] {
        &[]
    }
    fn mesh_strokes(&self, _mesh: &InkMeshRef) -> &[u32] {
        &[]
    }
    fn highlights(&self, _page: u32) -> Vec<HighlightPod> {
        Vec::new()
    }
    fn images(&self, _page: u32) -> Vec<ImagePod> {
        Vec::new()
    }
    fn image_bytes(&self, _id: u64) -> &[u8] {
        &[]
    }
    fn page_geometry(&self, _page: u32) -> PageGeom {
        PageGeom::default()
    }
    fn page_error(&self, _page: u32) -> String {
        String::new()
    }
    fn page_partial(&self, _page: u32) -> bool {
        false
    }
    fn set_visible(&mut self, _visible: bool) {}
    fn text_hit(&self, _page: u32, _x: f32, _y: f32) -> i32 {
        -1
    }
    fn selection_quads(&self, _page: u32, _a: u32, _b: u32) -> Vec<QuadF> {
        Vec::new()
    }
    fn copy_selection(&self, _page: u32, _a: u32, _b: u32) -> String {
        String::new()
    }
    fn find_quads(&self, _page: u32) -> Vec<QuadF> {
        Vec::new()
    }
    fn link_at(&self, _page: u32, _x: f32, _y: f32) -> LinkHit {
        LinkHit::default()
    }
    fn text_block(&self, _page: u32) -> TextBlockDesc {
        TextBlockDesc::default()
    }
    fn set_text_lines(&mut self, _page: u32, _lines: Vec<TextLineDesc>, _anchors: Vec<AnchorPos>) {}
    fn invalidate_gpu(&mut self) {}
    fn viewport_state(&self) -> ViewportStatePod {
        ViewportStatePod::default()
    }
}
