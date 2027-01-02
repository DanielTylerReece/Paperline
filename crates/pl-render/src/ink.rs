// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ink meshes for the scene graph (spec §8.4): capsule quads, translucent outline fills, eraser
//! meshes, per page and layer, chunked for 16-bit indices. Types and capsules by Task C5;
//! outlines, page tessellation and the mesh cache by C6.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub(crate) mod builder;
pub mod cache;
pub(crate) mod outline;
pub(crate) mod page;

// `MeshBuilder` lives in `builder.rs` and is public API (contract C5; `PenModel::emit` takes it):
// published here, at its contract path. A module-level re-export, not a crate-root one (CA1).
pub use builder::MeshBuilder;

use std::sync::atomic::AtomicU64;

use pl_format::crdt::CrdtId;
use pl_format::rm::scene::{SceneFlags, SceneView};

use crate::geom::Rect;
use crate::pens::{InkClass, PenRegistry};

/// Most vertices one mesh holds (16-bit indices, spec §8.4).
pub const MAX_MESH_VERTICES: usize = 65_535;
/// `corner` low byte of a fill vertex (not a capsule corner).
pub const CORNER_FILL: u32 = 4;

/// Most mesh memory one page's ink may hold, in bytes: the capacity of its vertex, index,
/// highlight and image lists plus one [`InkMesh`] header per mesh. Past it [`tessellate_page`]
/// keeps what fits, sets [`PageInk::over_budget`] and logs a warning, so a hostile page (capsule
/// meshes are about ten times their input's size) cannot allocate without bound.
///
/// 24 MiB: the largest page the budgets describe, spec P10's 1,000 strokes of 100 points, is about
/// 14 MB of capsule mesh and peaks near 19 MB while its 256-line chunks build in parallel (open
/// meshes hold up to twice their length before they close); P12's dense page of 20,000 points is
/// under 3 MB, eight times below. And it stays under 97 % of half of [`cache::MESH_BUDGET`] (the
/// mesh cache halves when every window is hidden, spec §8.3, and refuses an entry heavier than
/// 97 % of its capacity), so any page that tessellates can also be cached.
pub const PAGE_INK_BUDGET: u64 = 24 << 20;

/// One vertex; layout shared with C++ (`static_assert(sizeof(InkVertexPod) == 32)`).
#[repr(C)]
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct InkVertex {
    /// Segment start (capsule) or position (fill), page units.
    pub p0: [f32; 2],
    /// Segment end (capsule) or the position again (fill).
    pub p1: [f32; 2],
    /// Radius at `p0`.
    pub r0: f32,
    /// Radius at `p1`.
    pub r1: f32,
    /// `0xRRGGBBAA`, straight alpha.
    pub rgba: u32,
    /// Low byte: capsule corner 0..=3 or [`CORNER_FILL`]; bits 8..16: grain strength 0..=255.
    pub corner: u32,
}

/// How a mesh is composited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Blend {
    /// Source over.
    Normal,
    /// Multiply (highlighter, shader).
    Multiply,
    /// Pencil grain, alpha from pressure.
    GrainPencil,
    /// Paintbrush bristle grain.
    GrainBrush,
    /// Erases ink of its own layer only (offscreen layer pass).
    DestinationOut,
}

/// A batch of ink with one class, blend and layer.
#[derive(Debug, Clone, PartialEq)]
pub struct InkMesh {
    /// Vertices.
    pub vertices: Vec<InkVertex>,
    /// Triangle indices.
    pub indices: Vec<u16>,
    /// Bounds of everything drawn, page units (radius included). Its corners are always finite,
    /// but for capsule strokes whose points span about ±3e38 its `w` or `h` overflows to +∞: a
    /// consumer treats such a box as covering everything (always visible, never culled). Fill
    /// meshes (outlines, erase areas) always have finite boxes.
    pub bbox: Rect,
    /// Ink class.
    pub class: InkClass,
    /// Layer index in tree order.
    pub layer: u8,
    /// Compositing.
    pub blend: Blend,
    /// View epoch the mesh was built for.
    pub epoch: u64,
}

/// A GlyphRange highlight rectangle (multiply blend).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HighlightRect {
    /// Page units.
    pub rect: Rect,
    /// `0xRRGGBBAA`.
    pub rgba: u32,
    /// Layer index in tree order (as [`InkMesh::layer`]): a hidden layer hides its highlights.
    pub layer: u8,
}

