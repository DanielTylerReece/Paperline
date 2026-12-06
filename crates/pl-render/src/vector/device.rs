// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replays a [`VectorPage`] into a MuPDF [`Device`]: a display list for PNG, SVG, thumbnails and
//! goldens (spec §8.1, §8.4, §8.10). Task C10a.
//!
//! - A stroke is one isolated knockout group holding one nonzero fill per run of its colour, so
//!   no part of a stroke darkens another part of it (spec §8.4), composited with its pen's blend
//!   (multiply for the highlighter and shader). A stroke whose runs are all opaque, normal and
//!   grainless is filled without a group: knockout and source-over give the same pixels there.
//! - A grained pen is drawn under a luminosity mask holding the [`grain`](super::grain) image of
//!   its box, one pixel per page unit.
//! - Erasers follow `layers::plan`: each mask is white with the eraser shapes black (luminosity 0
//!   removes), so what an eraser removes shows the layers, template or PDF below, never white.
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

use mupdf::{
    BlendMode, ColorParams, Colorspace, Device, Document, Image, LineCap, LineJoin, Matrix, Path,
    Pixmap, Rect, StrokeState,
};

use crate::error::RenderError;
use crate::ink::{Blend, HighlightRect};
use crate::pens::models::StrokeGeom;
use crate::vector::text::{Fonts, draw_lines};
use crate::vector::{
    CLIP_MARGIN, COORD_LIMIT, ClipBox, Cmd, LayerItem, LayerItems, Outline, VItem, VectorPage,
    eraser_outline, grain, highlight_outline, layers::Op, prim_shape, rgb_alpha, stroke_bounds,
    stroke_runs, union,
};

/// Most grain-mask pixels one replay creates (16 Mi, one byte each). Past it, grained strokes are
/// drawn without grain (debug log): a hostile page of huge pencil strokes cannot allocate without
/// bound. A full note page of grain is 2.6 Mi pixels.
const GRAIN_BUDGET_PX: u64 = 1 << 24;

/// Most pixels an image asset may declare (64 Mi): MuPDF decodes a PNG whole whatever its drawn
/// size, so a larger one is left out (debug log).
const MAX_IMAGE_PX: u64 = 1 << 26;

/// Replays `vp` into `dev`: `ctm` maps points to the device (identity for a display list), `src`
/// is the source document when `vp.needs_source()`, `fonts` the call's typed-text faces. Runs on
/// the caller's thread; never on the GUI thread.
///
/// # Errors
///
/// `MuPdf` for a MuPDF failure or a PDF page drawn without `src`. An image asset that does not
/// decode is left out (debug log), never an error.
pub(crate) fn replay(
    vp: &VectorPage,
    dev: &Device,
    ctm: &Matrix,
    src: Option<&Document>,
    fonts: &mut Fonts<'_>,
) -> Result<(), RenderError> {
    let [a, b, c, d, e, f] = vp.to_pt;
    let mut units = Matrix::new(a, b, c, d, e, f);
    units.concat(ctm.clone());
    let mut template = Matrix::new_translate(-vp.size_units.0 / 2.0, 0.0);
    template.concat(units.clone());
    let page_pt = [0.0, 0.0, f64::from(vp.size_pt.0), f64::from(vp.size_pt.1)];
    let mut r = Replay {
        dev,
        ctm: ctm.clone(),
        units,
        template,
        page_pt,
        clip: vp.clip_units(),
        page_units: vp.clip_units().grown(-CLIP_MARGIN),
        rgb: Colorspace::device_rgb(),
        cp: ColorParams::default(),
        grain_left: GRAIN_BUDGET_PX,
        grain_dropped: false,
        to_pt: vp.to_pt,
    };
    for item in &vp.items {
        match item {
            VItem::Paper => {
                let mut o = Outline::default();
                o.rect(page_pt);
                r.fill(&o, ctm, 0xFFFF_FFFF)?;
            }
            VItem::PdfPage { page } => r.pdf_page(*page, src)?,
            VItem::Prims(prims) => r.prims(prims, vp)?,
            VItem::Highlights(rects) => r.highlights(rects)?,
            VItem::Text(lines) => draw_lines(dev, lines, &r.units, fonts)?,
            VItem::Layer(layer) => r.layer(layer)?,
        }
    }
    if r.grain_dropped {
        tracing::debug!(
            budget = GRAIN_BUDGET_PX,
            "grain masks over budget; later grained strokes drawn without grain"
        );
    }
    Ok(())
}

