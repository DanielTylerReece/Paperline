// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pen formulas (spec §8.5, research note R4 §2.2: rmc `writing_tools.py`, MIT): each model
//! turns a `.rm` line into a chain of capsules ([`StrokeGeom`]). Task C5.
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

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::Arc;

use pl_format::rm::blocks::{Line, Point};
use pl_format::rm::scene::LineView;

use crate::ink::{Blend, MeshBuilder};
use crate::pens::config::PenConfig;
use crate::pens::palette;
use crate::pens::{InkClass, PenModel};

/// Widest stroke any pen draws, page units (about two thirds of a page's width). Hostile point
/// widths, thicknesses or parameters can make a formula's width enormous or infinite (the
/// mechanical pencil's `thickness²` overflows `f32` at a thickness of about 2e19); capping it keeps
/// every radius finite, so outline offsets (Task C6) and the corners of every bounding box stay
/// finite. A box's width or height can still overflow to infinity for a stroke whose points span
/// about ±3e38; consumers treat such a box as "everything". No real pen comes near the cap.
pub(crate) const MAX_WIDTH: f32 = 1024.0;

/// One capsule of a stroke: from `p0` (radius `r0`) to `p1` (radius `r1`), colour of its start point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Seg {
    pub(crate) p0: [f32; 2],
    pub(crate) p1: [f32; 2],
    pub(crate) r0: f32,
    pub(crate) r1: f32,
    pub(crate) rgba: u32,
}

/// How a translucent stroke's outline ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cap {
    Round,
    Square,
}

/// A stroke turned into geometry by its pen model.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StrokeGeom {
    pub(crate) class: InkClass,
    pub(crate) blend: Blend,
    pub(crate) cap: Cap,
    /// 0..=1 grain strength, sampled in page space by the shader and by the CPU path.
    pub(crate) grain: f32,
    /// Erase area: fill the points' polygon instead of stroking them.
    pub(crate) area: bool,
    pub(crate) segs: Vec<Seg>,
}

/// Which of the eleven models a tool id selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ballpoint,
    Fineliner,
    Marker,
    Pencil,
    Mechanical,
    Paintbrush,
    Calligraphy,
    Highlighter,
    Shader,
    Eraser,
    EraseArea,
}

/// The resolved parameters of every pen; one `Pen` per kind is handed out as `&dyn PenModel`.
#[derive(Debug)]
pub(crate) struct Pens {
    cfg: Arc<PenConfig>,
    by_tool: HashMap<u32, Kind>,
    pens: Vec<Pen>,
}

/// One pen model: its kind and the shared parameters.
#[derive(Debug)]
pub(crate) struct Pen {
    kind: Kind,
    cfg: Arc<PenConfig>,
}

impl Kind {
    const ALL: [Kind; 11] = [
        Kind::Ballpoint,
        Kind::Fineliner,
        Kind::Marker,
        Kind::Pencil,
        Kind::Mechanical,
        Kind::Paintbrush,
        Kind::Calligraphy,
        Kind::Highlighter,
        Kind::Shader,
        Kind::Eraser,
        Kind::EraseArea,
    ];

    /// The tool ids the file gives this pen.
    fn tools(self, cfg: &PenConfig) -> &[u32] {
        match self {
            Kind::Ballpoint => &cfg.ballpoint.tools,
            Kind::Fineliner => &cfg.fineliner.tools,
            Kind::Marker => &cfg.marker.tools,
            Kind::Pencil => &cfg.pencil.tools,
            Kind::Mechanical => &cfg.mechanical_pencil.tools,
            Kind::Paintbrush => &cfg.paintbrush.tools,
            Kind::Calligraphy => &cfg.calligraphy.tools,
            Kind::Highlighter => &cfg.highlighter.tools,
            Kind::Shader => &cfg.shader.tools,
            Kind::Eraser => &cfg.eraser.tools,
            Kind::EraseArea => &cfg.erase_area.tools,
        }
    }
}

impl Pens {
    pub(crate) fn new(cfg: &PenConfig) -> Pens {
        let cfg = Arc::new(cfg.clone());
        let mut by_tool = HashMap::new();
        for kind in Kind::ALL {
            for &tool in kind.tools(&cfg) {
                // `PenConfig::parse` refuses a tool id used twice; the first pen keeps it anyway.
                by_tool.entry(tool).or_insert(kind);
            }
        }
        let pens = Kind::ALL
            .iter()
            .map(|&kind| Pen {
                kind,
                cfg: Arc::clone(&cfg),
            })
            .collect();
        Pens { cfg, by_tool, pens }
    }

    /// The parameter file's version.
    pub(crate) fn version(&self) -> u32 {
        self.cfg.version
    }

    pub(crate) fn geometry(&self, line: &Line) -> Option<StrokeGeom> {
        geometry_with(&self.cfg, *self.by_tool.get(&line.tool)?, line)
    }

    pub(crate) fn pen(&self, tool: u32) -> Option<&Pen> {
        let kind = *self.by_tool.get(&tool)?;
        self.pens.iter().find(|p| p.kind == kind)
    }

    /// A GlyphRange highlight's colour: colour code `code` (or `argb`) with the highlighter's opacity,
    /// rounded like the highlighter's own strokes (Task C6).
    pub(crate) fn highlight_rgba(&self, code: u32, argb: Option<u32>) -> u32 {
        with_opacity(palette::rgba(code, argb), self.cfg.highlighter.opacity)
    }
}

