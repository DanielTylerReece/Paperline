// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline's own drawings of the tablet templates, keyed by name (spec §8.8, §20 #20), and the
//! evaluation of Methods templates for a page. A built-in name is an interchange key: Paperline
//! recognises it by its own grammar (`grammar`) and draws a look-alike from its own numbers; the
//! tablet's template files and names list are never read, copied, shipped or fetched.
//!
//! Everything here is pure Rust on the caller's thread, in template space (page units from the
//! page's top-left corner, y down) with `0xRRGGBBAA` colours (CA4).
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

mod forms;
mod grammar;

use grammar::Family;
use pl_format::template::{Template, TemplateEnv, TemplatePrim};

/// Width of ruled and grid lines and of the margin frame, in page units.
const PEN_WIDTH: f64 = 2.0;
/// Colour of ruled and grid lines.
const LINE_RGBA: u32 = 0xC3C3_C3FF;
/// Colour of the margin frame.
const FRAME_RGBA: u32 = 0xA8A8_A8FF;
/// Radius of a dot, in page units.
const DOT_RADIUS: f64 = 2.0;
/// Colour of a dot.
const DOT_RGBA: u32 = 0xA0A0_A0FF;
/// Most primitives one built-in drawing may produce: the bound pl-format holds a Methods
/// template's evaluation to (its crate-private `MAX_PRIMS`). A page is drawn whole or not at
/// all, so no page is ever patterned only partway down. A 1404 × 1872 note page takes 1,376
/// dots of the densest pattern; a page has to be about 70 of those long before it reaches this.
const MAX_BUILTIN_PRIMS: usize = 100_000;

/// Paperline's look-alike of the built-in template `name` on a `width × height` page (a
/// landscape name gets the landscape page's dimensions), as primitives in template space.
///
/// Names match the grammar exactly and case-sensitively. The result is empty for `Blank`, for
/// any other name (the Page tab shows the stored name; spec §8.8), for a width or height that is
/// not finite and positive, for a page too small to hold one line of the pattern, and for a
/// page that would need more than 100,000 primitives. Pure; safe on any thread.
pub fn builtin_template(name: &str, width: f32, height: f32) -> Vec<TemplatePrim> {
    let Some((w, h)) = page(width, height) else {
        return Vec::new();
    };
    match grammar::parse(name) {
        Some(Family::Lines(s)) => lines(w, h, s),
        Some(Family::Grid(s)) => grid(Area::page(w, h), s, None).unwrap_or_default(),
        Some(Family::GridMargin(s)) => grid_margin(w, h, s),
        Some(Family::Dots(s)) => dots(w, h, s),
        Some(Family::Form(f)) => forms::draw(f, w, h),
        Some(Family::Blank) | None => Vec::new(),
    }
}

/// The built-in template names Paperline draws, one spelling per size: `Blank`, then for `P `
/// (portrait) and `LS ` (landscape) the families `Lines`, `Grid`, `Grid margin` and `Dots` in
/// three sizes each, the portrait ones followed by the six fixed forms `P Checklist`,
/// `P Cornell`, `P Lined heading`, `P US Legal`, `P Dots S bottom` and `P Day`, which have no
/// landscape name (31 names). `builtin_template` also accepts `med` for `medium` and `medium`
/// for `med`.
pub fn template_names() -> &'static [&'static str] {
    &grammar::NAMES
}

/// A Methods template's primitives on a `width × height` page: evaluated with
/// `templateWidth = parentWidth = width` and `templateHeight = height`.
///
/// A template that fails to evaluate (a limit of pl-format's sandbox, a value that is not
/// finite) draws nothing and logs one fixed warning without any of its content. A width or
/// height that is not finite and positive draws nothing without a warning. Pure apart from that
/// log line; safe on any thread.
pub fn methods_prims(t: &Template, width: f32, height: f32) -> Vec<TemplatePrim> {
    let Some((w, h)) = page(width, height) else {
        return Vec::new();
    };
    let env = TemplateEnv {
        template_width: w,
        template_height: h,
        parent_width: w,
    };
    t.evaluate(&env).unwrap_or_else(|_| {
        tracing::warn!("methods template failed to evaluate");
        Vec::new()
    })
}

/// The page size in f64, or `None` when a side is not finite and positive.
fn page(width: f32, height: f32) -> Option<(f64, f64)> {
    let ok = |v: f32| v.is_finite() && v > 0.0;
    (ok(width) && ok(height)).then(|| (f64::from(width), f64::from(height)))
}

/// Evenly spaced positions along one axis: `start + i × step` for `i < n`.
#[derive(Debug, Clone, Copy)]
struct Axis {
    start: f64,
    step: f64,
    n: u32,
}

