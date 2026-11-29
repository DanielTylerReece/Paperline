// SPDX-License-Identifier: AGPL-3.0-or-later
//! Flat triangle meshes in page coordinates.

use std::fmt;

/// The most vertices one [`Mesh`] may hold. Indices are `u16` because the Qt scene graph
/// only batches geometry with 16-bit indices (spec §8.4).
pub const MAX_VERTICES: usize = 1 << 16;

/// A triangle list: `vertices` are `[x, y]` in page units, `indices` index into them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Mesh {
    /// Vertex positions.
    pub vertices: Vec<[f32; 2]>,
    /// Triangle indices, three per triangle.
    pub indices: Vec<u16>,
}

/// A polyline needs more than [`MAX_VERTICES`] vertices; the caller must split it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshTooLarge {
    /// Segments in the rejected polyline.
    pub segments: usize,
}

impl fmt::Display for MeshTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} segments need more than {MAX_VERTICES} vertices",
            self.segments
        )
    }
}

impl std::error::Error for MeshTooLarge {}

/// Expands a polyline into one quad (two triangles) per segment, `half_width` either side.
/// Segments whose length is zero, subnormal, infinite or NaN are skipped.
pub fn stroke_polyline(points: &[[f32; 2]], half_width: f32) -> Result<Mesh, MeshTooLarge> {
    let segments = points.len().saturating_sub(1);
    if segments * 4 > MAX_VERTICES {
        return Err(MeshTooLarge { segments });
    }
    let mut mesh = Mesh {
        vertices: Vec::with_capacity(segments * 4),
        indices: Vec::with_capacity(segments * 6),
    };
    for pair in points.windows(2) {
        let ([x0, y0], [x1, y1]) = (pair[0], pair[1]);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len = (dx * dx + dy * dy).sqrt();
        if !len.is_normal() {
            continue;
        }
        let (nx, ny) = (-dy / len * half_width, dx / len * half_width);
        // At most MAX_VERTICES - 4 vertices exist here (checked above), so base + 3 fits in u16.
        let base = mesh.vertices.len() as u16;
        mesh.vertices.extend_from_slice(&[
            [x0 + nx, y0 + ny],
            [x0 - nx, y0 - ny],
            [x1 + nx, y1 + ny],
            [x1 - nx, y1 - ny],
        ]);
        mesh.indices
            .extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
    }
    Ok(mesh)
}

/// The hello-canvas test mesh: a 64-point sine stroke across a 1404 x 1872 page.
pub fn test_mesh() -> Mesh {
    let points: Vec<[f32; 2]> = (0..64)
        .map(|i| {
            let t = i as f32 / 63.0;
            [
                100.0 + t * 1204.0,
                936.0 + (t * std::f32::consts::TAU).sin() * 300.0,
            ]
        })
        .collect();
    // 63 segments are far below MAX_VERTICES, so the error branch cannot be taken.
    stroke_polyline(&points, 6.0).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_segment_becomes_one_quad() {
        let m = stroke_polyline(&[[0.0, 0.0], [10.0, 0.0]], 1.0).unwrap();
        assert_eq!(
            m.vertices,
            vec![[0.0, 1.0], [0.0, -1.0], [10.0, 1.0], [10.0, -1.0]]
        );
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3]);
    }

    #[test]
    fn fewer_than_two_points_give_an_empty_mesh() {
        assert_eq!(stroke_polyline(&[], 1.0).unwrap(), Mesh::default());
        assert_eq!(
            stroke_polyline(&[[1.0, 1.0]], 1.0).unwrap(),
            Mesh::default()
        );
    }

    #[test]
    fn degenerate_segments_are_skipped() {
        let points = [
            [0.0, 0.0],
            [0.0, 0.0],
            [f32::NAN, 1.0],
            [5.0, 5.0],
            [5.0, 6.0],
        ];
        let m = stroke_polyline(&points, 1.0).unwrap();
        assert_eq!(
            m.vertices.len(),
            4,
            "only the [5,5]->[5,6] segment is drawable"
        );
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3]);
    }

    #[test]
    fn largest_mesh_that_fits_uses_every_u16_index() {
        let points: Vec<[f32; 2]> = (0..16_385).map(|i| [i as f32, 0.0]).collect();
        let m = stroke_polyline(&points, 1.0).unwrap();
        assert_eq!(m.vertices.len(), MAX_VERTICES);
        assert_eq!(m.indices.last(), Some(&u16::MAX));
    }

    #[test]
    fn one_segment_too_many_is_rejected() {
        let points: Vec<[f32; 2]> = (0..16_386).map(|i| [i as f32, 0.0]).collect();
        let err = stroke_polyline(&points, 1.0).unwrap_err();
        assert_eq!(err, MeshTooLarge { segments: 16_385 });
        assert_eq!(
            err.to_string(),
            "16385 segments need more than 65536 vertices"
        );
    }

    #[test]
    fn test_mesh_has_63_quads() {
        let m = test_mesh();
        assert_eq!(m.vertices.len(), 63 * 4);
        assert_eq!(m.indices.len(), 63 * 6);
    }
}
