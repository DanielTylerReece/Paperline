// SPDX-License-Identifier: AGPL-3.0-or-later
//! A small PDF content-stream writer for Paperline's overlay (spec §8.10). Task C10b.
//!
//! [`Ops`] collects the operators of one page's overlay and of the Form XObjects nested in it (a
//! stack of buffers: [`Ops::begin_form`] opens one, [`Ops::end_form`] closes it), the distinct
//! graphics states they use ([`Gs`]) and the names of their resources. Every resource name it
//! writes starts with the page's prefix (`Pl` unless the page already uses names starting with
//! it), so it can never collide with a grafted page's own names. Shapes stream in through
//! [`PathSink`], the same builders the MuPDF device uses, so the PDF draws exactly the outlines
//! the PNG and SVG exports draw.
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

use crate::vector::{Cmd, PathSink};

/// Graphics-state parameters Paperline needs; each distinct one becomes one `/<prefix>GS<n>`
/// ExtGState.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Gs {
    /// Fill and stroke alpha (`/ca`, `/CA`) as the colour's straight alpha byte, 255 opaque.
    pub(crate) alpha: u8,
    /// `/BM /Multiply`; otherwise `/BM /Normal`.
    pub(crate) multiply: bool,
    /// A luminosity soft mask whose `/G` is form `n` (`/<prefix>X<n>`).
    pub(crate) smask: Option<u32>,
}

impl Gs {
    /// Opaque, normal, unmasked fills and strokes with straight alpha `alpha`.
    pub(crate) fn alpha(alpha: u8) -> Gs {
        Gs {
            alpha,
            multiply: false,
            smask: None,
        }
    }
}

/// The transparency group every Form XObject Paperline writes is:
/// `/Group << /S /Transparency /CS /DeviceRGB /I <isolated> /K <knockout> >>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Group {
    /// `/I`.
    pub(crate) isolated: bool,
    /// `/K`: no part of the group composites over another part of it.
    pub(crate) knockout: bool,
}

/// A finished Form XObject: its content, bounding box (in the space it is painted in) and group.
pub(crate) struct Form {
    pub(crate) content: Vec<u8>,
    pub(crate) bbox: [f32; 4],
    pub(crate) group: Group,
}

/// Content under construction, with a stack for nested Form XObjects.
pub(crate) struct Ops {
    prefix: String,
    /// The page's content.
    page: Vec<u8>,
    /// One buffer per open form, innermost last.
    open: Vec<Vec<u8>>,
    gs: Vec<Gs>,
    gs_index: HashMap<Gs, u32>,
    forms: Vec<Form>,
    /// Path construction operators were written since the last painting operator.
    path_open: bool,
    /// Painting operators written so far (fills and strokes).
    paints: u64,
}

impl Ops {
    /// An empty page with the resource prefix `Pl`.
    pub(crate) fn new() -> Ops {
        Ops::with_prefix("Pl")
    }

    /// An empty page whose resource names start with `prefix`.
    pub(crate) fn with_prefix(prefix: &str) -> Ops {
        Ops {
            prefix: prefix.to_owned(),
            page: Vec::new(),
            open: Vec::new(),
            gs: Vec::new(),
            gs_index: HashMap::new(),
            forms: Vec::new(),
            path_open: false,
            paints: 0,
        }
    }

    /// The innermost buffer: the open form's, else the page's.
    fn out(&mut self) -> &mut Vec<u8> {
        match self.open.last_mut() {
            Some(form) => form,
            None => &mut self.page,
        }
    }

    /// Appends formatted operators to the innermost buffer: each argument with at most 3
    /// decimals and no exponent (trailing zeros dropped, `-0` written `0`, a non-finite value
    /// `0`), then the operator and a newline.
    pub(crate) fn op(&mut self, args: &[f32], operator: &str) {
        let out = self.out();
        for &a in args {
            number(out, f64::from(a), 3);
            out.push(b' ');
        }
        out.extend_from_slice(operator.as_bytes());
        out.push(b'\n');
    }

    /// Appends `s` unchanged.
    pub(crate) fn raw(&mut self, s: &str) {
        self.out().extend_from_slice(s.as_bytes());
    }