/// One replay's state.
struct Replay<'d> {
    dev: &'d Device,
    /// Points → device.
    ctm: Matrix,
    /// Page units → device.
    units: Matrix,
    /// Template space → device.
    template: Matrix,
    /// The page in points.
    page_pt: [f64; 4],
    /// The clip box in page units.
    clip: ClipBox,
    /// The page itself in page units.
    page_units: ClipBox,
    rgb: Colorspace,
    cp: ColorParams,
    /// Grain pixels still allowed.
    grain_left: u64,
    grain_dropped: bool,
    to_pt: [f32; 6],
}

/// `outline` as a MuPDF path.
fn path(outline: &Outline) -> Result<Path, RenderError> {
    let mut p = Path::new()?;
    for c in &outline.cmds {
        match *c {
            Cmd::Move([x, y]) => p.move_to(x, y)?,
            Cmd::Line([x, y]) => p.line_to(x, y)?,
            Cmd::Curve([ax, ay], [bx, by], [x, y]) => p.curve_to(ax, ay, bx, by, x, y)?,
            Cmd::Close => p.close()?,
        }
    }
    Ok(p)
}

impl Replay<'_> {
    /// Fills `outline` (nonzero) through `m` with `rgba`.
    fn fill(&self, outline: &Outline, m: &Matrix, rgba: u32) -> Result<(), RenderError> {
        if outline.is_empty() {
            return Ok(());
        }
        let (rgb, alpha) = rgb_alpha(rgba);
        self.dev
            .fill_path(&path(outline)?, false, m, &self.rgb, &rgb, alpha, self.cp)?;
        Ok(())
    }

    /// A box in page units as a device rectangle, clipped to the page; `None` off the page.
    fn units_rect(&self, b: [f64; 4]) -> Option<Rect> {
        let [a, bb, c, d, e, f] = self.to_pt.map(f64::from);
        let corners = [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]
            .map(|[x, y]| [a * x + c * y + e, bb * x + d * y + f]);
        let pt = corners
            .iter()
            .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |acc, p| {
                [
                    acc[0].min(p[0]),
                    acc[1].min(p[1]),
                    acc[2].max(p[0]),
                    acc[3].max(p[1]),
                ]
            });
        let pt = ClipBox::around(
            self.page_pt[0],
            self.page_pt[1],
            self.page_pt[2],
            self.page_pt[3],
            0.0,
        )
        .intersect(pt)?;
        let r = Rect::new(pt[0] as f32, pt[1] as f32, pt[2] as f32, pt[3] as f32);
        Some(r.transform(&self.ctm))
    }

    /// Page `page` of `src`, its top-left at the page's.
    fn pdf_page(&self, page: u32, src: Option<&Document>) -> Result<(), RenderError> {
        let src = src.ok_or_else(|| RenderError::MuPdf("source PDF missing".into()))?;
        let index = i32::try_from(page).map_err(|_| RenderError::MuPdf("page index".into()))?;
        let p = src.load_page(index)?;
        let b = p.bounds()?;
        let mut m = Matrix::new_translate(-b.x0, -b.y0);
        m.concat(self.ctm.clone());
        p.run(self.dev, &m)?;
        Ok(())
    }

    /// The template: lines stroked with round caps, rectangles and circles filled and/or stroked.
    fn prims(
        &self,
        prims: &[pl_format::template::TemplatePrim],
        vp: &VectorPage,
    ) -> Result<(), RenderError> {
        let (w, h) = (f64::from(vp.size_units.0), f64::from(vp.size_units.1));
        let clip = ClipBox::around(0.0, 0.0, w, h, CLIP_MARGIN);
        let mut skipped = 0_u32;
        for prim in prims {
            let Some(shape) = prim_shape(prim, &clip) else {
                skipped += 1;
                continue;
            };
            if let Some(fill) = shape.fill {
                self.fill(&shape.outline, &self.template, fill)?;
            }
            if let Some((width, rgba)) = shape.stroke {
                let (cap, join) = if shape.round {
                    (LineCap::Round, LineJoin::Round)
                } else {
                    (LineCap::Butt, LineJoin::Miter)
                };
                let stroke = StrokeState::new(cap, cap, cap, join, width, 10.0, 0.0, &[])?;
                let (rgb, alpha) = rgb_alpha(rgba);
                self.dev.stroke_path(
                    &path(&shape.outline)?,
                    &stroke,
                    &self.template,
                    &self.rgb,
                    &rgb,
                    alpha,
                    self.cp,
                )?;
            }
        }
        if skipped > 0 {
            tracing::debug!(
                skipped,
                "template text and primitives outside the drawable range left out"
            );
        }
        Ok(())
    }

    /// The highlights: one multiply group over their bounds, each rectangle in its colour.
    fn highlights(&self, rects: &[HighlightRect]) -> Result<(), RenderError> {
        let shapes: Vec<(Outline, [f64; 4], u32)> = rects
            .iter()
            .filter_map(|h| {
                let o = highlight_outline(h, &self.clip)?;
                let (x, y) = (f64::from(h.rect.x), f64::from(h.rect.y));
                let b = [x, y, x + f64::from(h.rect.w), y + f64::from(h.rect.h)];
                Some((o, b, h.rgba))
            })
            .collect();
        let Some(bounds) = shapes.iter().map(|s| s.1).reduce(union) else {
            return Ok(());
        };
        let Some(area) = self.units_rect(bounds) else {
            return Ok(());
        };
        self.dev
            .begin_group(area, &self.rgb, false, false, BlendMode::Multiply, 1.0)?;
        for (o, _, rgba) in &shapes {
            self.fill(o, &self.units, *rgba)?;
        }
        self.dev.end_group()?;
        Ok(())
    }

    /// One layer by its plan. Each mask covers what is drawn under it (the union of those items'
    /// bounds, clipped to the page), so a rasterised mask costs only that area.
    fn layer(&mut self, layer: &LayerItems) -> Result<(), RenderError> {
        let areas = mask_areas(layer);
        for (op, area) in layer.plan.iter().zip(&areas) {
            match op {
                Op::BeginMask(ids) => {
                    let area = area
                        .and_then(|b| self.units_rect(b))
                        .unwrap_or_else(|| Rect::new(0.0, 0.0, 0.0, 0.0).transform(&self.ctm));
                    self.dev
                        .begin_mask(area, true, &self.rgb, &[1.0, 1.0, 1.0], self.cp)?;
                    for item in ids.iter().filter_map(|&i| layer.items.get(i)) {
                        if let LayerItem::Eraser { geom, offset } = item {
                            let o = eraser_outline(geom, *offset, &self.clip);
                            self.fill(&o, &self.units, 0x0000_00FF)?;
                        }
                    }
                    self.dev.end_mask(None)?;
                }
                Op::Draw(i) => match layer.items.get(*i) {
                    Some(LayerItem::Stroke { geom, offset }) => self.stroke(geom, *offset)?,
                    Some(LayerItem::Image { quad, png }) => self.image(quad, png)?,
                    Some(LayerItem::Eraser { .. }) | None => {}
                },
                Op::Pop => self.dev.pop_clip()?,
            }
        }
        Ok(())
    }

    /// One stroke (see the module documentation).
    fn stroke(&mut self, g: &StrokeGeom, offset: [f32; 2]) -> Result<(), RenderError> {
        let Some(bounds) = stroke_bounds(g, offset) else {
            return Ok(());
        };
        let Some(area) = self.units_rect(bounds) else {
            return Ok(()); // wholly off the page
        };
        let runs = stroke_runs(g, offset, &self.clip);
        if runs.is_empty() {
            return Ok(());
        }
        let blend = match g.blend {
            Blend::Multiply => BlendMode::Multiply,
            Blend::Normal | Blend::GrainPencil | Blend::GrainBrush | Blend::DestinationOut => {
                BlendMode::Normal
            }
        };
        let grained = g.grain > 0.0;
        let plain = blend == BlendMode::Normal
            && !grained
            && runs.iter().all(|(rgba, _)| rgba & 0xFF == 0xFF);
        if plain {
            for (rgba, o) in &runs {
                self.fill(o, &self.units, *rgba)?;
            }
            return Ok(());
        }
        self.dev
            .begin_group(area, &self.rgb, true, true, blend, 1.0)?;
        let masked = grained && self.grain_mask(g.grain, bounds, area)?;
        for (rgba, o) in &runs {
            self.fill(o, &self.units, *rgba)?;
        }
        if masked {
            self.dev.pop_clip()?;
        }
        self.dev.end_group()?;
        Ok(())
    }

    /// Opens a luminosity mask holding the grain of strength `strength` over `bounds` (page units,
    /// clipped to the page), one pixel per unit; false (no mask) when the grain budget is spent.
    fn grain_mask(
        &mut self,
        strength: f32,
        bounds: [f64; 4],
        area: Rect,
    ) -> Result<bool, RenderError> {
        let Some(b) = self.page_units.intersect(bounds) else {
            return Ok(false);
        };
        let (x0, y0) = (b[0].floor(), b[1].floor());
        let (pw, ph) = ((b[2].ceil() - x0).max(1.0), (b[3].ceil() - y0).max(1.0));
        let pixels = (pw * ph) as u64;
        if pixels > self.grain_left || pw > f64::from(i32::MAX) || ph > f64::from(i32::MAX) {
            self.grain_dropped = true;
            return Ok(false);
        }
        self.grain_left -= pixels;
        let (pw, ph) = (pw as u32, ph as u32);
        let grey = grain::mask_pixels(x0 as f32, y0 as f32, pw, ph, 1.0, strength);
        let mut pix =
            Pixmap::new_with_w_h(&Colorspace::device_gray(), pw as i32, ph as i32, false)?;
        let stride =
            usize::try_from(pix.stride()).map_err(|_| RenderError::MuPdf("pixmap".into()))?;
        let row = pw as usize;
        let samples = pix.samples_mut();
        for (y, src) in grey.chunks_exact(row).enumerate() {
            let start = y * stride;
            let dst = samples
                .get_mut(start..start + row)
                .ok_or_else(|| RenderError::MuPdf("pixmap".into()))?;
            dst.copy_from_slice(src);
        }
        let image = Image::from_pixmap(&pix)?;
        let mut m = Matrix::new(pw as f32, 0.0, 0.0, ph as f32, x0 as f32, y0 as f32);
        m.concat(self.units.clone());
        self.dev
            .begin_mask(area, true, &self.rgb, &[1.0, 1.0, 1.0], self.cp)?;
        self.dev.fill_image(&image, &m, 1.0, self.cp)?;
        self.dev.end_mask(None)?;
        Ok(true)
    }

    /// An image placed on the parallelogram of its quad's first three corners. One that does not
    /// decode, or declares more than [`MAX_IMAGE_PX`] pixels, or has a corner beyond
    /// [`COORD_LIMIT`], is left out (debug log, ids never logged).
    fn image(&self, quad: &[[f32; 2]; 4], png: &[u8]) -> Result<(), RenderError> {
        let near = |v: f32| f64::from(v.abs()) <= COORD_LIMIT;
        if !quad.iter().flatten().all(|&v| near(v)) {
            tracing::debug!("image placement outside the drawable range; not drawn");
            return Ok(());
        }
        let Ok(image) = Image::from_bytes(png) else {
            tracing::debug!("image asset does not decode; not drawn");
            return Ok(());
        };
        if u64::from(image.width()) * u64::from(image.height()) > MAX_IMAGE_PX {
            tracing::debug!("image asset too large; not drawn");
            return Ok(());
        }
        let [c0, c1, c2, c3] = *quad;
        // The unit square's (0,0), (1,0), (1,1) go to corners 0, 1, 2 (image space is y down).
        let mut m = Matrix::new(
            c1[0] - c0[0],
            c1[1] - c0[1],
            c2[0] - c1[0],
            c2[1] - c1[1],
            c0[0],
            c0[1],
        );
        let fourth = [c0[0] + c2[0] - c1[0], c0[1] + c2[1] - c1[1]];
        if (fourth[0] - c3[0]).hypot(fourth[1] - c3[1]) > 0.5 {
            tracing::debug!("[I] image quad is not a parallelogram; drawn affine");
        }
        m.concat(self.units.clone());
        self.dev.fill_image(&image, &m, 1.0, self.cp)?;
        Ok(())
    }
}

