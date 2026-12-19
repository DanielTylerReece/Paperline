// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replays a [`VectorPage`] into a MuPDF [`Device`]: a display list for PNG, SVG, thumbnails and
//! goldens (spec §8.1, §8.4, §8.10). Task C10a.
//!
//! - A stroke is one isolated knockout group holding one nonzero fill per run of its colour, so
//!   no part of a stroke darkens another part of it (spec §8.4), composited with its pen's blend
//!   (multiply for the highlighter and shader). A stroke whose runs are all opaque, normal and
//!   grainless is filled without a group: knockout and source-over give the same pixels there.
//!   Capsules stream straight into MuPDF paths ([`PathSink`]).
//! - A grained pen is drawn under a luminosity mask holding the page's [`grain`](super::grain)
//!   image for its strength, created once per replay and clipped to the stroke's area.
//! - Erasers follow each layer's plan (`LayerItems::plan`): each mask is white with the eraser
//!   shapes black (luminosity 0 removes), so what an eraser removes shows the layers, template
//!   or PDF below, never white. Masks nest at most `mask_depth` deep (review I1: each open mask
//!   costs MuPDF's draw device a raster layer).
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
use crate::export::asset;
use crate::ink::{Blend, HighlightRect, PAGE_INK_BUDGET};
use crate::pens::models::StrokeGeom;
use crate::vector::scene::BYTES_PER_SEGMENT;
use crate::vector::text::{Fonts, draw_lines};
use crate::vector::{
    CLIP_MARGIN, COORD_LIMIT, ClipBox, Cmd, LayerItem, LayerItems, Outline, PathSink, VItem,
    VectorPage, emit_eraser, emit_run, grain, highlight_outline, layers::Op, prim_shape, rgb_alpha,
    run_ranges, stroke_bounds, union,
};

/// Most pixels an image asset may declare (64 Mi): MuPDF decodes a PNG whole whatever its drawn
/// size, so a larger one is left out (debug log).
pub(crate) const MAX_IMAGE_PX: u64 = 1 << 26;

/// Most eraser segments one replay fills into masks: [`PAGE_INK_BUDGET`] measured at
/// [`BYTES_PER_SEGMENT`] (about 121,000 fills, the controller's figure). An exact plan that would
/// pass it merges masks instead (`layers::plan_within`) and the result is flagged `approximated`.
pub(crate) const MASK_WORK_BUDGET: u64 = PAGE_INK_BUDGET / BYTES_PER_SEGMENT;

/// Replays `vp` into `dev`: `ctm` maps points to the device (identity for a display list), `src`
/// is the source document when `vp.needs_source()`, `fonts` the call's typed-text faces, and
/// eraser masks nest at most `mask_depth` deep (`MAX_MASKS` for vector targets; a raster passes
/// what its size allows). Runs on the caller's thread; never on the GUI thread.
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
    mask_depth: usize,
) -> Result<ReplayStats, RenderError> {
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
        to_pt: vp.to_pt,
        grain_images: Vec::new(),
        mask_depth,
        mask_work_left: MASK_WORK_BUDGET,
        stats: ReplayStats::default(),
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
    Ok(r.stats)
}

/// What a replay did, for its callers' checks and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ReplayStats {
    /// Grain images created (one per grain strength drawn).
    pub(crate) grain_images: usize,
    /// The deepest nesting of eraser masks opened.
    pub(crate) max_masks: usize,
    /// Layers whose exact eraser plan was over the work budget and merged its masks.
    pub(crate) merged_layers: usize,
    /// Image assets left out for declaring more than [`MAX_IMAGE_PX`] pixels.
    pub(crate) oversized_images: usize,
    /// Image assets left out because they do not decode, or are not PNG or JPEG by their first
    /// bytes (never decoded).
    pub(crate) undecodable_images: usize,
}