impl PenModel for Pen {
    fn class(&self) -> InkClass {
        style(&self.cfg, self.kind).class
    }

    fn emit(&self, line: &LineView<'_>, out: &mut MeshBuilder) {
        let style = style(&self.cfg, self.kind);
        // Segment lists are charged against the page budget before they are built (at most one
        // segment per point), so a stroke the page cannot hold is refused first.
        let points = line.line.points.len();
        if style.class == InkClass::Translucent || style.area {
            // Held by the builder until its run closes: a list of exactly this stroke's size.
            let Some(mut segs) = out.segments(points) else {
                return;
            };
            if fill_segs(&self.cfg, self.kind, line.line, &mut segs) {
                out.queue(style.geom(segs));
            } else {
                out.give_back(segs);
            }
        } else {
            // Capsules become vertices at once: the builder's list is reused stroke after stroke.
            let Some(mut segs) = out.scratch_for(points) else {
                return;
            };
            if fill_segs(&self.cfg, self.kind, line.line, &mut segs) {
                let g = style.geom(segs);
                out.push_capsules(&g);
                segs = g.segs;
            }
            out.restore_scratch(segs);
        }
    }
}

/// Thickness used when a line's `thickness_scale` is not a finite positive number: the fixtures'
/// Medium preset [I].
const DEFAULT_THICKNESS: f32 = 2.0;

/// Colour of eraser geometry. `DestinationOut` reads only alpha, and an eraser removes ink fully
/// whatever colour code its line carries [I].
const ERASER_RGBA: u32 = 0xFFFF_FFFF;

/// Everything about a stroke's geometry except its segments.
#[derive(Debug, Clone, Copy)]
struct Style {
    class: InkClass,
    blend: Blend,
    cap: Cap,
    grain: f32,
    area: bool,
}

impl Style {
    fn geom(self, segs: Vec<Seg>) -> StrokeGeom {
        StrokeGeom {
            class: self.class,
            blend: self.blend,
            cap: self.cap,
            grain: self.grain,
            area: self.area,
            segs,
        }
    }
}

fn style(cfg: &PenConfig, kind: Kind) -> Style {
    let plain = |class, blend, grain| Style {
        class,
        blend,
        cap: Cap::Round,
        grain,
        area: false,
    };
    match kind {
        Kind::Ballpoint | Kind::Fineliner | Kind::Marker | Kind::Calligraphy => {
            plain(InkClass::Capsule, Blend::Normal, 0.0)
        }
        Kind::Mechanical => plain(
            InkClass::Capsule,
            Blend::GrainPencil,
            cfg.mechanical_pencil.grain,
        ),
        Kind::Pencil => plain(InkClass::Translucent, Blend::GrainPencil, cfg.pencil.grain),
        Kind::Paintbrush => plain(
            InkClass::Translucent,
            Blend::GrainBrush,
            cfg.paintbrush.grain,
        ),
        Kind::Highlighter => Style {
            cap: Cap::Square,
            ..plain(InkClass::Translucent, Blend::Multiply, 0.0)
        },
        Kind::Shader => plain(InkClass::Translucent, Blend::Multiply, 0.0),
        Kind::Eraser => plain(InkClass::Eraser, Blend::DestinationOut, 0.0),
        Kind::EraseArea => Style {
            area: true,
            ..plain(InkClass::Eraser, Blend::DestinationOut, 0.0)
        },
    }
}

/// `line` as `kind` draws it; `None` when it has no finite point.
fn geometry_with(cfg: &PenConfig, kind: Kind, line: &Line) -> Option<StrokeGeom> {
    let mut segs = Vec::new();
    fill_segs(cfg, kind, line, &mut segs).then(|| style(cfg, kind).geom(segs))
}

/// Writes `line`'s capsules into `segs` (cleared first): one per pair of consecutive finite points,
/// or a dot for a single finite point; points with a non-finite coordinate are skipped. False, with
/// `segs` empty, when there is no finite point (or no memory for the list).
fn fill_segs(cfg: &PenConfig, kind: Kind, line: &Line, segs: &mut Vec<Seg>) -> bool {
    segs.clear();
    // At most one segment per point, so the list never outgrows the line it comes from.
    if segs.try_reserve_exact(line.points.len()).is_err() {
        tracing::warn!(
            points = line.points.len(),
            "no memory for a stroke's segments; it is not drawn"
        );
        return false;
    }
    let base = thickness(line.thickness_scale);
    let colour = palette::rgba(line.color, line.argb);
    let pen_cap = match kind {
        Kind::Pencil => cfg.pencil.cap * base,
        _ => MAX_WIDTH,
    };
    let mut last = None;
    let mut prev: Option<([f32; 2], f32, u32)> = None;
    for pt in line
        .points
        .iter()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
    {
        let (raw, rgba) = point(cfg, kind, base, colour, pt, last);
        let width = if kind == Kind::EraseArea {
            0.0
        } else {
            bounded(raw, cfg.min_width, pen_cap)
        };
        last = Some(width);
        let p = [pt.x, pt.y];
        if let Some((p0, r0, c0)) = prev {
            segs.push(Seg {
                p0,
                p1: p,
                r0,
                r1: width / 2.0,
                rgba: c0,
            });
        }
        prev = Some((p, width / 2.0, rgba));
    }
    match prev {
        None => false,
        Some((p, r, rgba)) => {
            if segs.is_empty() {
                segs.push(Seg {
                    p0: p,
                    p1: p,
                    r0: r,
                    r1: r,
                    rgba,
                });
            }
            true
        }
    }
}