    /// `a b c d e f cm`: each coefficient with at least six significant digits (6 decimals, more
    /// below 1, up to 12: a page with a large `/UserUnit` has inverse coefficients of 1e-3 to
    /// 1e-5), where coordinates get 3 decimals.
    pub(crate) fn concat(&mut self, m: [f32; 6]) {
        let out = self.out();
        for v in m {
            let v = f64::from(v);
            let decimals = if v != 0.0 && v.abs() < 1.0 {
                (5.0 - v.abs().log10().floor()).clamp(6.0, 12.0) as usize
            } else {
                6
            };
            number(out, v, decimals);
            out.push(b' ');
        }
        out.extend_from_slice(b"cm\n");
    }

    /// The fill colour of `rgba` (`0xRRGGBBAA`; alpha goes in a [`Gs`]).
    pub(crate) fn fill_rgb(&mut self, rgba: u32) {
        self.colour(rgba, "rg");
    }

    /// The stroke colour of `rgba`.
    pub(crate) fn stroke_rgb(&mut self, rgba: u32) {
        self.colour(rgba, "RG");
    }

    fn colour(&mut self, rgba: u32, operator: &str) {
        let out = self.out();
        for shift in [24, 16, 8] {
            number(out, byte_fraction(((rgba >> shift) & 0xFF) as u8), 6);
            out.push(b' ');
        }
        out.extend_from_slice(operator.as_bytes());
        out.push(b'\n');
    }

    /// The index `n` of `/<prefix>GS<n>` for `g`, the same for every equal `g`.
    pub(crate) fn gs(&mut self, g: Gs) -> u32 {
        if let Some(&n) = self.gs_index.get(&g) {
            return n;
        }
        let n = u32::try_from(self.gs.len()).unwrap_or(u32::MAX);
        self.gs.push(g);
        self.gs_index.insert(g, n);
        n
    }

    /// Selects `g`: `/<prefix>GS<n> gs`.
    pub(crate) fn set_gs(&mut self, g: Gs) {
        let n = self.gs(g);
        let name = self.name("GS", n);
        self.raw(&format!("/{name} gs\n"));
    }

    /// Paints form `n`: `/<prefix>X<n> Do`.
    pub(crate) fn paint_form(&mut self, n: u32) {
        let name = self.name("X", n);
        self.raw(&format!("/{name} Do\n"));
        self.paints += 1;
    }

    /// Paints image `n` of the page: `/<prefix>Im<n> Do` (in the unit square of the current
    /// transform).
    pub(crate) fn paint_image(&mut self, n: u32) {
        let name = self.name("Im", n);
        self.raw(&format!("/{name} Do\n"));
        self.paints += 1;
    }

    /// One line of glyphs in font `n` of the page: `BT /<prefix>F<n> 1 Tf s 0 0 −s x y Tm
    /// [<gid> adjustment …] TJ ET` (the glyph space flipped into this y-down space). Each glyph
    /// id is four hex digits, big-endian; an adjustment follows a glyph when it is not 0 (in
    /// thousandths of the size, subtracted from the advance, as `TJ` defines it).
    pub(crate) fn glyphs(&mut self, n: u32, size: f32, x: f32, y: f32, run: &[(u16, f32)]) {
        let name = self.name("F", n);
        self.raw(&format!("BT /{name} 1 Tf "));
        self.op(&[size, 0.0, 0.0, -size, x, y], "Tm");
        let out = self.out();
        out.push(b'[');
        for &(gid, adjust) in run {
            out.extend_from_slice(format!("<{gid:04X}>").as_bytes());
            if adjust.abs() >= 0.0005 {
                number(out, f64::from(adjust), 3);
            }
        }
        out.extend_from_slice(b"] TJ ET\n");
        self.paints += 1;
    }

    /// `f` (nonzero fill) when a path was built since the last painting operator; otherwise
    /// nothing (a shape clipped away entirely draws nothing).
    pub(crate) fn fill(&mut self) {
        if self.path_open {
            self.raw("f\n");
            self.path_open = false;
            self.paints += 1;
        }
    }