/// For each op of a layer's plan, the union of the bounds (page units) of everything drawn under
/// it while it is open (`BeginMask` only; `None` elsewhere, and for a mask over nothing).
fn mask_areas(layer: &LayerItems) -> Vec<Option<[f64; 4]>> {
    let mut areas = vec![None; layer.plan.len()];
    let mut open: Vec<(usize, Option<[f64; 4]>)> = Vec::new();
    let join = |a: Option<[f64; 4]>, b: Option<[f64; 4]>| match (a, b) {
        (Some(a), Some(b)) => Some(union(a, b)),
        (a, b) => a.or(b),
    };
    for (k, op) in layer.plan.iter().enumerate() {
        match op {
            Op::BeginMask(_) => open.push((k, None)),
            Op::Draw(i) => {
                let b = match layer.items.get(*i) {
                    Some(LayerItem::Stroke { geom, offset }) => stroke_bounds(geom, *offset),
                    Some(LayerItem::Image { quad, .. }) => quad_bounds(quad),
                    _ => None,
                };
                if let Some((_, acc)) = open.last_mut() {
                    *acc = join(*acc, b);
                }
            }
            Op::Pop => {
                if let Some((at, acc)) = open.pop() {
                    if let Some(slot) = areas.get_mut(at) {
                        *slot = acc;
                    }
                    if let Some((_, outer)) = open.last_mut() {
                        *outer = join(*outer, acc);
                    }
                }
            }
        }
    }
    areas
}