/// A line's base width multiplier as `f32`; [`DEFAULT_THICKNESS`] unless finite and positive.
fn thickness(scale: f64) -> f32 {
    let base = scale as f32;
    if base.is_finite() && base > 0.0 {
        base
    } else {
        DEFAULT_THICKNESS
    }
}

/// A formula's width made drawable: at most the pen's own cap (pencil), at least `min_width`, at
/// most [`MAX_WIDTH`]; a NaN (possible only with extreme parameters) draws at `min_width`.
fn bounded(raw: f32, min_width: f32, pen_cap: f32) -> f32 {
    if raw.is_nan() {
        return min_width.min(MAX_WIDTH);
    }
    raw.min(pen_cap).max(min_width).min(MAX_WIDTH)
}

/// One point's full width before [`bounded`] and its `0xRRGGBBAA` colour (spec §8.5 table): `last`
/// is the previous point's bounded width (marker and calligraphy smoothing).
fn point(
    cfg: &PenConfig,
    kind: Kind,
    base: f32,
    colour: u32,
    pt: &Point,
    last: Option<f32>,
) -> (f32, u32) {
    let p = f32::from(pt.pressure) / 255.0;
    let s = f32::from(pt.speed) / 4.0;
    let w = f32::from(pt.width) / 4.0;
    let t = f32::from(pt.direction) * TAU / 255.0;
    match kind {
        Kind::Ballpoint => {
            let b = &cfg.ballpoint;
            let width = b.w0 + b.w_pressure * p + b.w_width * w + b.w_speed * (s / 50.0);
            let intensity = clamp01(b.i0 + b.i_pressure * p + b.i_speed * (s / 35.0));
            let grey = ((intensity - 1.0).abs() * 255.0).min(b.grey_cap);
            (width, lighten(colour, grey / 255.0))
        }
        Kind::Fineliner => (cfg.fineliner.k * base, colour),
        Kind::Marker => {
            let m = &cfg.marker;
            let inner = w - m.tilt * t;
            (m.a * inner + m.smooth * last.unwrap_or(inner), colour)
        }
        Kind::Pencil => {
            let q = &cfg.pencil;
            let width = q.a
                * ((q.base_k * base + q.pressure * p) * w
                    - q.tilt * t.powf(q.tilt_exp)
                    - q.speed * (s / 50.0));
            let opacity = clamp01(clamp01(q.o_pressure * p + q.o_speed * (s / 35.0)) + q.o_offset);
            (width, with_opacity(colour, opacity))
        }
        Kind::Mechanical => (
            base * base,
            with_opacity(colour, cfg.mechanical_pencil.opacity),
        ),
        Kind::Paintbrush => {
            let b = &cfg.paintbrush;
            let width = b.a * ((1.0 + b.pressure * p) * w - b.tilt * t - b.speed * (s / 50.0));
            let intensity = (p.powf(b.l_exp) - b.l_speed * (s / 50.0)) * b.l_gain;
            (width, lighten(colour, 1.0 - clamp01(intensity)))
        }
        Kind::Calligraphy => {
            let c = &cfg.calligraphy;
            let inner = (1.0 + p) * w - c.tilt * t;
            (c.a * inner + c.smooth * last.unwrap_or(inner), colour)
        }
        Kind::Highlighter => (
            cfg.highlighter.width,
            with_opacity(colour, cfg.highlighter.opacity),
        ),
        Kind::Shader => (cfg.shader.width, with_opacity(colour, cfg.shader.opacity)),
        Kind::Eraser => (cfg.eraser.k * base, ERASER_RGBA),
        Kind::EraseArea => (0.0, ERASER_RGBA),
    }
}

/// `x` clamped to 0..=1; NaN gives 0.
fn clamp01(x: f32) -> f32 {
    if x > 0.0 { x.min(1.0) } else { 0.0 }
}

/// Each colour channel moved toward white by `f` (0..=1): `c + (255 − c)·f`; alpha kept.
fn lighten(colour: u32, f: f32) -> u32 {
    let f = clamp01(f);
    if f <= 0.0 {
        return colour;
    }
    let channel = |shift: u32| {
        let c = ((colour >> shift) & 0xFF) as f32;
        byte(c + (255.0 - c) * f) << shift
    };
    channel(24) | channel(16) | channel(8) | (colour & 0xFF)
}

/// `colour` with its alpha multiplied by `opacity` (0..=1).
fn with_opacity(colour: u32, opacity: f32) -> u32 {
    (colour & !0xFF) | byte(clamp01(opacity) * (colour & 0xFF) as f32)
}

