// SPDX-License-Identifier: AGPL-3.0-or-later
//! Viewport, zoom levels and tile/ink bookkeeping behind `CanvasBackend` (Task E11): the pure
//! arithmetic of the page canvas (spec §4.4.3, §8.3, §8.4), tested and benchmarked here so the
//! bridge and the C++ item stay thin.
use pl_format::template::TemplatePrim;
use pl_render::geom::Rect;
use pl_render::ink::{Blend, CORNER_FILL, InkMesh, InkVertex};
use pl_render::pens::InkClass;
use pl_render::pool::{TILE_PX, level_scale};

/// GPU texture budget of the page tiles (spec §8.3: 192 MiB, LRU).
pub const GPU_TILE_BUDGET: u64 = 192 << 20;
/// Most tile uploads one frame makes (spec §8.3).
pub const MAX_UPLOADS_PER_FRAME: u32 = 8;
/// How long after the last zoom or pan step the view counts as settled and tiles are re-rendered at
/// the new level (spec §8.3: "re-render ~100 ms after settle").
pub const SETTLE_MS: u64 = 100;
/// One zoom step (spec §8.3: levels step by ×1.25).
pub const ZOOM_STEP: f32 = 1.25;
/// Smallest zoom, in logical pixels per page unit.
pub const MIN_ZOOM: f32 = 0.1;
/// Largest zoom, in logical pixels per page unit.
pub const MAX_ZOOM: f32 = 8.0;
/// Horizontal gap between the page and the view edge when fitting (spec §4.4.3), logical pixels.
pub const PAD_X: f32 = 24.0;
/// Vertical gap between the page and the view edge when fitting (spec §4.4.3), logical pixels.
pub const PAD_Y: f32 = 28.0;

/// What a fit makes visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// The whole page.
    Page,
    /// The page's width.
    Width,
    /// The page's height.
    Height,
}

/// The zoom (logical pixels per page unit) that fits a `page_w` × `page_h` page into a
/// `view_w` × `view_h` view with [`PAD_X`]/[`PAD_Y`] on each side, held to
/// `MIN_ZOOM..=MAX_ZOOM`; [`MIN_ZOOM`] when the view is no larger than its padding or a size is
/// not a positive number.
pub fn fit_zoom(fit: Fit, page_w: f32, page_h: f32, view_w: f32, view_h: f32) -> f32 {
    // The zoom that fits `page` into `view` less twice `pad`; NaN when nothing fits.
    let along = |view: f32, pad: f32, page: f32| {
        let room = view - 2.0 * pad;
        if room > 0.0 && page > 0.0 && page.is_finite() {
            room / page
        } else {
            f32::NAN
        }
    };
    let (by_width, by_height) = (along(view_w, PAD_X, page_w), along(view_h, PAD_Y, page_h));
    let zoom = match fit {
        Fit::Width => by_width,
        Fit::Height => by_height,
        // `f32::min` would return the other side when one is NaN.
        Fit::Page if by_width.is_nan() || by_height.is_nan() => f32::NAN,
        Fit::Page => by_width.min(by_height),
    };
    if zoom.is_nan() {
        MIN_ZOOM
    } else {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }
}