impl ReplayStats {
    /// Something was left out or merged to stay within a budget (merged eraser masks, an
    /// oversized image): with `VectorPage::truncated`, [`crate::export::RgbaImage::approximated`].
    /// An image that does not decode does not count there: it is no reason to draw a thumbnail again
    /// each time. Exported files say more precisely what is wrong (`crate::export::Flaws`).
    pub(crate) fn approximated(&self) -> bool {
        self.merged_layers > 0 || self.oversized_images > 0
    }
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
    to_pt: [f32; 6],
    /// The page's grain image for each strength drawn so far (strength bits, image, units per
    /// pixel).
    grain_images: Vec<(u32, Image, f32)>,
    /// How deep eraser masks may nest.
    mask_depth: usize,
    /// Eraser segments still allowed in masks.
    mask_work_left: u64,
    stats: ReplayStats,
}

/// A MuPDF path built through [`PathSink`]; the first MuPDF error is kept for [`MuPath::finish`].
struct MuPath {
    path: Path,
    empty: bool,
    error: Option<mupdf::Error>,
}

impl MuPath {
    fn new() -> Result<MuPath, RenderError> {
        Ok(MuPath {
            path: Path::new()?,
            empty: true,
            error: None,
        })
    }

    /// The path, `None` when nothing was added, or the first error.
    fn finish(self) -> Result<Option<Path>, RenderError> {
        match self.error {
            Some(e) => Err(e.into()),
            None => Ok((!self.empty).then_some(self.path)),
        }
    }
}

impl PathSink for MuPath {
    fn push(&mut self, cmd: Cmd) {
        if self.error.is_some() {
            return;
        }
        self.empty = false;
        let done = match cmd {
            Cmd::Move([x, y]) => self.path.move_to(x, y),
            Cmd::Line([x, y]) => self.path.line_to(x, y),
            Cmd::Curve([ax, ay], [bx, by], [x, y]) => self.path.curve_to(ax, ay, bx, by, x, y),
            Cmd::Close => self.path.close(),
        };
        if let Err(e) = done {
            self.error = Some(e);
        }
    }
}

/// `outline` as a MuPDF path.
fn path(outline: &Outline) -> Result<Path, RenderError> {
    let mut p = MuPath::new()?;
    for &c in &outline.cmds {
        p.push(c);
    }
    p.finish()?.map_or_else(|| Ok(Path::new()?), Ok)
}

