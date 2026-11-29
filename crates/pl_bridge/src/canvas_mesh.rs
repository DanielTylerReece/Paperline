// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hands the hello-canvas test mesh to C++ without copying: C++ sees
//! `rust::Slice<const float>` / `rust::Slice<const uint16_t>` views into Rust memory.

#[cxx_qt::bridge]
mod ffi {
    #[namespace = "paperline::bridge"]
    extern "Rust" {
        type CanvasMesh;
        fn canvas_test_mesh() -> Box<CanvasMesh>;
        fn vertices(self: &CanvasMesh) -> &[f32];
        fn indices(self: &CanvasMesh) -> &[u16];
    }
}

struct CanvasMesh(pl_render::mesh::Mesh);

fn canvas_test_mesh() -> Box<CanvasMesh> {
    Box::new(CanvasMesh(pl_render::mesh::test_mesh()))
}

impl CanvasMesh {
    fn vertices(&self) -> &[f32] {
        self.0.vertices.as_flattened()
    }

    fn indices(&self) -> &[u16] {
        &self.0.indices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertices_are_flattened_xy_pairs() {
        let mesh = canvas_test_mesh();
        assert_eq!(mesh.vertices().len(), mesh.0.vertices.len() * 2);
        assert_eq!(mesh.vertices()[0], mesh.0.vertices[0][0]);
        assert_eq!(mesh.vertices()[1], mesh.0.vertices[0][1]);
        assert_eq!(mesh.indices(), &mesh.0.indices[..]);
    }
}