/// Meshes positioned relative to a typed-text character; the text layout translates them at draw time.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredGroup {
    /// The anchor character.
    pub anchor_char: CrdtId,
    /// The group's x origin (`TextAnchor::origin_x`); groups on one character with different
    /// origins are separate groups.
    pub origin_x: f32,
    /// Indices into [`PageInk::meshes`].
    pub mesh_range: std::ops::Range<u32>,
}

/// Where a 3.27 image is drawn: drawing it is C10a's and E11's (CR2, CA25).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImagePlacement {
    /// The asset id bytes as stored.
    pub asset: [u8; 16],
    /// Corners in page units, in the stored order (floats 0-1, 4-5, 8-9 and 12-13 of the quad).
    pub quad: [[f32; 2]; 4],
    /// Layer index in tree order.
    pub layer: u8,
    /// The image is drawn before mesh `before_mesh` of [`PageInk::meshes`] (its CRDT z-order
    /// between strokes); `meshes.len()` when it is above them all.
    pub before_mesh: u32,
}

/// Everything ink-like on one page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageInk {
    /// Meshes in draw order (layer, then CRDT z-order).
    pub meshes: Vec<InkMesh>,
    /// Text highlights.
    pub highlights: Vec<HighlightRect>,
    /// Anchored sub-groups.
    pub anchored: Vec<AnchoredGroup>,
    /// Image placements, in draw order.
    pub images: Vec<ImagePlacement>,
    /// What the scene reported (unresolved origins, eraser lines, images).
    pub flags: SceneFlags,
    /// The page passed [`PAGE_INK_BUDGET`]: only what fitted is here (logged as a warning).
    pub over_budget: bool,
}

/// Tessellates every layer of `scene` (spec §8.1, §8.4) with `pens`: capsule pens as quads,
/// translucent pens as one outline fill per stroke, erasers as `DestinationOut` meshes, GlyphRange
/// rectangles as highlights, image items as placements, and anchored lines in their own meshes.
/// `tolerance_px` is the allowed distance in page units between a true outline and its polygon
/// (the caller passes `screen_tolerance / (zoom × dpr)`); every mesh is stamped with `epoch`.
///
/// Runs its 256-line chunks on the current rayon pool (a batch of one chunk on the calling thread):
/// call it inside the interactive pool's `install` (spec §5.5), never on the GUI thread. A page
/// larger than [`PAGE_INK_BUDGET`] keeps what fits ([`PageInk::over_budget`]).
pub fn tessellate_page(
    scene: &SceneView<'_>,
    pens: &PenRegistry,
    tolerance_px: f32,
    epoch: u64,
) -> PageInk {
    // Never stale: nothing but this call sees the counter.
    tessellate_page_cancellable(scene, pens, tolerance_px, epoch, &AtomicU64::new(epoch))
        .unwrap_or_else(|| page::empty(scene.flags()))
}

/// [`tessellate_page`] that gives up as soon as `current` exceeds `epoch` (spec §5.5: checked
/// before every 256-line chunk, and before the first): `None` when the view moved on.
pub fn tessellate_page_cancellable(
    scene: &SceneView<'_>,
    pens: &PenRegistry,
    tolerance_px: f32,
    epoch: u64,
    current: &AtomicU64,
) -> Option<PageInk> {
    page::run(scene, pens, tolerance_px, epoch, current)
}

/// `corner` field for capsule corner `index` with grain strength `grain` (0..=1).
pub(crate) fn corner(index: u32, grain: f32) -> u32 {
    let g = (grain.clamp(0.0, 1.0) * 255.0).round() as u32;
    (index & 0xFF) | (g << 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ink_vertex_layout_matches_the_cpp_pod() {
        assert_eq!(std::mem::size_of::<InkVertex>(), 32);
        assert_eq!(std::mem::align_of::<InkVertex>(), 4);
        assert_eq!(std::mem::offset_of!(InkVertex, p0), 0);
        assert_eq!(std::mem::offset_of!(InkVertex, p1), 8);
        assert_eq!(std::mem::offset_of!(InkVertex, r0), 16);
        assert_eq!(std::mem::offset_of!(InkVertex, r1), 20);
        assert_eq!(std::mem::offset_of!(InkVertex, rgba), 24);
        assert_eq!(std::mem::offset_of!(InkVertex, corner), 28);
    }

    #[test]
    fn corner_packs_index_and_grain() {
        assert_eq!(corner(3, 0.0), 3);
        assert_eq!(corner(CORNER_FILL, 1.0), 4 | (255 << 8));
        assert_eq!(corner(1, 0.25), 1 | (64 << 8));
    }
}
