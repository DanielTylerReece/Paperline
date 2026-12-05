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
pub(crate) mod outline;

// `MeshBuilder` lives in `builder.rs` and is public API (contract C5; `PenModel::emit` takes it):
// published here, at its contract path. A module-level re-export, not a crate-root one (CA1).
pub use builder::MeshBuilder;

use pl_format::crdt::CrdtId;
use pl_format::rm::scene::SceneFlags;

use crate::geom::Rect;
use crate::pens::InkClass;

/// Most vertices one mesh holds (16-bit indices, spec §8.4).
pub const MAX_MESH_VERTICES: usize = 65_535;
/// `corner` low byte of a fill vertex (not a capsule corner).
pub const CORNER_FILL: u32 = 4;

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
    /// Bounds of everything drawn, page units (radius included).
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
}

/// Meshes positioned relative to a typed-text character; the text layout translates them at draw time.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchoredGroup {
    /// The anchor character.
    pub anchor_char: CrdtId,
    /// Indices into [`PageInk::meshes`].
    pub mesh_range: std::ops::Range<u32>,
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
    /// What the scene reported (unresolved origins, eraser lines, images).
    pub flags: SceneFlags,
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