impl Axis {
    /// The positions from `start` every `step` (positive) up to `end` inclusive; `None` when
    /// there would be more than [`MAX_BUILTIN_PRIMS`], so a huge page is refused without
    /// counting its positions one by one. All three values are finite.
    fn new(start: f64, step: f64, end: f64) -> Option<Axis> {
        let mut n = if end < start {
            0.0
        } else {
            ((end - start) / step).floor() + 1.0
        };
        // The quotient may round up onto the next whole number: keep the last position on the page.
        if n >= 1.0 && start + (n - 1.0) * step > end {
            n -= 1.0;
        }
        // At most MAX_BUILTIN_PRIMS (well inside u32), whole and not negative, so the cast is exact.
        (n <= MAX_BUILTIN_PRIMS as f64).then_some(Axis {
            start,
            step,
            n: n as u32,
        })
    }

    /// The positions every `step` across `[lo, hi]`, centred: the part of the span left over
    /// after whole steps, `(hi - lo) mod step`, is split evenly between both ends.
    fn centred(lo: f64, hi: f64, step: f64) -> Option<Axis> {
        Axis::new(lo + ((hi - lo) % step) / 2.0, step, hi)
    }

    /// The number of positions.
    fn len(self) -> usize {
        self.n as usize
    }

    /// The positions, in increasing order.
    fn iter(self) -> impl Iterator<Item = f64> {
        (0..self.n).map(move |i| self.start + f64::from(i) * self.step)
    }
}