/// `zoom` moved by `steps` zoom steps (×1.25 each, negative steps zoom out), held to
/// `MIN_ZOOM..=MAX_ZOOM`. A zoom that is not a positive number counts as 1.
pub fn zoom_step(zoom: f32, steps: i32) -> f32 {
    let zoom = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    // Past 64 steps either way every zoom is clamped anyway (MAX_ZOOM / MIN_ZOOM = 80 < 1.25^20).
    (zoom * ZOOM_STEP.powi(steps.clamp(-64, 64))).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// The index offsets in a capsule mesh where a new stroke begins (CA27): a capsule segment (four
/// vertices, six indices) whose `p0` is not exactly the previous segment's `p1` (C5 emits shared
/// end points bit for bit). Fill vertices are skipped and break the chain; an incomplete last quad
/// is ignored.
pub fn stroke_starts(vertices: &[InkVertex]) -> Vec<u32> {
    let mut starts = Vec::new();
    let mut previous_end: Option<[f32; 2]> = None;
    for (segment, quad) in vertices.chunks_exact(4).enumerate() {
        let Some(first) = quad.first() else {
            continue;
        };
        if first.corner & 0xFF == CORNER_FILL {
            previous_end = None;
            continue;
        }
        if previous_end != Some(first.p0) {
            starts.push(u32::try_from(segment * 6).unwrap_or(u32::MAX));
        }
        previous_end = Some(first.p1);
    }
    starts
}

/// Whether `mesh` must be drawn one stroke at a time so a stroke's overlapping quads never blend
/// twice: the mechanical pencil's capsules (`Capsule` with `Blend::GrainPencil`, CA27).
pub fn needs_per_stroke(mesh: &InkMesh) -> bool {
    mesh.class == InkClass::Capsule && mesh.blend == Blend::GrainPencil
}

/// Most vertices one template chunk holds (16-bit indices, spec §8.4).
const CHUNK_VERTICES: usize = 65_535;
/// Chords of a stroked circle.
const RING_SEGMENTS: u32 = 64;

/// Template meshes being built: the closed chunks and the open one.
#[derive(Default)]
struct Chunks {
    done: Vec<(Vec<InkVertex>, Vec<u16>)>,
    vertices: Vec<InkVertex>,
    indices: Vec<u16>,
}

impl Chunks {
    /// Closes the open chunk if `n` more vertices would not fit, and returns the first new index.
    fn room(&mut self, n: usize) -> u16 {
        if self.vertices.len() + n > CHUNK_VERTICES && !self.vertices.is_empty() {
            self.done.push((
                std::mem::take(&mut self.vertices),
                std::mem::take(&mut self.indices),
            ));
        }
        // At most CHUNK_VERTICES - n, so it fits.
        u16::try_from(self.vertices.len()).unwrap_or(u16::MAX)
    }

    /// Four vertices `(corner 0..3 or fill)` and the C5 quad's two triangles.
    fn quad(&mut self, vertices: [InkVertex; 4]) {
        let b = self.room(4);
        self.vertices.extend_from_slice(&vertices);
        self.indices
            .extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }

    /// A capsule from `p0` to `p1` of radius `r` (a disc when they are equal).
    fn capsule(&mut self, p0: [f32; 2], p1: [f32; 2], r: f32, rgba: u32) {
        self.quad(std::array::from_fn(|i| InkVertex {
            p0,
            p1,
            r0: r,
            r1: r,
            rgba,
            corner: i as u32,
        }));
    }

    /// A filled axis-aligned rectangle from `(x0, y0)` to `(x1, y1)`: two triangles of fill
    /// vertices, corners in the capsule quad's order (top-left, top-right, bottom-left,
    /// bottom-right).
    fn fill_rect(&mut self, [x0, y0]: [f32; 2], [x1, y1]: [f32; 2], rgba: u32) {
        let v = |x: f32, y: f32| InkVertex {
            p0: [x, y],
            p1: [x, y],
            r0: 0.0,
            r1: 0.0,
            rgba,
            corner: CORNER_FILL,
        };
        self.quad([v(x0, y0), v(x1, y0), v(x0, y1), v(x1, y1)]);
    }

    fn finish(mut self) -> Vec<(Vec<InkVertex>, Vec<u16>)> {
        if !self.vertices.is_empty() {
            self.done.push((self.vertices, self.indices));
        }
        self.done
    }
}

/// A primitive's point in `f32`, if it is finite there.
fn point(x: f64, y: f64) -> Option<[f32; 2]> {
    let (x, y) = (x as f32, y as f32);
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

/// Half of a stroke width, if the width is a positive finite number in `f32`.
fn half_width(width: f64) -> Option<f32> {
    let half = (width / 2.0) as f32;
    (half.is_finite() && half > 0.0).then_some(half)
}

/// A template's primitives as ink meshes in template space (page units from the page's top-left
/// corner): lines and the sides of stroked rectangles as capsules, stroked circles as rings of 64
/// capsule chords, filled rectangles as two triangles of fill vertices, filled circles as one disc
/// (a capsule whose ends coincide: exact and antialiased, where a fan of 64 triangles would hold 16
/// times the vertices); text primitives are not drawn (M1, CR-E1-15), and a primitive with a
/// coordinate or width that is not finite in `f32` is left out. Chunks hold at most 65,535 vertices.
pub fn template_mesh(prims: &[TemplatePrim]) -> Vec<(Vec<InkVertex>, Vec<u16>)> {
    let mut chunks = Chunks::default();
    for prim in prims {
        match *prim {
            TemplatePrim::Line {
                x0,
                y0,
                x1,
                y1,
                width,
                rgba,
            } => {
                if let (Some(p0), Some(p1), Some(r)) =
                    (point(x0, y0), point(x1, y1), half_width(width))
                {
                    chunks.capsule(p0, p1, r, rgba);
                }
            }
            TemplatePrim::Rect {
                x,
                y,
                w,
                h,
                stroke,
                fill,
            } => {
                let (Some(a), Some(b)) = (point(x, y), point(x + w, y + h)) else {
                    continue;
                };
                let (lo, hi) = (
                    [a[0].min(b[0]), a[1].min(b[1])],
                    [a[0].max(b[0]), a[1].max(b[1])],
                );
                if let Some(rgba) = fill
                    && lo[0] < hi[0]
                    && lo[1] < hi[1]
                {
                    chunks.fill_rect(lo, hi, rgba);
                }
                if let Some((width, rgba)) = stroke
                    && let Some(r) = half_width(width)
                {
                    let corners = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
                    for i in 0..4 {
                        chunks.capsule(corners[i], corners[(i + 1) % 4], r, rgba);
                    }
                }
            }
            TemplatePrim::Circle {
                cx,
                cy,
                r,
                stroke,
                fill,
            } => {
                let (Some(c), Some(radius)) = (point(cx, cy), half_width(r * 2.0)) else {
                    continue;
                };
                if let Some(rgba) = fill {
                    chunks.capsule(c, c, radius, rgba);
                }
                if let Some((width, rgba)) = stroke
                    && let Some(half) = half_width(width)
                {
                    let at = |k: u32| {
                        let angle = std::f64::consts::TAU * f64::from(k) / f64::from(RING_SEGMENTS);
                        point(cx + r * angle.cos(), cy + r * angle.sin())
                    };
                    for k in 0..RING_SEGMENTS {
                        if let (Some(p0), Some(p1)) = (at(k), at(k + 1)) {
                            chunks.capsule(p0, p1, half, rgba);
                        }
                    }
                }
            }
            TemplatePrim::Text { .. } => {}
        }
    }
    chunks.finish()
}

/// Where tile `(tx, ty)` of zoom `level`, `w_px` × `h_px` pixels, lies on a page `page_w` units
/// wide, in page units (x from the page's centre, y from its top). Each edge is computed from its
/// whole pixel position in `f64`, so neighbouring tiles meet to within one `f32` rounding.
pub fn tile_rect(page_w: f32, level: i8, tx: u16, ty: u16, w_px: u32, h_px: u32) -> Rect {
    let s = f64::from(level_scale(level));
    let tile = f64::from(TILE_PX);
    let left = -f64::from(page_w) / 2.0;
    let x0 = left + f64::from(tx) * tile / s;
    let x1 = left + (f64::from(tx) * tile + f64::from(w_px)) / s;
    let y0 = f64::from(ty) * tile / s;
    let y1 = (f64::from(ty) * tile + f64::from(h_px)) / s;
    Rect {
        x: x0 as f32,
        y: y0 as f32,
        w: (x1 - x0) as f32,
        h: (y1 - y0) as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(p0: [f32; 2], p1: [f32; 2]) -> [InkVertex; 4] {
        std::array::from_fn(|i| InkVertex {
            p0,
            p1,
            r0: 2.0,
            r1: 2.0,
            rgba: 0x0000_00FF,
            corner: i as u32,
        })
    }

    #[test]
    fn fit_modes_leave_the_spec_padding() {
        let z = fit_zoom(Fit::Page, 1404.0, 1872.0, 1100.0, 800.0);
        assert!(
            (z - (800.0 - 2.0 * PAD_Y) / 1872.0).abs() < 1e-6,
            "height-limited"
        );
        let w = fit_zoom(Fit::Width, 1404.0, 1872.0, 1100.0, 800.0);
        assert!((w - (1100.0 - 2.0 * PAD_X) / 1404.0).abs() < 1e-6);
        let h = fit_zoom(Fit::Height, 1404.0, 1872.0, 1100.0, 800.0);
        assert!((h - z).abs() < 1e-6);
        assert!(fit_zoom(Fit::Page, 1404.0, 1872.0, 10.0, 10.0) >= MIN_ZOOM);
    }

    #[test]
    fn zoom_steps_are_powers_of_1_25_and_clamped() {
        assert!((zoom_step(1.0, 1) - 1.25).abs() < 1e-6);
        assert!((zoom_step(1.0, -2) - 0.64).abs() < 1e-6);
        assert_eq!(zoom_step(7.0, 3), MAX_ZOOM);
        assert_eq!(zoom_step(0.11, -3), MIN_ZOOM);
    }

    #[test]
    fn strokes_start_where_segments_stop_touching() {
        let mut v = Vec::new();
        v.extend(seg([0.0, 0.0], [10.0, 0.0]));
        v.extend(seg([10.0, 0.0], [20.0, 5.0]));
        v.extend(seg([50.0, 50.0], [60.0, 50.0]));
        assert_eq!(
            stroke_starts(&v),
            vec![0, 12],
            "index offsets: 6 indices per segment"
        );
        assert!(stroke_starts(&[]).is_empty());
    }

    #[test]
    fn template_lines_become_capsules_and_fills_become_fill_vertices() {
        let prims = vec![
            TemplatePrim::Line {
                x0: -100.0,
                y0: 10.0,
                x1: 100.0,
                y1: 10.0,
                width: 2.0,
                rgba: 0x8080_80FF,
            },
            TemplatePrim::Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                stroke: None,
                fill: Some(0xFF00_00FF),
            },
        ];
        let chunks = template_mesh(&prims);
        assert_eq!(chunks.len(), 1);
        let (v, i) = &chunks[0];
        assert_eq!(v.len(), 4 + 4);
        assert_eq!(i.len(), 6 + 6);
        assert_eq!(v[0].r0, 1.0, "radius is half the width");
        assert!(v[4..].iter().all(|x| x.corner & 0xFF == CORNER_FILL));
    }

    #[test]
    fn a_huge_template_is_chunked_below_65535_vertices() {
        let prims: Vec<TemplatePrim> = (0..20_000)
            .map(|k| TemplatePrim::Line {
                x0: 0.0,
                y0: k as f64,
                x1: 1.0,
                y1: k as f64,
                width: 1.0,
                rgba: 0xFF,
            })
            .collect();
        let chunks = template_mesh(&prims);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().all(|(v, _)| v.len() <= 65_535));
    }

    #[test]
    fn tile_rects_tile_the_page_exactly() {
        let level = 0;
        let s = pl_render::pool::level_scale(level);
        let r = tile_rect(1404.0, level, 1, 0, 512, 512);
        assert!((r.x - (-702.0 + 512.0 / s)).abs() < 1e-3);
        assert!((r.w - 512.0 / s).abs() < 1e-3);
        let edge = tile_rect(1404.0, level, 2, 3, 380, 120);
        assert!(
            (edge.x + edge.w - 702.0).abs() < 1.0,
            "the last column ends at the page edge"
        );
    }

    #[test]
    fn neighbouring_tiles_share_their_edge_exactly() {
        for level in [-5_i8, 0, 3, 12] {
            for tx in 0..6_u16 {
                let a = tile_rect(1621.3, level, tx, tx, 512, 512);
                let b = tile_rect(1621.3, level, tx + 1, tx + 1, 512, 512);
                // Both edges come from the same whole pixel position: they meet to within the
                // rounding of `x`, `w` and their sum in f32 (relative to the larger of the two).
                let near = |x: f32, w: f32, next: f32| {
                    (x + w - next).abs() <= f32::EPSILON * x.abs().max(w.abs()).max(1.0) * 2.0
                };
                assert!(near(a.x, a.w, b.x), "level {level}, column {tx}");
                assert!(near(a.y, a.h, b.y), "level {level}, row {tx}");
            }
        }
    }

    #[test]
    fn fit_zoom_survives_degenerate_sizes() {
        for (pw, ph) in [
            (0.0, 1872.0),
            (-5.0, 1.0),
            (f32::NAN, 10.0),
            (1404.0, f32::INFINITY),
        ] {
            assert_eq!(fit_zoom(Fit::Page, pw, ph, 1100.0, 800.0), MIN_ZOOM);
        }
        assert_eq!(
            fit_zoom(Fit::Width, 1404.0, 1872.0, f32::NAN, 800.0),
            MIN_ZOOM
        );
        assert_eq!(
            fit_zoom(Fit::Page, 1.0, 1.0, 1e9, 1e9),
            MAX_ZOOM,
            "a huge view clamps"
        );
        assert_eq!(
            fit_zoom(Fit::Height, 1.0, 1.0, 1e9, f32::INFINITY),
            MAX_ZOOM
        );
    }

    #[test]
    fn zoom_step_treats_a_bad_zoom_as_one_and_huge_steps_as_clamped() {
        assert!((zoom_step(f32::NAN, 1) - 1.25).abs() < 1e-6);
        assert!((zoom_step(-3.0, 0) - 1.0).abs() < 1e-6);
        assert_eq!(zoom_step(1.0, i32::MAX), MAX_ZOOM);
        assert_eq!(zoom_step(1.0, i32::MIN), MIN_ZOOM);
        assert_eq!(zoom_step(1.0, 0), 1.0);
    }

    #[test]
    fn a_fill_breaks_the_stroke_chain_and_a_short_quad_is_ignored() {
        let mut v = Vec::new();
        v.extend(seg([0.0, 0.0], [10.0, 0.0]));
        v.extend(seg([10.0, 0.0], [10.0, 0.0]).map(|mut x| {
            x.corner = CORNER_FILL;
            x
        }));
        v.extend(seg([10.0, 0.0], [20.0, 0.0]));
        v.extend(&seg([20.0, 0.0], [30.0, 0.0])[..3]);
        assert_eq!(stroke_starts(&v), vec![0, 12]);
        let dot = seg([5.0, 5.0], [5.0, 5.0]);
        assert_eq!(stroke_starts(&dot), vec![0], "a dot is one stroke");
    }

    #[test]
    fn only_the_mechanical_pencil_is_drawn_per_stroke() {
        use pl_render::geom::Rect;
        let mesh = |class, blend| InkMesh {
            vertices: Vec::new(),
            indices: Vec::new(),
            bbox: Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            class,
            layer: 0,
            blend,
            epoch: 0,
        };
        assert!(needs_per_stroke(&mesh(
            InkClass::Capsule,
            Blend::GrainPencil
        )));
        assert!(!needs_per_stroke(&mesh(InkClass::Capsule, Blend::Normal)));
        assert!(!needs_per_stroke(&mesh(
            InkClass::Translucent,
            Blend::GrainPencil
        )));
        assert!(!needs_per_stroke(&mesh(
            InkClass::Eraser,
            Blend::DestinationOut
        )));
    }

    #[test]
    fn rectangles_circles_and_text_draw_what_they_should() {
        let prims = vec![
            TemplatePrim::Rect {
                x: 10.0,
                y: 20.0,
                w: -10.0,
                h: 5.0,
                stroke: Some((2.0, 0x1111_11FF)),
                fill: Some(0x2222_22FF),
            },
            TemplatePrim::Circle {
                cx: 50.0,
                cy: 60.0,
                r: 3.0,
                stroke: Some((1.0, 0x3333_33FF)),
                fill: Some(0x4444_44FF),
            },
            TemplatePrim::Text {
                x: 0.0,
                y: 0.0,
                size: 12.0,
                text: "never drawn".to_owned(),
                rgba: 0xFF,
            },
            TemplatePrim::Line {
                x0: f64::NAN,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
                width: 1.0,
                rgba: 0xFF,
            },
            TemplatePrim::Line {
                x0: 1e40,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
                width: 1.0,
                rgba: 0xFF,
            },
            TemplatePrim::Line {
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
                width: 0.0,
                rgba: 0xFF,
            },
        ];
        let chunks = template_mesh(&prims);
        assert_eq!(chunks.len(), 1);
        let (v, i) = &chunks[0];
        // Rect: fill (4) + four sides (16); circle: disc (4) + 64 chords (256); nothing else.
        assert_eq!(v.len(), 4 + 16 + 4 + 256);
        assert_eq!(i.len(), v.len() / 4 * 6);
        let fill = &v[..4];
        assert!(
            fill.iter()
                .all(|x| x.corner == CORNER_FILL && x.rgba == 0x2222_22FF)
        );
        assert_eq!(
            (fill[0].p0, fill[3].p0),
            ([0.0, 20.0], [10.0, 25.0]),
            "a negative width is normalised"
        );
        assert!(
            v[4..20]
                .iter()
                .all(|x| x.r0 == 1.0 && x.rgba == 0x1111_11FF)
        );
        let disc = &v[20..24];
        assert!(
            disc.iter()
                .all(|x| x.p0 == [50.0, 60.0] && x.p1 == x.p0 && x.r0 == 3.0)
        );
        assert!(v[24..].iter().all(|x| x.r0 == 0.5 && x.rgba == 0x3333_33FF));
        let ring_start = v[24].p0;
        assert!((ring_start[0] - 53.0).abs() < 1e-5 && (ring_start[1] - 60.0).abs() < 1e-5);
        assert!(i.iter().all(|&k| usize::from(k) < v.len()));
    }

    #[test]
    fn a_chunk_holds_whole_quads_and_restarts_its_indices() {
        let prims: Vec<TemplatePrim> = (0..16_384)
            .map(|k| TemplatePrim::Line {
                x0: 0.0,
                y0: f64::from(k),
                x1: 1.0,
                y1: f64::from(k),
                width: 1.0,
                rgba: 0xFF,
            })
            .collect();
        let chunks = template_mesh(&prims);
        assert_eq!(
            chunks.len(),
            2,
            "16,383 quads fill a chunk (65,532 vertices)"
        );
        assert_eq!(chunks[0].0.len(), 65_532);
        assert_eq!(chunks[1].0.len(), 4);
        assert_eq!(chunks[1].1, vec![0, 1, 2, 2, 1, 3]);
        assert!(template_mesh(&[]).is_empty());
    }
}