    /// `S` (stroke) when a path was built since the last painting operator.
    pub(crate) fn stroke(&mut self) {
        if self.path_open {
            self.raw("S\n");
            self.path_open = false;
            self.paints += 1;
        }
    }

    /// Painting operators written so far: a caller compares it before and after to know whether
    /// a shape drew anything.
    pub(crate) fn paints(&self) -> u64 {
        self.paints
    }

    /// The resource name `<prefix><kind><n>`.
    pub(crate) fn name(&self, kind: &str, n: u32) -> String {
        format!("{}{kind}{n}", self.prefix)
    }

    /// Opens a form: what follows goes into its own buffer until [`Ops::end_form`].
    pub(crate) fn begin_form(&mut self) {
        self.path_open = false;
        self.open.push(Vec::new());
    }

    /// Closes the innermost form and returns its index `n` (`/<prefix>X<n>`); forms are numbered
    /// in the order they close. Without an open form, it is an empty form.
    pub(crate) fn end_form(&mut self, bbox: [f32; 4], group: Group) -> u32 {
        self.path_open = false;
        let content = self.open.pop().unwrap_or_default();
        let n = u32::try_from(self.forms.len()).unwrap_or(u32::MAX);
        self.forms.push(Form {
            content,
            bbox,
            group,
        });
        n
    }

    /// Closes the innermost form and throws it away (it drew nothing).
    pub(crate) fn discard_form(&mut self) {
        self.path_open = false;
        self.open.pop();
    }

    /// True when nothing was written.
    pub(crate) fn is_empty(&self) -> bool {
        self.forms.is_empty() && self.page.is_empty() && self.open.iter().all(Vec::is_empty)
    }

    /// The page's content, its graphics states (index order) and its forms (index order). Forms
    /// still open are closed into the page's content, so the result is always balanced.
    pub(crate) fn finish(mut self) -> (Vec<u8>, Vec<Gs>, Vec<Form>) {
        while let Some(inner) = self.open.pop() {
            self.out().extend_from_slice(&inner);
        }
        (self.page, self.gs, self.forms)
    }
}

impl PathSink for Ops {
    fn push(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Move([x, y]) => self.op(&[x, y], "m"),
            Cmd::Line([x, y]) => self.op(&[x, y], "l"),
            Cmd::Curve([ax, ay], [bx, by], [x, y]) => self.op(&[ax, ay, bx, by, x, y], "c"),
            Cmd::Close => self.raw("h\n"),
        }
        self.path_open = true;
    }
}

/// The colour or alpha component of straight byte `b` as a fraction in 0..=1, written so that a
/// renderer converting it back by truncation (MuPDF's draw device: `colorfv × 255`, cast) or by
/// rounding gets `b` exactly: `(b + 0.25) / 255`, at most 1. Plain `b / 255` at 4 decimals came
/// back one level low (the template blue 0xC0 drew as 191).
pub(crate) fn byte_fraction(b: u8) -> f64 {
    ((f64::from(b) + 0.25) / 255.0).min(1.0)
}

/// Appends `v` with at most `decimals` (0..=12) decimals, no exponent, trailing zeros dropped;
/// `-0` is `0` and a non-finite value is `0`. Integer arithmetic on `|v| × 10^decimals` rounded
/// half away from zero: a page of ink writes hundreds of thousands of numbers, and the standard
/// float formatting cost about 30 % of a dense page's export (callgrind). Values too large for
/// that (beyond 9 × 10^15 after scaling; no coordinate Paperline writes comes near) fall back to
/// the standard formatting.
fn number(out: &mut Vec<u8>, v: f64, decimals: usize) {
    let v = if v.is_finite() { v } else { 0.0 };
    let decimals = decimals.min(12);
    let pow = 10_u64.pow(decimals as u32);
    let scaled = (v.abs() * pow as f64).round();
    if scaled >= 9.0e15 {
        let s = format!("{v:.decimals$}");
        let s = if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.')
        } else {
            s.as_str()
        };
        out.extend_from_slice(s.as_bytes());
        return;
    }
    let n = scaled as u64;
    if n == 0 {
        out.push(b'0');
        return;
    }
    if v < 0.0 {
        out.push(b'-');
    }
    digits(out, n / pow, 0);
    let mut frac = n % pow;
    if frac != 0 {
        let mut width = decimals;
        while frac.is_multiple_of(10) {
            frac /= 10;
            width -= 1;
        }
        out.push(b'.');
        digits(out, frac, width);
    }
}