/// A rectangle in template space, from `(x0, y0)` to `(x1, y1)`.
#[derive(Debug, Clone, Copy)]
struct Area {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Area {
    /// The whole page.
    fn page(w: f64, h: f64) -> Area {
        Area {
            x0: 0.0,
            y0: 0.0,
            x1: w,
            y1: h,
        }
    }
}

/// A line in the shared ruling pen.
fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> TemplatePrim {
    TemplatePrim::Line {
        x0,
        y0,
        x1,
        y1,
        width: PEN_WIDTH,
        rgba: LINE_RGBA,
    }
}

/// Full-width rules every `s`, from `y = 2s` down to `y = h - s`.
fn lines(w: f64, h: f64, s: f64) -> Vec<TemplatePrim> {
    Axis::new(2.0 * s, s, h - s)
        .map(|rows| rows.iter().map(|y| line(0.0, y, w, y)).collect())
        .unwrap_or_default()
}

/// Vertical then horizontal lines every `s`, centred in `area` and spanning it, with room
/// reserved for `extra` more primitives under the cap; `None` over the cap.
fn grid(area: Area, s: f64, extra: Option<TemplatePrim>) -> Option<Vec<TemplatePrim>> {
    let cols = Axis::centred(area.x0, area.x1, s)?;
    let rows = Axis::centred(area.y0, area.y1, s)?;
    let total = cols.len() + rows.len() + usize::from(extra.is_some());
    if total > MAX_BUILTIN_PRIMS {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    out.extend(cols.iter().map(|x| line(x, area.y0, x, area.y1)));
    out.extend(rows.iter().map(|y| line(area.x0, y, area.x1, y)));
    out.extend(extra);
    Some(out)
}

/// The grid inside a frame inset `1.5s` from every edge, clipped to the frame, with the frame
/// drawn last (on top). Nothing when the page leaves no room inside the inset.
fn grid_margin(w: f64, h: f64, s: f64) -> Vec<TemplatePrim> {
    let inset = 1.5 * s;
    let inner = Area {
        x0: inset,
        y0: inset,
        x1: w - inset,
        y1: h - inset,
    };
    if inner.x1 <= inner.x0 || inner.y1 <= inner.y0 {
        return Vec::new();
    }
    let frame = TemplatePrim::Rect {
        x: inner.x0,
        y: inner.y0,
        w: inner.x1 - inner.x0,
        h: inner.y1 - inner.y0,
        stroke: Some((PEN_WIDTH, FRAME_RGBA)),
        fill: None,
    };
    grid(inner, s, Some(frame)).unwrap_or_default()
}

/// Dots at the points of the centred grid every `s`, row by row from the top.
fn dots(w: f64, h: f64, s: f64) -> Vec<TemplatePrim> {
    let (Some(cols), Some(rows)) = (Axis::centred(0.0, w, s), Axis::centred(0.0, h, s)) else {
        return Vec::new();
    };
    // Each axis is at most MAX_BUILTIN_PRIMS; `saturating_mul` keeps the product in range on any `usize`.
    let total = cols.len().saturating_mul(rows.len());
    if total > MAX_BUILTIN_PRIMS {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(total);
    for cy in rows.iter() {
        out.extend(cols.iter().map(|cx| TemplatePrim::Circle {
            cx,
            cy,
            r: DOT_RADIUS,
            stroke: None,
            fill: Some(DOT_RGBA),
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::template::{Template, TemplatePrim};

    const W: f32 = 1404.0;
    const H: f32 = 1872.0;

    fn inside(p: &TemplatePrim) -> bool {
        let ok = |x: f64, y: f64| {
            (-0.01..=f64::from(W) + 0.01).contains(&x) && (-0.01..=f64::from(H) + 0.01).contains(&y)
        };
        match p {
            TemplatePrim::Line { x0, y0, x1, y1, .. } => ok(*x0, *y0) && ok(*x1, *y1),
            TemplatePrim::Rect { x, y, w, h, .. } => ok(*x, *y) && ok(x + w, y + h),
            TemplatePrim::Circle { cx, cy, .. } => ok(*cx, *cy),
            TemplatePrim::Text { .. } => false,
        }
    }

    #[test]
    fn every_listed_name_draws_inside_the_page_and_blank_draws_nothing() {
        assert_eq!(template_names().len(), 31);
        assert_eq!(template_names()[0], "Blank");
        for name in [
            "P Checklist",
            "P Cornell",
            "P Lined heading",
            "P US Legal",
            "P Dots S bottom",
            "P Day",
        ] {
            assert!(template_names().contains(&name), "{name}");
        }
        assert!(builtin_template("Blank", W, H).is_empty());
        for name in &template_names()[1..] {
            let prims = builtin_template(name, W, H);
            assert!(!prims.is_empty(), "{name}");
            assert!(prims.iter().all(inside), "{name}");
        }
    }

    #[test]
    fn the_names_list_is_exactly_the_grammar_expansion() {
        assert_eq!(template_names(), grammar::expansion().as_slice());
        for name in template_names() {
            assert!(grammar::parse(name).is_some(), "{name}");
        }
    }

    #[test]
    fn unknown_names_and_other_case_render_blank() {
        for name in [
            // A stock name Paperline has no look-alike for, and forms with no landscape name.
            "P Isometric",
            "LS Checklist",
            "LS Cornell",
            "P Dots M bottom",
            "P cornell",
            "p lines medium",
            "P Lines huge",
            "",
            "LS ",
            "Lines medium",
            "P Dots XL",
        ] {
            assert!(builtin_template(name, W, H).is_empty(), "{name:?}");
        }
    }

    #[test]
    fn lines_medium_spacing_and_med_equals_medium() {
        let prims = builtin_template("P Lines medium", W, H);
        let ys: Vec<f64> = prims
            .iter()
            .filter_map(|p| match p {
                TemplatePrim::Line { y0, y1, .. } if y0 == y1 => Some(*y0),
                _ => None,
            })
            .collect();
        assert_eq!(ys.first().copied(), Some(140.0));
        assert!(ys.windows(2).all(|w| (w[1] - w[0] - 70.0).abs() < 1e-9));
        assert_eq!(
            builtin_template("P Grid margin med", W, H),
            builtin_template("P Grid margin medium", W, H)
        );
    }

    #[test]
    fn dots_are_a_centred_grid_of_circles() {
        let prims = builtin_template("P Dots S", W, H);
        assert!(prims.iter().all(|p| matches!(p, TemplatePrim::Circle { r, fill: Some(0xA0A0_A0FF), stroke: None, .. } if (*r - 2.0).abs() < 1e-9)));
        // 1404 mod 44 = 40, so 32 columns from x = 20; 1872 mod 44 = 24, so 43 rows from y = 12.
        assert_eq!(prims.len(), 32 * 43);
    }

    #[test]
    fn landscape_names_use_the_dimensions_given() {
        let prims = builtin_template("LS Grid small", H, W);
        assert!(!prims.is_empty());
        assert!(prims.iter().all(|p| match p {
            TemplatePrim::Line { x0, x1, .. } => *x0 <= f64::from(H) && *x1 <= f64::from(H),
            _ => true,
        }));
    }

    #[test]
    fn a_methods_template_evaluates_against_the_page_size() {
        // Invented test template (research note R3 §5.2 shape): one horizontal rule repeated down the page.
        let json = br#"{"name":"Paperline test rules","author":"Paperline tests","templateVersion":"1.0.0","formatVersion":1,
            "categories":[],"labels":[],"orientation":"portrait","constants":[{"step":64}],
            "items":[{"type":"group","boundingBox":{"x":0,"y":0,"width":"templateWidth","height":"step"},"repeat":{"rows":"down"},
            "children":[{"type":"path","data":["M",0,0,"L","templateWidth",0],"strokeWidth":2}]}]}"#;
        let t = Template::parse(json).unwrap();
        let prims = methods_prims(&t, W, H);
        assert!(prims.len() >= 20, "1872 / 64 rows: {}", prims.len());
        assert!(prims.iter().all(|p| matches!(p, TemplatePrim::Line { y0, y1, x1, .. } if y0 == y1 && (*x1 - f64::from(W)).abs() < 1e-6)));
    }

    // --- Beyond the brief's seven: exact layouts, sizes the page rules allow, the cap, the log. ---

    const LINE: u32 = 0xC3C3_C3FF;
    const FRAME: u32 = 0xA8A8_A8FF;

    /// A line as `(x0, y0, x1, y1)`, checking the shared pen on the way.
    fn as_line(p: &TemplatePrim) -> (f64, f64, f64, f64) {
        match p {
            TemplatePrim::Line {
                x0,
                y0,
                x1,
                y1,
                width,
                rgba,
            } => {
                assert_eq!((*width, *rgba), (2.0, LINE), "{p:?}");
                (*x0, *y0, *x1, *y1)
            }
            other => panic!("not a line: {other:?}"),
        }
    }

    #[test]
    fn lines_run_from_two_spacings_down_to_one_spacing_above_the_bottom() {
        // Medium: 140, 210, …, 1750 (1820 > 1872 - 70).
        let got: Vec<_> = builtin_template("P Lines medium", W, H)
            .iter()
            .map(as_line)
            .collect();
        let want: Vec<_> = (0..24)
            .map(|i| {
                (
                    0.0,
                    140.0 + 70.0 * f64::from(i),
                    1404.0,
                    140.0 + 70.0 * f64::from(i),
                )
            })
            .collect();
        assert_eq!(got, want);
        // Small and large: first line at 2 x spacing, last one at most h - spacing.
        for (name, s) in [("P Lines small", 52.0), ("LS Lines large", 90.0)] {
            let ys: Vec<f64> = builtin_template(name, W, H)
                .iter()
                .map(|p| as_line(p).1)
                .collect();
            assert_eq!(ys.first().copied(), Some(2.0 * s), "{name}");
            let last = ys.last().copied().unwrap();
            assert!(
                last <= 1872.0 - s && last + s > 1872.0 - s,
                "{name}: {last}"
            );
        }
    }

    #[test]
    fn a_grid_is_centred_and_spans_the_page() {
        // Small: 1404 mod 44 = 40, columns from x = 20; 1872 mod 44 = 24, rows from y = 12.
        let got: Vec<_> = builtin_template("P Grid small", W, H)
            .iter()
            .map(as_line)
            .collect();
        let cols = (0..32).map(|i| {
            let x = 20.0 + 44.0 * f64::from(i);
            (x, 0.0, x, 1872.0)
        });
        let rows = (0..43).map(|i| {
            let y = 12.0 + 44.0 * f64::from(i);
            (0.0, y, 1404.0, y)
        });
        assert_eq!(got, cols.chain(rows).collect::<Vec<_>>());
        // An exact multiple puts the outer lines on the page edges.
        let edges: Vec<_> = builtin_template("P Grid large", 800.0, 400.0)
            .iter()
            .map(as_line)
            .collect();
        assert_eq!(edges.first(), Some(&(0.0, 0.0, 0.0, 400.0)));
        assert_eq!(edges.last(), Some(&(0.0, 400.0, 800.0, 400.0)));
        assert_eq!(edges.len(), 11 + 6);
    }

    #[test]
    fn a_grid_margin_is_centred_in_its_frame_clipped_to_it_and_framed_last() {
        // Small: inset 66; the inner rectangle is 1272 x 1740. 1272 mod 44 = 40, so 29 columns
        // from x = 66 + 20; 1740 mod 44 = 24, so 40 rows from y = 66 + 12.
        let prims = builtin_template("P Grid margin small", W, H);
        let (frame, grid) = prims.split_last().unwrap();
        assert_eq!(
            frame,
            &TemplatePrim::Rect {
                x: 66.0,
                y: 66.0,
                w: 1272.0,
                h: 1740.0,
                stroke: Some((2.0, FRAME)),
                fill: None,
            }
        );
        let got: Vec<_> = grid.iter().map(as_line).collect();
        let cols = (0..29).map(|i| {
            let x = 86.0 + 44.0 * f64::from(i);
            (x, 66.0, x, 1806.0)
        });
        let rows = (0..40).map(|i| {
            let y = 78.0 + 44.0 * f64::from(i);
            (66.0, y, 1338.0, y)
        });
        assert_eq!(got, cols.chain(rows).collect::<Vec<_>>());
    }

    #[test]
    fn dots_sit_on_the_centred_grid() {
        let prims = builtin_template("LS Dots M", 1000.0, 130.0);
        // 1000 mod 60 = 40, columns from x = 20; 130 mod 60 = 10, rows from y = 5.
        let centres: Vec<_> = prims
            .iter()
            .map(|p| match p {
                TemplatePrim::Circle { cx, cy, .. } => (*cx, *cy),
                other => panic!("not a dot: {other:?}"),
            })
            .collect();
        let want: Vec<_> = (0..3)
            .flat_map(|j| {
                (0..17).map(move |i| (20.0 + 60.0 * f64::from(i), 5.0 + 60.0 * f64::from(j)))
            })
            .collect();
        assert_eq!(centres, want);
    }

    #[test]
    fn a_page_too_small_for_the_pattern_draws_nothing_and_no_size_panics() {
        // 100 < 3 x 52: no ruled line fits; the margin frame of a 44 grid needs over 132.
        assert!(builtin_template("P Lines small", W, 100.0).is_empty());
        assert!(builtin_template("P Grid margin small", 132.0, H).is_empty());
        for (w, h) in [
            (f32::NAN, H),
            (W, f32::NAN),
            (f32::INFINITY, H),
            (W, f32::NEG_INFINITY),
            (0.0, H),
            (W, -1.0),
            (-0.0, -0.0),
        ] {
            for name in template_names() {
                assert!(builtin_template(name, w, h).is_empty(), "{name} {w} x {h}");
            }
        }
    }

    #[test]
    fn long_pages_draw_down_to_their_end_until_the_primitive_cap() {
        // Ten screens of small dots: 32 columns x 426 rows (18720 mod 44 = 20, rows from y = 10).
        let long = builtin_template("P Dots S", W, H * 10.0);
        assert_eq!(long.len(), 32 * 426);
        const _: () = assert!(32 * 426 <= MAX_BUILTIN_PRIMS);
        // A hundred screens would be 32 x 4255 dots, over the cap: nothing, like a Methods
        // template over pl-format's limit, rather than a page drawn only partway down.
        const _: () = assert!(32 * 4255 > MAX_BUILTIN_PRIMS);
        assert!(builtin_template("P Dots S", W, H * 100.0).is_empty());
        // The largest finite sizes return at once, without counting their primitives one by one.
        for name in template_names() {
            assert!(
                builtin_template(name, f32::MAX, f32::MAX).is_empty(),
                "{name}"
            );
        }
    }

    /// The events of the test's own thread as `LEVEL field=value …` lines (pl-render has no
    /// tracing-subscriber; the same minimal subscriber as pl-sync's tests).
    #[derive(Clone, Default)]
    struct Logs(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    impl tracing::Subscriber for Logs {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            use std::fmt::Write as _;
            let mut line = event.metadata().level().to_string();
            event.record(
                &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    let _ = write!(line, " {}={value:?}", field.name());
                },
            );
            self.0.lock().unwrap().push(line);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn a_methods_template_that_fails_draws_nothing_and_logs_only_the_fixed_warning() {
        let logs = Logs::default();
        let _capture = tracing::subscriber::set_default(logs.clone());
        // Invented: parses, then fails evaluating (a repeat over pl-format's limit). Its name
        // and text must not reach the log.
        let json = br#"{"name":"Invented private name","items":[{"type":"text","text":"invented private words"},
            {"type":"group","repeat":{"rows":1000000000},"children":[]}]}"#;
        let t = Template::parse(json).unwrap();
        assert!(methods_prims(&t, W, H).is_empty());
        assert_eq!(
            *logs.0.lock().unwrap(),
            ["WARN message=methods template failed to evaluate"]
        );
        // A template that evaluates logs nothing.
        logs.0.lock().unwrap().clear();
        let ok = Template::parse(
            br#"{"items":[{"type":"path","data":["M",0,0,"L","templateWidth",0]}]}"#,
        )
        .unwrap();
        assert_eq!(methods_prims(&ok, W, H).len(), 1);
        assert!(logs.0.lock().unwrap().is_empty());
        // A page with no area draws nothing and is not a template failure.
        for (w, h) in [(f32::NAN, H), (W, f32::INFINITY), (0.0, H), (W, -3.0)] {
            assert!(methods_prims(&ok, w, h).is_empty(), "{w} x {h}");
        }
        assert!(logs.0.lock().unwrap().is_empty());
    }
}