/// The bounds of an image quad.
fn quad_bounds(quad: &[[f32; 2]; 4]) -> Option<[f64; 4]> {
    quad.iter()
        .map(|&[x, y]| {
            let (x, y) = (f64::from(x), f64::from(y));
            [x, y, x, y]
        })
        .reduce(union)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pens::PenRegistry;
    use crate::vector::{LayerItem, VItem, layers};
    use pl_format::rm::blocks::{Line, Point};
    use pl_format::template::TemplatePrim;

    fn line(tool: u32, color: u32, thickness: f64, pts: &[(f32, f32)]) -> Line {
        Line {
            tool,
            color,
            thickness_scale: thickness,
            starting_length: 0.0,
            points: pts
                .iter()
                .map(|&(x, y)| Point {
                    x,
                    y,
                    speed: 10,
                    width: 24,
                    direction: 0,
                    pressure: 200,
                })
                .collect(),
            argb: None,
            move_id: None,
        }
    }

    /// A 200 × 200 unit page (centre-origin x) at 1 pixel per unit: blue paper, then `layer`.
    fn render(items: Vec<LayerItem>) -> Vec<u8> {
        let k = 72.0 / 226.0;
        let plan = layers::plan(
            &items
                .iter()
                .map(|i| matches!(i, LayerItem::Eraser { .. }))
                .collect::<Vec<_>>(),
        );
        let vp = VectorPage {
            size_pt: (200.0 * k, 200.0 * k),
            size_units: (200.0, 200.0),
            to_pt: [k, 0.0, 0.0, k, 100.0 * k, 0.0],
            items: vec![
                VItem::Paper,
                VItem::Prims(vec![TemplatePrim::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 200.0,
                    h: 200.0,
                    stroke: None,
                    fill: Some(0x0000_FFFF),
                }]),
                VItem::Layer(LayerItems { items, plan }),
            ],
        };
        let set = crate::vector::FontSet::default();
        let list = crate::export::raster::record(&vp, &mut Fonts::new(&set), None).unwrap();
        crate::export::raster::rgba(&list, 200, 200, 1.0 / k)
            .unwrap()
            .data
    }

    fn px(data: &[u8], x: usize, y: usize) -> [u8; 3] {
        let i = (y * 200 + x) * 4;
        [data[i], data[i + 1], data[i + 2]]
    }

    #[test]
    fn an_eraser_shows_the_background_below_its_layer_not_white() {
        let pens = PenRegistry::builtin();
        let stroke = pens
            .geometry(&line(17, 0, 10.0, &[(-80.0, 100.0), (80.0, 100.0)]))
            .unwrap();
        let eraser = pens
            .geometry(&line(6, 0, 10.0, &[(0.0, 20.0), (0.0, 180.0)]))
            .unwrap();
        let data = render(vec![
            LayerItem::Stroke {
                geom: stroke.clone(),
                offset: [0.0, 0.0],
            },
            LayerItem::Eraser {
                geom: eraser.clone(),
                offset: [0.0, 0.0],
            },
        ]);
        assert_eq!(px(&data, 30, 100), [0, 0, 0], "ink away from the eraser");
        assert_eq!(
            px(&data, 100, 100),
            [0, 0, 255],
            "erased: the blue template shows"
        );
        assert_eq!(
            px(&data, 100, 40),
            [0, 0, 255],
            "the eraser alone draws nothing"
        );
        // A stroke after the eraser is not erased by it.
        let data = render(vec![
            LayerItem::Eraser {
                geom: eraser,
                offset: [0.0, 0.0],
            },
            LayerItem::Stroke {
                geom: stroke,
                offset: [0.0, 0.0],
            },
        ]);
        assert_eq!(px(&data, 100, 100), [0, 0, 0]);
    }

    #[test]
    fn a_translucent_stroke_never_darkens_over_itself_and_highlighters_multiply() {
        let pens = PenRegistry::builtin();
        // A shader stroke (opacity 0.1) crossing itself: one fill, one alpha everywhere.
        let shader = pens
            .geometry(&line(
                23,
                0,
                2.0,
                &[(-60.0, 60.0), (60.0, 140.0), (60.0, 60.0), (-60.0, 140.0)],
            ))
            .unwrap();
        let data = render(vec![LayerItem::Stroke {
            geom: shader,
            offset: [0.0, 0.0],
        }]);
        let crossing = px(&data, 100, 100);
        let single = px(&data, 160, 100);
        assert_eq!(crossing, single, "the crossing is no darker than one pass");
        assert_ne!(single, [0, 0, 255], "the stroke shows");
        assert_eq!(
            single[2], 230,
            "black at 0.1 multiplied over blue: 255 × 0.9"
        );
    }

    #[test]
    fn grained_pens_vary_and_the_grain_budget_is_bounded() {
        let pens = PenRegistry::builtin();
        // A wide pencil stroke on white paper: its pixels vary with the grain.
        let pencil = pens
            .geometry(&line(14, 0, 2.0, &[(-80.0, 100.0), (80.0, 100.0)]))
            .unwrap();
        assert!(pencil.grain > 0.0);
        let data = render(vec![LayerItem::Stroke {
            geom: pencil,
            offset: [0.0, 0.0],
        }]);
        let row: std::collections::BTreeSet<[u8; 3]> =
            (40..160).map(|x| px(&data, x, 100)).collect();
        assert!(
            row.len() > 3,
            "grain varies along the stroke: {}",
            row.len()
        );
        const {
            assert!(
                GRAIN_BUDGET_PX >= 2 * 1404 * 1872,
                "two full note pages of grain fit"
            )
        };
    }

    #[test]
    fn an_image_lands_on_its_quad_the_right_way_up() {
        // A 2 × 2 PNG: red, green on top; blue, white below.
        let mut pix = Pixmap::new_with_w_h(&Colorspace::device_rgb(), 2, 2, false).unwrap();
        pix.samples_mut()[..6].copy_from_slice(&[255, 0, 0, 0, 255, 0]);
        let stride = pix.stride() as usize;
        pix.samples_mut()[stride..stride + 6].copy_from_slice(&[0, 0, 255, 255, 255, 255]);
        let mut png = Vec::new();
        pix.write_to(&mut png, mupdf::ImageFormat::PNG).unwrap();
        let quad = [[-60.0, 40.0], [60.0, 40.0], [60.0, 160.0], [-60.0, 160.0]];
        let data = render(vec![LayerItem::Image {
            quad,
            png: std::sync::Arc::from(png),
        }]);
        // Page x = 100 + unit x: the image spans pixels 40..160 both ways.
        assert_eq!(px(&data, 60, 60), [255, 0, 0], "top left");
        assert_eq!(px(&data, 140, 60), [0, 255, 0], "top right");
        assert_eq!(px(&data, 60, 140), [0, 0, 255], "bottom left");
        assert_eq!(px(&data, 140, 140), [255, 255, 255], "bottom right");
        assert_eq!(px(&data, 20, 20), [0, 0, 255], "the template outside it");
    }

    #[test]
    fn a_mask_over_ink_off_the_page_and_ink_beyond_f32_ranges_render() {
        let pens = PenRegistry::builtin();
        let off = pens
            .geometry(&line(17, 0, 2.0, &[(5000.0, 100.0), (6000.0, 100.0)]))
            .unwrap();
        let huge = pens
            .geometry(&line(17, 0, 4.0, &[(-3.0e38, 100.0), (3.0e38, 100.0)]))
            .unwrap();
        let eraser = pens
            .geometry(&line(6, 0, 10.0, &[(0.0, 20.0), (0.0, 180.0)]))
            .unwrap();
        let data = render(vec![
            LayerItem::Stroke {
                geom: off,
                offset: [0.0, 0.0],
            },
            LayerItem::Eraser {
                geom: eraser.clone(),
                offset: [0.0, 0.0],
            },
            LayerItem::Stroke {
                geom: huge,
                offset: [0.0, 0.0],
            },
            LayerItem::Eraser {
                geom: eraser,
                offset: [0.0, 0.0],
            },
        ]);
        assert_eq!(
            px(&data, 30, 100),
            [0, 0, 0],
            "the huge stroke crosses the page"
        );
        assert_eq!(
            px(&data, 100, 100),
            [0, 0, 255],
            "and is erased in the middle"
        );
        assert_eq!(px(&data, 30, 30), [0, 0, 255]);
    }

    #[test]
    fn mask_areas_cover_what_each_mask_holds() {
        let pens = PenRegistry::builtin();
        let at = |x: f32| {
            pens.geometry(&line(17, 0, 2.0, &[(x, 10.0), (x + 10.0, 10.0)]))
                .unwrap()
        };
        let items = vec![
            LayerItem::Stroke {
                geom: at(0.0),
                offset: [0.0, 0.0],
            },
            LayerItem::Eraser {
                geom: at(500.0),
                offset: [0.0, 0.0],
            },
            LayerItem::Stroke {
                geom: at(100.0),
                offset: [0.0, 0.0],
            },
            LayerItem::Eraser {
                geom: at(500.0),
                offset: [0.0, 0.0],
            },
        ];
        let plan = layers::plan(&[false, true, false, true]);
        let areas = mask_areas(&LayerItems { items, plan });
        // BeginMask(3) holds strokes 0 and 2; BeginMask(1) holds stroke 0.
        let outer = areas[0].unwrap();
        let inner = areas[1].unwrap();
        assert!(outer[0] < 0.0 && outer[2] > 110.0);
        assert!(inner[0] < 0.0 && inner[2] < 20.0);
        assert!(areas[2..].iter().all(Option::is_none));
    }
}