impl Replay<'_> {
    /// Fills `outline` (nonzero) through `m` with `rgba`.
    fn fill(&self, outline: &Outline, m: &Matrix, rgba: u32) -> Result<(), RenderError> {
        if outline.is_empty() {
            return Ok(());
        }
        self.fill_path(&path(outline)?, m, rgba)
    }

    /// Fills `path` (nonzero) through `m` with `rgba`.
    fn fill_path(&self, path: &Path, m: &Matrix, rgba: u32) -> Result<(), RenderError> {
        let (rgb, alpha) = rgb_alpha(rgba);
        self.dev
            .fill_path(path, false, m, &self.rgb, &rgb, alpha, self.cp)?;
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

    /// One layer by its plan at this replay's mask depth. Each mask covers what is drawn under
    /// it (the union of those items' bounds, clipped to the page), so a rasterised mask costs
    /// only that area.
    fn layer(&mut self, layer: &LayerItems) -> Result<(), RenderError> {
        let plan = layer.plan(self.mask_depth, self.mask_work_left);
        if !plan.exact {
            self.stats.merged_layers += 1;
            tracing::warn!(
                layer = layer.index,
                blocks = plan.blocks,
                fills = plan.exact_cost,
                budget = self.mask_work_left,
                "eraser masks over their work budget; merged (later ink may be over-erased)"
            );
        }
        self.mask_work_left = self.mask_work_left.saturating_sub(plan.cost);
        let areas = mask_areas(layer, &plan.ops);
        let mut depth = 0_usize;
        for (op, area) in plan.ops.iter().zip(&areas) {
            match op {
                Op::BeginMask(ids) => {
                    depth += 1;
                    self.stats.max_masks = self.stats.max_masks.max(depth);
                    let area = area
                        .and_then(|b| self.units_rect(b))
                        .unwrap_or_else(|| Rect::new(0.0, 0.0, 0.0, 0.0).transform(&self.ctm));
                    self.dev
                        .begin_mask(area, true, &self.rgb, &[1.0, 1.0, 1.0], self.cp)?;
                    for item in ids.iter().filter_map(|&i| layer.items.get(i)) {
                        if let LayerItem::Eraser { geom, offset } = item {
                            let mut p = MuPath::new()?;
                            emit_eraser(&mut p, geom, *offset, &self.clip);
                            if let Some(p) = p.finish()? {
                                self.fill_path(&p, &self.units, 0x0000_00FF)?;
                            }
                        }
                    }
                    self.dev.end_mask(None)?;
                }
                Op::Draw(i) => match layer.items.get(*i) {
                    Some(LayerItem::Stroke { geom, offset }) => self.stroke(geom, *offset)?,
                    Some(LayerItem::Image { quad, png }) => self.image(quad, png)?,
                    Some(LayerItem::Eraser { .. }) | None => {}
                },
                Op::Pop => {
                    depth = depth.saturating_sub(1);
                    self.dev.pop_clip()?;
                }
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
        let mut runs: Vec<(u32, Path)> = Vec::new();
        for (rgba, range) in run_ranges(g) {
            let mut p = MuPath::new()?;
            emit_run(&mut p, g, offset, &self.clip, range);
            if let Some(p) = p.finish()? {
                runs.push((rgba, p));
            }
        }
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
            for (rgba, p) in &runs {
                self.fill_path(p, &self.units, *rgba)?;
            }
            return Ok(());
        }
        self.dev
            .begin_group(area, &self.rgb, true, true, blend, 1.0)?;
        if grained {
            self.grain_mask(g.grain, area)?;
        }
        for (rgba, p) in &runs {
            self.fill_path(p, &self.units, *rgba)?;
        }
        if grained {
            self.dev.pop_clip()?;
        }
        self.dev.end_group()?;
        Ok(())
    }

    /// Opens a luminosity mask over `area` holding the page's grain image for `strength`.
    fn grain_mask(&mut self, strength: f32, area: Rect) -> Result<(), RenderError> {
        let key = strength.to_bits();
        let at = match self.grain_images.iter().position(|(k, ..)| *k == key) {
            Some(at) => at,
            None => {
                let (image, upp) = self.grain_image(strength)?;
                self.grain_images.push((key, image, upp));
                self.stats.grain_images += 1;
                self.grain_images.len() - 1
            }
        };
        let Some((_, image, upp)) = self.grain_images.get(at) else {
            return Ok(());
        };
        let p = &self.page_units;
        let (w, h) = (image.width() as f32 * upp, image.height() as f32 * upp);
        let mut m = Matrix::new(w, 0.0, 0.0, h, p.x0 as f32, p.y0 as f32);
        m.concat(self.units.clone());
        self.dev
            .begin_mask(area, true, &self.rgb, &[1.0, 1.0, 1.0], self.cp)?;
        self.dev.fill_image(image, &m, 1.0, self.cp)?;
        self.dev.end_mask(None)?;
        Ok(())
    }

    /// The grain of `strength` over the whole page: one pixel per page unit, or coarser for a
    /// page larger than `grain::IMAGE_PX` in units (interpolated when drawn): `grain::grid`.
    fn grain_image(&self, strength: f32) -> Result<(Image, f32), RenderError> {
        let p = &self.page_units;
        let (w, h) = (p.x1 - p.x0, p.y1 - p.y0);
        let (upp, pw, ph) = grain::grid(w, h);
        let (pw, ph) = (pw as u32, ph as u32);
        let grey = grain::mask_pixels(p.x0 as f32, p.y0 as f32, pw, ph, upp as f32, strength);
        let size = |v: u32| i32::try_from(v).map_err(|_| RenderError::MuPdf("grain".into()));
        let mut pix =
            Pixmap::new_with_w_h(&Colorspace::device_gray(), size(pw)?, size(ph)?, false)?;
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
        let mut image = Image::from_pixmap(&pix)?;
        image.set_interpolate(true);
        Ok((image, upp as f32))
    }

    /// An image placed on the parallelogram of its quad's first three corners. Only a PNG or JPEG
    /// is decoded: an asset that does not begin with the PNG signature or the JPEG start is refused
    /// by its first bytes and never reaches MuPDF (G52). One refused so or that does not decode, or
    /// that has a corner beyond [`COORD_LIMIT`], is left out (debug log, ids never logged; the first
    /// two kinds are counted in `undecodable_images`);
    /// one that declares more than [`MAX_IMAGE_PX`] pixels is left out, counted in
    /// `oversized_images` and logged as a warning with its size only.
    fn image(&mut self, quad: &[[f32; 2]; 4], png: &[u8]) -> Result<(), RenderError> {
        let near = |v: f32| f64::from(v.abs()) <= COORD_LIMIT;
        if !quad.iter().flatten().all(|&v| near(v)) {
            tracing::debug!("image placement outside the drawable range; not drawn");
            return Ok(());
        }
        if !asset::is_png_or_jpeg(png) {
            self.stats.undecodable_images += 1;
            tracing::debug!("image asset is neither PNG nor JPEG; not decoded or drawn");
            return Ok(());
        }
        let Ok(image) = Image::from_bytes(png) else {
            self.stats.undecodable_images += 1;
            tracing::debug!("image asset does not decode; not drawn");
            return Ok(());
        };
        if u64::from(image.width()) * u64::from(image.height()) > MAX_IMAGE_PX {
            // A resource cap, like the page budget: the result says so (`RgbaImage::approximated`,
            // `ExportedFile::incomplete`).
            self.stats.oversized_images += 1;
            tracing::warn!(
                width = image.width(),
                height = image.height(),
                limit = MAX_IMAGE_PX,
                "image asset over its pixel limit; not drawn"
            );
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
pub(crate) fn mask_areas(layer: &LayerItems, plan: &[Op]) -> Vec<Option<[f64; 4]>> {
    let mut areas = vec![None; plan.len()];
    let mut open: Vec<(usize, Option<[f64; 4]>)> = Vec::new();
    let join = |a: Option<[f64; 4]>, b: Option<[f64; 4]>| match (a, b) {
        (Some(a), Some(b)) => Some(union(a, b)),
        (a, b) => a.or(b),
    };
    for (k, op) in plan.iter().enumerate() {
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
    use crate::vector::layers::MAX_MASKS;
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
        render_at(items, MAX_MASKS).0
    }

    /// [`render`] with eraser masks at most `depth` deep, and what the replay reported.
    fn render_at(items: Vec<LayerItem>, depth: usize) -> (Vec<u8>, ReplayStats) {
        let k = 72.0 / 226.0;
        let vp = VectorPage {
            size_pt: (200.0 * k, 200.0 * k),
            size_units: (200.0, 200.0),
            to_pt: [k, 0.0, 0.0, k, 100.0 * k, 0.0],
            items: vec![
                VItem::Paper,
                VItem::Prims(
                    vec![TemplatePrim::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 200.0,
                        h: 200.0,
                        stroke: None,
                        fill: Some(0x0000_FFFF),
                    }]
                    .into(),
                ),
                VItem::Layer(LayerItems { index: 0, items }),
            ],
            truncated: false,
        };
        let set = crate::vector::FontSet::default();
        let (list, stats) =
            crate::export::raster::record(&vp, &mut Fonts::new(&set), None, depth).unwrap();
        let data = crate::export::raster::rgba(&list, 200, 200, 1.0 / k)
            .unwrap()
            .data;
        (data, stats)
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
        // A yellow shader stroke (opacity 0.1) crossing itself over blue: one fill, one alpha
        // everywhere, and multiplied: yellow × blue has no red or green, where Normal would give
        // about 26 of each (review I4).
        let mut yellow = line(
            23,
            9,
            2.0,
            &[(-60.0, 60.0), (60.0, 140.0), (60.0, 60.0), (-60.0, 140.0)],
        );
        yellow.argb = Some(0xFFFF_FF00);
        let shader = pens.geometry(&yellow).unwrap();
        let data = render(vec![LayerItem::Stroke {
            geom: shader,
            offset: [0.0, 0.0],
        }]);
        let crossing = px(&data, 100, 100);
        let single = px(&data, 160, 100);
        assert_eq!(crossing, single, "the crossing is no darker than one pass");
        assert_eq!(
            &single[..2],
            &[0, 0],
            "multiplied: no red or green: {single:?}"
        );
        assert!(
            (228..=231).contains(&single[2]),
            "blue × (1 − 0.1): {single:?}"
        );
    }

    #[test]
    fn an_off_axis_highlighter_keeps_its_square_cap_corners() {
        // A 45° highlighter (radius 7.5) ending at (50, 50): its square cap reaches r·√2 past the
        // end along x, beyond a box padded by r (review I3).
        let pens = PenRegistry::builtin();
        let marker = pens
            .geometry(&line(18, 9, 2.0, &[(-50.0, 150.0), (50.0, 50.0)]))
            .unwrap();
        let data = render(vec![LayerItem::Stroke {
            geom: marker,
            offset: [0.0, 0.0],
        }]);
        // Unit (58.5, 49.5): 6.4 along the stroke past its end and 5.7 to the side, inside the
        // cap; pixel column 158 (x from the centre at 100).
        let corner = px(&data, 158, 49);
        assert_eq!(&corner[..2], &[0, 0], "{corner:?}");
        assert!(corner[2] < 200, "the cap corner is drawn: {corner:?}");
        assert_eq!(px(&data, 165, 40), [0, 0, 255], "outside the cap");
    }

    #[test]
    fn grained_strokes_share_one_grain_image_per_strength() {
        let pens = PenRegistry::builtin();
        let items: Vec<LayerItem> = (0..40)
            .map(|k| LayerItem::Stroke {
                geom: pens
                    .geometry(&line(
                        14,
                        0,
                        2.0,
                        &[(-90.0, 5.0 + k as f32 * 4.5), (90.0, 5.0 + k as f32 * 4.5)],
                    ))
                    .unwrap(),
                offset: [0.0, 0.0],
            })
            .collect();
        let (_, stats) = render_at(items, MAX_MASKS);
        assert_eq!(
            stats.grain_images, 1,
            "one page-sized image for the pencil's strength"
        );
    }

    #[test]
    fn eraser_masks_never_nest_deeper_than_asked_and_stay_exact() {
        // A at y = 100, eraser at x = −50, B at y = 60, eraser at x = 50: A loses both crossings,
        // B only the second (an eraser removes only earlier ink of its layer).
        let pens = PenRegistry::builtin();
        let stroke = |y: f32| LayerItem::Stroke {
            geom: pens
                .geometry(&line(17, 0, 10.0, &[(-90.0, y), (90.0, y)]))
                .unwrap(),
            offset: [0.0, 0.0],
        };
        let eraser = |x: f32| LayerItem::Eraser {
            geom: pens
                .geometry(&line(6, 0, 10.0, &[(x, 20.0), (x, 180.0)]))
                .unwrap(),
            offset: [0.0, 0.0],
        };
        let items = || vec![stroke(100.0), eraser(-50.0), stroke(60.0), eraser(50.0)];
        let (nested, deep) = render_at(items(), MAX_MASKS);
        let (flat, shallow) = render_at(items(), 1);
        assert_eq!(deep.max_masks, 2);
        assert_eq!(shallow.max_masks, 1, "never deeper than asked");
        assert!(nested == flat, "the same pixels at either depth");
        assert_eq!(
            px(&flat, 50, 100),
            [0, 0, 255],
            "A erased by the first eraser"
        );
        assert_eq!(px(&flat, 150, 100), [0, 0, 255], "and by the second");
        assert_eq!(px(&flat, 50, 60), [0, 0, 0], "B is above the first eraser");
        assert_eq!(px(&flat, 150, 60), [0, 0, 255], "B erased by the second");
    }

    #[test]
    fn grained_pens_vary_with_the_grain() {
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
                grain::IMAGE_PX >= 1404.0 * 1872.0,
                "a note page of grain at 1 px per unit"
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

    /// A PNG that declares `w × h` pixels (IHDR, an empty IDAT and IEND, CRCs right): only its
    /// header is ever read.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFF_u32;
            for &b in bytes {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut out = (data.len() as u32).to_be_bytes().to_vec();
            let mut body = kind.to_vec();
            body.extend_from_slice(data);
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc(&body).to_be_bytes());
            out
        };
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(
            b"IDAT",
            &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        ));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    #[test]
    fn an_image_over_its_size_cap_is_left_out_and_counted() {
        let quad = [[-60.0, 40.0], [60.0, 40.0], [60.0, 160.0], [-60.0, 160.0]];
        let image = |w, h| LayerItem::Image {
            quad,
            png: std::sync::Arc::from(png_header(w, h)),
        };
        // 9,000 × 9,000 = 81 M pixels, over the 64 Mi cap: left out, and the replay says so.
        let (data, stats) = render_at(vec![image(9000, 9000)], MAX_MASKS);
        assert_eq!(stats.oversized_images, 1);
        assert_eq!(px(&data, 100, 100), [0, 0, 255], "not drawn");
        // 4 × 4 is within the cap: not counted (it then fails to decode at draw time, which the
        // display list swallows).
        let (_, stats) = render_at(vec![image(4, 4)], MAX_MASKS);
        assert_eq!(stats.oversized_images, 0);
    }

    #[test]
    fn an_image_neither_png_nor_jpeg_is_left_out_and_counted() {
        // A 2 × 2 binary PPM (P6), which MuPDF reads: red, green on top; blue, white below.
        let pixels = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let mut ppm = b"P6\n2 2\n255\n".to_vec();
        ppm.extend(pixels);
        let image = Image::from_bytes(&ppm).unwrap();
        assert_eq!((image.width(), image.height()), (2, 2), "MuPDF reads it");
        let quad = [[-60.0, 40.0], [60.0, 40.0], [60.0, 160.0], [-60.0, 160.0]];
        let (data, stats) = render_at(
            vec![LayerItem::Image {
                quad,
                png: std::sync::Arc::from(ppm),
            }],
            MAX_MASKS,
        );
        assert_eq!(
            (px(&data, 60, 60), px(&data, 140, 60)),
            ([0, 0, 255], [0, 0, 255]),
            "not drawn: the template shows"
        );
        assert_eq!(stats.undecodable_images, 1, "{stats:?}");
        assert!(
            !stats.approximated(),
            "a page without it is no approximation"
        );
        // Positive control: the same pixels as a PNG are drawn where the PPM was not.
        let png = {
            let rgb = mupdf::Colorspace::device_rgb();
            let mut pix = mupdf::Pixmap::new_with_w_h(&rgb, 2, 2, false).unwrap();
            let stride = usize::try_from(pix.stride()).unwrap();
            for (y, row) in pixels.chunks(6).enumerate() {
                pix.samples_mut()[y * stride..y * stride + 6].copy_from_slice(row);
            }
            let mut png = Vec::new();
            pix.write_to(&mut png, mupdf::ImageFormat::PNG).unwrap();
            png
        };
        let (data, stats) = render_at(
            vec![LayerItem::Image {
                quad,
                png: std::sync::Arc::from(png),
            }],
            MAX_MASKS,
        );
        assert_eq!(stats.undecodable_images, 0, "{stats:?}");
        assert_eq!(
            (px(&data, 60, 60), px(&data, 140, 60)),
            ([255, 0, 0], [0, 255, 0]),
            "drawn: red and green on top"
        );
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
        let areas = mask_areas(&LayerItems { index: 0, items }, &plan);
        // BeginMask(3) holds strokes 0 and 2; BeginMask(1) holds stroke 0.
        let outer = areas[0].unwrap();
        let inner = areas[1].unwrap();
        assert!(outer[0] < 0.0 && outer[2] > 110.0);
        assert!(inner[0] < 0.0 && inner[2] < 20.0);
        assert!(areas[2..].iter().all(Option::is_none));
    }
}