/// A 0..=255 channel value as a byte, halves rounded away from zero. The arithmetic is `f32`, so a
/// product that is exactly a half in decimal can land a few ULPs below it: 0.21 × 150 = 31.5 is
/// 31.499998 in `f32`, and plain rounding gets 22 of the 256,256 pairs of a three-decimal opacity
/// and an alpha byte wrong this way. The 1/1024 nudge rounds all of them as documented (the brief's
/// own 0.3, 0.7 and 0.9 × 255 already land exactly on their halves). NaN and negatives give 0.
fn byte(v: f32) -> u32 {
    (v + 0.5 + 1.0 / 1024.0).floor().clamp(0.0, 255.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pens::config::{BUILTIN, PenConfig};
    use pl_format::rm::blocks::{Line, Point};

    fn pt(x: f32, y: f32, pressure: u8, width: u16, speed: u16, direction: u8) -> Point {
        Point {
            x,
            y,
            speed,
            width,
            direction,
            pressure,
        }
    }

    fn line(tool: u32, color: u32, thickness: f64, points: Vec<Point>) -> Line {
        Line {
            tool,
            color,
            thickness_scale: thickness,
            starting_length: 0.0,
            points,
            argb: None,
            move_id: None,
        }
    }

    fn pens() -> Pens {
        Pens::new(&PenConfig::parse(BUILTIN).unwrap())
    }

    fn alpha(rgba: u32) -> u32 {
        rgba & 0xFF
    }

    #[test]
    fn ballpoint_width_follows_pressure_width_and_speed() {
        // p = 1, w = 60/4 = 15, s = 200/4 = 50: 0.5 + 1 + 15 - 0.5 = 16.0
        let g = pens()
            .geometry(&line(
                15,
                0,
                2.0,
                vec![
                    pt(0.0, 0.0, 255, 60, 200, 0),
                    pt(10.0, 0.0, 255, 60, 200, 0),
                ],
            ))
            .unwrap();
        assert_eq!(g.class, InkClass::Capsule);
        assert_eq!(g.segs.len(), 1);
        assert!(
            (g.segs[0].r0 - 8.0).abs() < 1e-4,
            "radius = width / 2: {}",
            g.segs[0].r0
        );
    }

    #[test]
    fn ballpoint_grey_rises_as_pressure_falls_and_is_capped_at_60() {
        let firm = pens()
            .geometry(&line(
                15,
                0,
                2.0,
                vec![pt(0.0, 0.0, 255, 60, 0, 0), pt(1.0, 0.0, 255, 60, 0, 0)],
            ))
            .unwrap();
        assert_eq!(
            firm.segs[0].rgba, 0x0000_00FF,
            "intensity clamps to 1: black"
        );
        let light = pens()
            .geometry(&line(
                15,
                0,
                2.0,
                vec![pt(0.0, 0.0, 51, 60, 0, 0), pt(1.0, 0.0, 51, 60, 0, 0)],
            ))
            .unwrap();
        // intensity 0.5 + 1.2 × 0.2 = 0.74 → |0.74 − 1| × 255 = 66.3 → capped 60.
        assert_eq!(light.segs[0].rgba, 0x3C3C_3CFF);
    }

    #[test]
    fn fineliner_is_constant_1_8_times_thickness() {
        let g = pens()
            .geometry(&line(
                17,
                6,
                2.0,
                vec![pt(0.0, 0.0, 10, 4, 99, 0), pt(5.0, 5.0, 250, 90, 0, 200)],
            ))
            .unwrap();
        assert!(
            (g.segs[0].r0 - 1.8).abs() < 1e-5 && (g.segs[0].r1 - 1.8).abs() < 1e-5,
            "width 3.6"
        );
        assert_eq!(g.segs[0].rgba, 0x4E69_C9FF);
    }

    #[test]
    fn marker_and_calligraphy_smooth_with_the_previous_width() {
        let pts = vec![pt(0.0, 0.0, 128, 40, 0, 0), pt(1.0, 0.0, 128, 80, 0, 0)];
        let g = pens().geometry(&line(16, 0, 2.0, pts)).unwrap();
        // first: w = 10, last starts at 10 → 0.9·10 + 0.1·10 = 10; second: 0.9·20 + 0.1·10 = 19.
        assert!((g.segs[0].r0 - 5.0).abs() < 1e-4 && (g.segs[0].r1 - 9.5).abs() < 1e-4);
        let c = pens()
            .geometry(&line(
                21,
                0,
                2.0,
                vec![pt(0.0, 0.0, 255, 40, 0, 0), pt(1.0, 0.0, 255, 40, 0, 0)],
            ))
            .unwrap();
        // (1 + 1)·10 = 20 → 0.9·20 + 0.1·20 = 20.
        assert!((c.segs[0].r1 - 10.0).abs() < 1e-4);
    }

    #[test]
    fn pencil_is_translucent_grained_capped_and_pressure_opaque() {
        let g = pens()
            .geometry(&line(
                14,
                0,
                2.0,
                vec![pt(0.0, 0.0, 255, 4000, 0, 0), pt(1.0, 0.0, 255, 4000, 0, 0)],
            ))
            .unwrap();
        assert_eq!(
            (g.class, g.blend),
            (InkClass::Translucent, Blend::GrainPencil)
        );
        assert!(
            (g.segs[0].r0 - 10.0).abs() < 1e-4,
            "capped at 10 × base 2.0 → radius 10"
        );
        assert!(g.grain > 0.5);
        // opacity clamp(1.0) − 0.1 = 0.9 → 230 (229.5 rounds up)
        assert_eq!(alpha(g.segs[0].rgba), 230);
    }

    #[test]
    fn mechanical_pencil_is_base_squared_at_0_7() {
        let g = pens()
            .geometry(&line(
                13,
                0,
                1.5,
                vec![pt(0.0, 0.0, 9, 9, 9, 9), pt(2.0, 0.0, 200, 200, 9, 9)],
            ))
            .unwrap();
        assert!((g.segs[0].r0 - 1.125).abs() < 1e-5, "1.5² / 2");
        assert_eq!(alpha(g.segs[0].rgba), 179);
        assert_eq!(g.class, InkClass::Capsule);
    }

    #[test]
    fn paintbrush_lightens_with_low_pressure() {
        let soft = pens()
            .geometry(&line(
                12,
                0,
                2.0,
                vec![pt(0.0, 0.0, 20, 60, 0, 0), pt(1.0, 0.0, 20, 60, 0, 0)],
            ))
            .unwrap();
        let hard = pens()
            .geometry(&line(
                12,
                0,
                2.0,
                vec![pt(0.0, 0.0, 255, 60, 0, 0), pt(1.0, 0.0, 255, 60, 0, 0)],
            ))
            .unwrap();
        assert!(
            soft.segs[0].rgba >> 24 > hard.segs[0].rgba >> 24,
            "softer is lighter"
        );
        assert_eq!(hard.segs[0].rgba, 0x0000_00FF);
        assert_eq!(soft.blend, Blend::GrainBrush);
    }

    #[test]
    fn highlighter_and_shader_are_flat_multiply_with_square_or_round_caps() {
        let mut l = line(
            18,
            9,
            2.0,
            vec![pt(0.0, 0.0, 1, 1, 1, 1), pt(9.0, 0.0, 255, 255, 1, 1)],
        );
        l.argb = Some(0xFF12_3456); // the fixtures' synthetic highlight ARGB
        let h = pens().geometry(&l).unwrap();
        assert_eq!((h.blend, h.cap), (Blend::Multiply, Cap::Square));
        assert!((h.segs[0].r0 - 7.5).abs() < 1e-5);
        assert_eq!(h.segs[0].rgba, 0x1234_5600 | 77);
        let mut s = line(
            23,
            9,
            2.0,
            vec![pt(0.0, 0.0, 1, 1, 1, 1), pt(9.0, 0.0, 1, 1, 1, 1)],
        );
        s.argb = Some(0x80FF_0000);
        let sh = pens().geometry(&s).unwrap();
        assert_eq!(
            alpha(sh.segs[0].rgba),
            13,
            "0.1 × 128/255 × 255 = 12.8 → 13"
        );
        assert_eq!(sh.cap, Cap::Round);
    }

    #[test]
    fn erasers_are_destination_out() {
        let e = pens()
            .geometry(&line(
                6,
                2,
                3.0,
                vec![pt(0.0, 0.0, 9, 9, 9, 9), pt(1.0, 0.0, 9, 9, 9, 9)],
            ))
            .unwrap();
        assert_eq!(
            (e.class, e.blend),
            (InkClass::Eraser, Blend::DestinationOut)
        );
        assert!((e.segs[0].r0 - 3.0).abs() < 1e-5, "2 × 3.0 / 2");
        let a = pens()
            .geometry(&line(
                8,
                2,
                3.0,
                vec![
                    pt(0.0, 0.0, 0, 0, 0, 0),
                    pt(9.0, 0.0, 0, 0, 0, 0),
                    pt(9.0, 9.0, 0, 0, 0, 0),
                ],
            ))
            .unwrap();
        assert!(a.area, "erase area fills its polygon");
    }

    #[test]
    fn widths_never_go_below_min_width_and_single_points_make_a_dot() {
        let g = pens()
            .geometry(&line(15, 0, 2.0, vec![pt(3.0, 4.0, 0, 0, 4000, 0)]))
            .unwrap();
        assert_eq!(g.segs.len(), 1, "a dot");
        assert_eq!((g.segs[0].p0, g.segs[0].p1), ([3.0, 4.0], [3.0, 4.0]));
        assert!(
            (g.segs[0].r0 - 0.25).abs() < 1e-6,
            "min_width 0.5 → radius 0.25"
        );
        assert!(
            pens().geometry(&line(15, 0, 2.0, Vec::new())).is_none(),
            "no points, nothing to draw"
        );
        assert!(
            pens()
                .geometry(&line(9, 0, 2.0, vec![pt(0.0, 0.0, 1, 1, 1, 1)]))
                .is_none(),
            "tool 9 is not a pen"
        );
    }

    #[test]
    fn non_finite_points_are_skipped_not_drawn() {
        let g = pens()
            .geometry(&line(
                17,
                0,
                2.0,
                vec![
                    pt(0.0, 0.0, 1, 1, 1, 1),
                    pt(f32::NAN, 0.0, 1, 1, 1, 1),
                    pt(4.0, 0.0, 1, 1, 1, 1),
                ],
            ))
            .unwrap();
        assert_eq!(g.segs.len(), 1);
        assert_eq!(g.segs[0].p1, [4.0, 0.0]);
    }

    // Tests beyond the brief's eleven.

    // Exact values of every formula row at a mid-range point with non-zero speed and tilt, so each
    // term (pressure, width, tilt, speed) moves the result. Shared inputs: thickness 2.0, width 40
    // (w = 10), speed 140 (s = 35: s/50 = 0.7, s/35 = 1), direction 51 (t = 51 × 2π/255 = 0.4π =
    // 1.256637061). Expected values were computed by hand and checked in f64; tolerance 1e-4 is far
    // below any one term's contribution (the smallest, t's scale 255 vs 256, moves a radius 1e-3).

    #[test]
    fn ballpoint_grey_follows_pressure_and_speed_on_coloured_ink() {
        // A: p = 102/255 = 0.4. Width 0.5 + 1.0·0.4 + 1.0·10 − 0.5·0.7 = 10.55 → r 5.275.
        // Intensity clamp01(0.5 + 1.2·0.4 − 0.1·1) = 0.88 → grey |0.88 − 1|·255 = 30.6 (< 60),
        // f = 0.12. Blue 0x4E69C9 lightened: 78 + 177·0.12 = 99.24 → 0x63; 105 + 150·0.12 = 123 →
        // 0x7B; 201 + 54·0.12 = 207.48 → 0xCF.
        // B: p = 1, s = 0. Width 0.5 + 1 + 10 = 11.5 → r 5.75; intensity clamps to 1: unchanged blue.
        let a = pt(0.0, 0.0, 102, 40, 140, 51);
        let b = pt(10.0, 0.0, 255, 40, 0, 51);
        let g = pens()
            .geometry(&line(15, 6, 2.0, vec![a, b, Point { x: 20.0, ..a }]))
            .unwrap();
        assert_eq!(g.segs.len(), 2);
        assert!(
            (g.segs[0].r0 - 5.275).abs() < 1e-4 && (g.segs[0].r1 - 5.75).abs() < 1e-4,
            "{:?}",
            g.segs[0]
        );
        assert_eq!(g.segs[0].rgba, 0x637B_CFFF, "A's lightened blue");
        assert_eq!(g.segs[1].rgba, 0x4E69_C9FF, "B's plain blue");
        assert!((g.segs[1].r1 - 5.275).abs() < 1e-4);
    }

    #[test]
    fn marker_width_loses_its_tilt_and_smooths_with_the_previous_width() {
        // tilt·t = 0.4·1.256637061 = 0.502654825. First: inner 10 − 0.502654825 = 9.497345175;
        // `last` starts as inner, so 0.9·inner + 0.1·inner = 9.497345175 → r0 4.748672588.
        // Second (w = 20): inner 19.497345175 → 0.9·19.497345175 + 0.1·9.497345175 = 18.497345175
        // → r1 9.248672588. Pressure and speed play no part.
        let pts = vec![
            pt(0.0, 0.0, 153, 40, 140, 51),
            pt(5.0, 0.0, 153, 80, 140, 51),
        ];
        let g = pens().geometry(&line(16, 0, 2.0, pts)).unwrap();
        assert!((g.segs[0].r0 - 4.748_673).abs() < 1e-4, "{}", g.segs[0].r0);
        assert!((g.segs[0].r1 - 9.248_673).abs() < 1e-4, "{}", g.segs[0].r1);
    }

    #[test]
    fn calligraphy_width_follows_pressure_and_tilt_and_smooths() {
        // tilt·t = 0.3·1.256637061 = 0.376991118. First (p = 0.6): inner (1 + 0.6)·10 −
        // 0.376991118 = 15.623008882 = width → r0 7.811504441. Second (p = 1): inner 20 −
        // 0.376991118 = 19.623008882 → 0.9·19.623008882 + 0.1·15.623008882 = 19.223008882 → r1
        // 9.611504441.
        let pts = vec![
            pt(0.0, 0.0, 153, 40, 140, 51),
            pt(5.0, 0.0, 255, 40, 140, 51),
        ];
        let g = pens().geometry(&line(21, 0, 2.0, pts)).unwrap();
        assert!((g.segs[0].r0 - 7.811_504).abs() < 1e-4, "{}", g.segs[0].r0);
        assert!((g.segs[0].r1 - 9.611_504).abs() < 1e-4, "{}", g.segs[0].r1);
    }

    #[test]
    fn pencil_width_and_opacity_at_mid_range_with_tilt_and_speed() {
        // p = 0.6. Width 0.7·((0.8·2.0 + 0.5·0.6)·10 − 0.25·t^1.8 − 0.6·0.7), with t^1.8 =
        // 1.256637061^1.8 = 1.508612685: 0.7·(19 − 0.377153171 − 0.42) = 0.7·18.202846829 =
        // 12.741992780, inside [0.5, cap 10·2.0 = 20] → r 6.370996390.
        // Opacity clamp01(clamp01(1.0·0.6 − 0.1·1) − 0.1) = 0.4 → alpha 0.4·255 = 102 = 0x66.
        let p = pt(0.0, 0.0, 153, 40, 140, 51);
        let g = pens()
            .geometry(&line(14, 0, 2.0, vec![p, Point { x: 4.0, ..p }]))
            .unwrap();
        assert!((g.segs[0].r0 - 6.370_996).abs() < 1e-4, "{}", g.segs[0].r0);
        assert_eq!(g.segs[0].rgba, 0x0000_0066);
    }

    #[test]
    fn paintbrush_width_and_lightness_at_mid_range_with_tilt_and_speed() {
        // p = 0.6. Width 0.7·((1 + 1.4·0.6)·10 − 0.5·t − 1.0·0.7) = 0.7·(18.4 − 0.628318531 − 0.7)
        // = 0.7·17.071681469 = 11.950177028 → r 5.975088514.
        // Intensity (0.6^1.5 − 0.2·0.7)·1.5 = (0.464758002 − 0.14)·1.5 = 0.487137002; black is
        // lightened by 1 − 0.487137002 = 0.512862998: 255·0.512862998 = 130.78 → 131 = 0x83.
        let p = pt(0.0, 0.0, 153, 40, 140, 51);
        let g = pens()
            .geometry(&line(12, 0, 2.0, vec![p, Point { x: 4.0, ..p }]))
            .unwrap();
        assert!((g.segs[0].r0 - 5.975_089).abs() < 1e-4, "{}", g.segs[0].r0);
        assert_eq!(g.segs[0].rgba, 0x8383_83FF);
    }

    #[test]
    fn a_segment_takes_its_start_point_colour() {
        // Ballpoint, blue: the light point is 0x637BCFFF, the firm one plain 0x4E69C9FF (see
        // `ballpoint_grey_follows_pressure_and_speed_on_coloured_ink`).
        let light = pt(0.0, 0.0, 102, 40, 140, 51);
        let firm = pt(10.0, 0.0, 255, 40, 0, 51);
        let forward = pens()
            .geometry(&line(15, 6, 2.0, vec![light, firm]))
            .unwrap();
        assert_eq!(forward.segs[0].rgba, 0x637B_CFFF);
        let backward = pens()
            .geometry(&line(15, 6, 2.0, vec![firm, light]))
            .unwrap();
        assert_eq!(backward.segs[0].rgba, 0x4E69_C9FF);
    }

    /// A short line exercising every point field.
    fn varied(tool: u32) -> Line {
        let pts = (0..6u8)
            .map(|i| {
                pt(
                    f32::from(i) * 3.0,
                    f32::from(i % 3),
                    40 * i + 15,
                    30 + u16::from(i) * 9,
                    50 * u16::from(i),
                    20 * i,
                )
            })
            .collect();
        let mut l = line(tool, 6, 1.875, pts);
        l.argb = Some(0xFF12_3456);
        l
    }

    #[test]
    fn both_tool_ids_of_a_pen_draw_the_same() {
        let p = pens();
        for (a, b) in [
            (2, 15),
            (4, 17),
            (3, 16),
            (1, 14),
            (7, 13),
            (0, 12),
            (5, 18),
        ] {
            let (ga, gb) = (
                p.geometry(&varied(a)).unwrap(),
                p.geometry(&varied(b)).unwrap(),
            );
            assert_eq!(ga, gb, "tools {a} and {b}");
        }
        // Different pens draw differently: the comparison above can fail.
        assert_ne!(p.geometry(&varied(15)), p.geometry(&varied(17)));
    }

    #[test]
    fn every_pen_tool_selects_its_class_and_blend() {
        let p = pens();
        let expect = [
            (15, InkClass::Capsule, Blend::Normal),
            (17, InkClass::Capsule, Blend::Normal),
            (16, InkClass::Capsule, Blend::Normal),
            (21, InkClass::Capsule, Blend::Normal),
            (13, InkClass::Capsule, Blend::GrainPencil),
            (14, InkClass::Translucent, Blend::GrainPencil),
            (12, InkClass::Translucent, Blend::GrainBrush),
            (18, InkClass::Translucent, Blend::Multiply),
            (23, InkClass::Translucent, Blend::Multiply),
            (6, InkClass::Eraser, Blend::DestinationOut),
            (8, InkClass::Eraser, Blend::DestinationOut),
        ];
        for (tool, class, blend) in expect {
            let g = p.geometry(&varied(tool)).unwrap();
            assert_eq!((g.class, g.blend), (class, blend), "tool {tool}");
            assert_eq!(p.pen(tool).unwrap().class(), class, "tool {tool}");
        }
        assert!(p.pen(9).is_none() && p.pen(u32::MAX).is_none());
    }

    #[test]
    fn grain_strengths_come_from_the_file() {
        let p = pens();
        let grain = |tool| p.geometry(&varied(tool)).unwrap().grain;
        assert_eq!(
            (grain(14), grain(13), grain(12), grain(15), grain(18)),
            (0.6, 0.25, 0.4, 0.0, 0.0)
        );
    }

    #[test]
    fn alpha_halves_round_up_despite_f32_error() {
        // 0.21 × 150 = 31.5 exactly in decimal, but 0.21f32 × 150 is 31.499998: plain
        // `(v + 0.5).floor()` gives 31. The documented rounding gives 32.
        let p = Pens::new(
            &PenConfig::parse(&BUILTIN.replace("opacity = 0.1", "opacity = 0.21")).unwrap(),
        );
        let mut s = line(23, 9, 2.0, vec![pt(0.0, 0.0, 1, 1, 1, 1)]);
        s.argb = Some(0x96FF_0000); // alpha 150
        assert_eq!(alpha(p.geometry(&s).unwrap().segs[0].rgba), 32);
    }

    #[test]
    fn erasers_erase_fully_whatever_the_line_colour() {
        // DestinationOut reads only alpha: a transparent ARGB must not make the eraser weaker.
        let mut l = line(
            6,
            9,
            2.0,
            vec![pt(0.0, 0.0, 9, 9, 9, 9), pt(1.0, 0.0, 9, 9, 9, 9)],
        );
        l.argb = Some(0x0012_3456);
        assert_eq!(pens().geometry(&l).unwrap().segs[0].rgba, 0xFFFF_FFFF);
        l.tool = 8;
        let a = pens().geometry(&l).unwrap();
        assert_eq!(a.segs[0].rgba, 0xFFFF_FFFF);
        assert!(
            a.segs.iter().all(|s| s.r0 == 0.0 && s.r1 == 0.0),
            "an area is its polygon, no stroke radius"
        );
    }

    #[test]
    fn hostile_thickness_and_point_fields_stay_finite_and_bounded() {
        let p = pens();
        let half_max = MAX_WIDTH / 2.0;
        // Positive controls: these raw widths exceed MAX_WIDTH, so the cap must engage exactly.
        let huge_base = p
            .geometry(&line(
                17,
                0,
                1e30,
                vec![pt(0.0, 0.0, 1, 1, 1, 1), pt(1.0, 0.0, 1, 1, 1, 1)],
            ))
            .unwrap();
        assert_eq!(huge_base.segs[0].r0, half_max, "1.8 × 1e30 is capped");
        let wide = p
            .geometry(&line(
                16,
                0,
                2.0,
                vec![
                    pt(0.0, 0.0, 255, u16::MAX, 0, 0),
                    pt(1.0, 0.0, 255, u16::MAX, 0, 0),
                ],
            ))
            .unwrap();
        assert_eq!(
            wide.segs[0].r1, half_max,
            "marker width u16::MAX / 4 is capped"
        );
        let squared = p
            .geometry(&line(13, 0, 1e30, vec![pt(0.0, 0.0, 1, 1, 1, 1)]))
            .unwrap();
        assert_eq!(
            squared.segs[0].r0, half_max,
            "(1e30)² overflows f32 to infinity, then is capped"
        );
        // A tiny thickness makes the pencil's own cap (10 × 1e-6) smaller than min_width: the
        // floor wins, so no width is ever below min_width.
        let thin = p
            .geometry(&line(14, 0, 1e-6, vec![pt(0.0, 0.0, 255, 4000, 0, 0)]))
            .unwrap();
        assert_eq!(thin.segs[0].r0, 0.25);
        // A huge thickness lifts the pencil's own cap (10 × 1e6) far above MAX_WIDTH: still capped.
        let thick = p
            .geometry(&line(14, 0, 1e6, vec![pt(0.0, 0.0, 255, 4000, 0, 0)]))
            .unwrap();
        assert_eq!(thick.segs[0].r0, half_max);
        // Thicknesses that are not finite and positive fall back to 2.0 (fineliner: 3.6 wide).
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -2.0, 0.0, 1e300] {
            let g = p
                .geometry(&line(
                    17,
                    0,
                    bad,
                    vec![pt(0.0, 0.0, 1, 1, 1, 1), pt(1.0, 0.0, 1, 1, 1, 1)],
                ))
                .unwrap();
            assert!(
                (g.segs[0].r0 - 1.8).abs() < 1e-5,
                "thickness {bad}: {}",
                g.segs[0].r0
            );
        }
        // Every coordinate non-finite: nothing to draw.
        let none = line(
            15,
            0,
            2.0,
            vec![
                pt(f32::INFINITY, 0.0, 1, 1, 1, 1),
                pt(0.0, f32::NAN, 1, 1, 1, 1),
            ],
        );
        assert!(p.geometry(&none).is_none());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig { cases: 512, ..proptest::prelude::ProptestConfig::default() })]

        /// Any line, including NaN and infinite coordinates and thicknesses, any tool, colour and
        /// field values: no panic, at most one segment per point, finite points, radii between
        /// the bounds (0 only for an erase area).
        #[test]
        fn any_line_gives_finite_bounded_geometry(
            tool in 0u32..32,
            color in 0u32..20,
            argb in proptest::option::of(proptest::prelude::any::<u32>()),
            thickness in proptest::num::f64::ANY,
            raw in proptest::collection::vec(
                (proptest::num::f32::ANY, proptest::num::f32::ANY, proptest::prelude::any::<u16>(),
                 proptest::prelude::any::<u16>(), proptest::prelude::any::<u8>(), proptest::prelude::any::<u8>()),
                0..48,
            ),
        ) {
            let points: Vec<Point> = raw.iter().map(|&(x, y, speed, width, direction, pressure)| Point { x, y, speed, width, direction, pressure }).collect();
            let finite = points.iter().filter(|p| p.x.is_finite() && p.y.is_finite()).count();
            let mut l = line(tool, color, thickness, points);
            l.argb = argb;
            let p = pens();
            match p.geometry(&l) {
                None => proptest::prop_assert!(finite == 0 || p.pen(tool).is_none()),
                Some(g) => {
                    proptest::prop_assert!(finite > 0);
                    proptest::prop_assert_eq!(g.segs.len(), finite.saturating_sub(1).max(1));
                    let min_r = if g.area { 0.0 } else { 0.25 };
                    let max_r = if g.area { 0.0 } else { MAX_WIDTH / 2.0 };
                    for s in &g.segs {
                        proptest::prop_assert!(s.p0.iter().chain(&s.p1).all(|v| v.is_finite()));
                        for r in [s.r0, s.r1] {
                            proptest::prop_assert!(r >= min_r && r <= max_r, "radius {} out of bounds", r);
                        }
                    }
                }
            }
        }
    }
}