/// Appends the decimal digits of `n`, zero-padded on the left to at least `width` digits.
fn digits(out: &mut Vec<u8>, mut n: u64, width: usize) {
    let mut buf = [b'0'; 20];
    let mut at = buf.len();
    loop {
        at -= 1;
        if let Some(d) = buf.get_mut(at) {
            *d = b'0' + (n % 10) as u8;
        }
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let start = at.min(buf.len().saturating_sub(width));
    out.extend_from_slice(buf.get(start..).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ops: Ops) -> String {
        String::from_utf8(ops.finish().0).unwrap()
    }

    #[test]
    fn numbers_have_at_most_three_decimals_and_no_exponent() {
        let mut ops = Ops::new();
        ops.op(&[1.0, 2.5, 0.0004], "m");
        assert_eq!(text(ops), "1 2.5 0 m\n");
        let mut ops = Ops::new();
        ops.op(&[-0.0001, 1.0e9, f32::NAN, -2.25, 0.3333], "x");
        assert_eq!(text(ops), "0 1000000000 0 -2.25 0.333 x\n");
        let mut ops = Ops::new();
        ops.concat([72.0 / 226.0, 0.0, 0.0, -1.0, 0.0, 792.0]);
        ops.fill_rgb(0x1234_56FF);
        assert_eq!(
            text(ops),
            "0.318584 0 0 -1 0 792 cm\n0.071569 0.204902 0.338235 rg\n"
        );
        // Every value reads back within half a unit of its last decimal, with no exponent, and
        // the integer formatter agrees with the standard one wherever the value is not a tie.
        for decimals in [0, 3, 4, 6] {
            let unit = 10f64.powi(-(decimals as i32));
            for i in -20_000..20_000 {
                let v = f64::from(i) * 0.7319 + f64::from(i % 7) * 1.0e-4;
                let mut out = Vec::new();
                number(&mut out, v, decimals);
                let s = String::from_utf8(out).unwrap();
                assert!(!s.contains(['e', 'E']), "{s}");
                assert!(
                    (s.parse::<f64>().unwrap() - v).abs() <= unit / 2.0 + 1e-9,
                    "{v} {s}"
                );
                let std = format!("{v:.decimals$}");
                let std = if std.contains('.') {
                    std.trim_end_matches('0').trim_end_matches('.').to_owned()
                } else {
                    std
                };
                let tie = ((v.abs() / unit).fract() - 0.5).abs() < 1e-6;
                assert!(
                    tie || s == std || (s == "0" && std == "-0"),
                    "{v}: {s} vs {std}"
                );
            }
        }
        let mut huge = Vec::new();
        number(&mut huge, 1.0e17, 3);
        assert_eq!(huge, b"100000000000000000");
    }

    #[test]
    fn matrices_keep_six_significant_digits_and_colour_bytes_read_back_exactly() {
        // The inverse transform of a page with /UserUnit 10,000.
        let mut ops = Ops::new();
        ops.concat([1.0e-4, 0.0, 0.0, -1.234_567e-4, 0.0, 0.079_2]);
        assert_eq!(text(ops), "0.0001 0 0 -0.000123457 0 0.0792 cm\n");
        for v in [3.141_592e-3_f32, 2.718_281e-5, -6.022_14e-2] {
            let mut ops = Ops::new();
            ops.concat([v, 0.0, 0.0, 0.0, 0.0, 0.0]);
            let s = text(ops);
            let back: f64 = s.split(' ').next().unwrap().parse().unwrap();
            assert!(
                ((back - f64::from(v)) / f64::from(v)).abs() < 1e-5,
                "{v}: {s}"
            );
        }
        // Every byte comes back by truncation (MuPDF) and by rounding (other renderers), read as
        // the f32 a renderer parses.
        for b in 0..=255_u8 {
            let mut out = Vec::new();
            number(&mut out, byte_fraction(b), 6);
            let v: f32 = String::from_utf8(out).unwrap().parse().unwrap();
            assert_eq!((v * 255.0) as u8, b, "truncated");
            assert_eq!((v * 255.0 + 0.5) as u8, b, "rounded");
        }
    }

    #[test]
    fn an_equal_gs_has_the_same_index() {
        let mut ops = Ops::new();
        let a = Gs::alpha(77);
        let m = Gs {
            alpha: 255,
            multiply: true,
            smask: None,
        };
        assert_eq!(ops.gs(a), 0);
        assert_eq!(ops.gs(m), 1);
        assert_eq!(ops.gs(Gs::alpha(77)), 0);
        ops.set_gs(m);
        let (content, gs, _) = ops.finish();
        assert_eq!(gs, vec![a, m]);
        assert_eq!(content, b"/PlGS1 gs\n");
    }

    #[test]
    fn forms_nest_and_are_numbered_in_completion_order() {
        let mut ops = Ops::with_prefix("Pl_1");
        ops.raw("outer-before\n");
        ops.begin_form();
        ops.raw("middle\n");
        ops.begin_form();
        ops.raw("inner\n");
        let inner = ops.end_form(
            [0.0, 0.0, 1.0, 1.0],
            Group {
                isolated: false,
                knockout: false,
            },
        );
        ops.paint_form(inner);
        let middle = ops.end_form(
            [0.0, 0.0, 2.0, 2.0],
            Group {
                isolated: true,
                knockout: true,
            },
        );
        ops.paint_form(middle);
        assert_eq!((inner, middle), (0, 1));
        let (content, _, forms) = ops.finish();
        assert_eq!(content, b"outer-before\n/Pl_1X1 Do\n");
        assert_eq!(forms[0].content, b"inner\n");
        assert_eq!(forms[1].content, b"middle\n/Pl_1X0 Do\n");
        assert_eq!(
            forms[1].group,
            Group {
                isolated: true,
                knockout: true
            }
        );
        assert_eq!(forms[1].bbox, [0.0, 0.0, 2.0, 2.0]);
    }

    #[test]
    fn a_capsule_is_one_closed_subpath_within_its_discs() {
        let mut ops = Ops::new();
        ops.capsule([0.0, 0.0], 2.0, [10.0, 0.0], 2.0);
        ops.fill();
        let s = text(ops);
        assert!(s.starts_with("0 2 m\n") || s.starts_with("0 -2 m\n"), "{s}");
        assert!(s.ends_with("h\nf\n"), "{s}");
        assert_eq!(s.matches(" m\n").count(), 1, "one subpath");
        for line in s.lines().filter(|l| !matches!(*l, "h" | "f")) {
            let mut nums: Vec<f64> = line.split(' ').filter_map(|t| t.parse().ok()).collect();
            assert!(nums.len().is_multiple_of(2), "{line}");
            while let (Some(y), Some(x)) = (nums.pop(), nums.pop()) {
                assert!(
                    (-2.0..=12.0).contains(&x) && (-2.0..=2.0).contains(&y),
                    "({x}, {y}) in {line}"
                );
            }
        }
    }

    #[test]
    fn painting_needs_a_path_and_discarded_forms_leave_nothing() {
        let mut ops = Ops::new();
        ops.fill();
        ops.stroke();
        assert_eq!(ops.paints(), 0);
        assert!(ops.is_empty(), "no path, no paint");
        ops.begin_form();
        ops.raw("unused\n");
        ops.discard_form();
        assert!(ops.is_empty());
        let mut glyphs = Ops::new();
        glyphs.glyphs(2, 64.0, -100.0, 1000.0, &[(0x24, -0.4), (0x1F3, 0.0)]);
        assert_eq!(
            text(glyphs),
            "BT /PlF2 1 Tf 64 0 0 -64 -100 1000 Tm\n[<0024>-0.4<01F3>] TJ ET\n"
        );
    }
}
