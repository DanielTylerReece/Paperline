// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hit testing, selection quads and copy over a page's characters (VIEW-10). Task C4.
//!
//! Every line is measured in its own direction (the mean baseline direction of its characters),
//! so text that runs down a turned page, or at any angle, behaves like horizontal text. Selection
//! quads follow MuPDF's own highlight rule (`fz_highlight_selection`): a character extends the
//! quad before it when it starts where that quad ends, within half its height along the text
//! and a tenth across, at either end, so right-to-left runs merge too. A line that mixes
//! directions (a number inside right-to-left text) gets one quad per visually contiguous piece.
//! Characters are kept in MuPDF's reading order, so copy follows logical order.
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

use crate::text::{CharBox, LineSpan, PageText, Quad};

/// How far along the text a character may start from the end of the quad before it, in
/// character heights, and still extend it (MuPDF's `hfuzz`).
const ALONG_FUZZ: f32 = 0.5;
/// Two lines run in the same direction when their unit directions' dot product is at least this
/// (within about 8 degrees); only then are their extents along the text compared.
const SAME_DIRECTION: f32 = 0.99;
/// How far across the text it may sit (MuPDF's `vfuzz`): a raised or lowered character starts a
/// new quad.
const ACROSS_FUZZ: f32 = 0.1;

type Pt = [f32; 2];

/// A quad's four corners.
#[derive(Clone, Copy)]
struct Corners {
    ul: Pt,
    ur: Pt,
    ll: Pt,
    lr: Pt,
}

impl Corners {
    fn of(q: &Quad) -> Corners {
        let [a, b, c, d, e, f, g, h] = q.p;
        Corners {
            ul: [a, b],
            ur: [c, d],
            ll: [e, f],
            lr: [g, h],
        }
    }

    fn quad(&self) -> Quad {
        let Corners { ul, ur, ll, lr } = *self;
        Quad {
            p: [ul[0], ul[1], ur[0], ur[1], ll[0], ll[1], lr[0], lr[1]],
        }
    }

    fn all(&self) -> [Pt; 4] {
        [self.ul, self.ur, self.ll, self.lr]
    }
}

fn sub(a: Pt, b: Pt) -> Pt {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: Pt, b: Pt) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// `v` scaled to length 1, or `None` when it has no direction (zero length or not finite).
fn unit(v: Pt) -> Option<Pt> {
    let len = v[0].hypot(v[1]);
    (len > 0.0 && len.is_finite()).then(|| [v[0] / len, v[1] / len])
}

/// The quarter turn of `u` that points from a glyph's top to its bottom (page units are y down).
fn across(u: Pt) -> Pt {
    [-u[1], u[0]]
}

/// The distance from `x` to the range `lo..=hi` (0 inside).
fn distance(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo - x
    } else if x > hi {
        x - hi
    } else {
        0.0
    }
}

/// `d`, with NaN (only from coordinates near the `f32` limits) read as infinitely far, so it can
/// never shadow a real distance.
fn far_if_nan(d: f32) -> f32 {
    if d.is_nan() { f32::INFINITY } else { d }
}

impl LineSpan {
    /// Line `first..end` of `chars`, measured once in its own direction: `u` is its characters'
    /// mean baseline direction (the left-to-right edge of each quad), `(1, 0)` when they have
    /// none; `band` and `extent` are its extent across and along over every corner. A range that
    /// does not fit `chars`, or holds no character, gets an empty band, so `hit` never picks it.
    pub(crate) fn measure(first: u32, end: u32, chars: &[CharBox]) -> LineSpan {
        let line = usize::try_from(first)
            .ok()
            .zip(usize::try_from(end).ok())
            .and_then(|(a, b)| chars.get(a..b))
            .unwrap_or_default();
        let sum = line.iter().fold([0.0_f32; 2], |s, c| {
            let k = Corners::of(&c.quad);
            let d = sub(k.ur, k.ul);
            [s[0] + d[0], s[1] + d[1]]
        });
        let u = unit(sum).unwrap_or([1.0, 0.0]);
        let v = across(u);
        let mut band = (f32::INFINITY, f32::NEG_INFINITY);
        let mut extent = (f32::INFINITY, f32::NEG_INFINITY);
        for p in line.iter().flat_map(|c| Corners::of(&c.quad).all()) {
            let (s, t) = (dot(p, u), dot(p, v));
            band = (band.0.min(t), band.1.max(t));
            extent = (extent.0.min(s), extent.1.max(s));
        }
        LineSpan {
            first,
            end,
            u,
            band,
            extent,
        }
    }
}

/// The span of character `c` along direction `u`.
fn span(c: &CharBox, u: Pt) -> (f32, f32) {
    Corners::of(&c.quad)
        .all()
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &p| {
            let s = dot(p, u);
            (lo.min(s), hi.max(s))
        })
}

impl PageText {
    /// The number of characters on the page (saturating at `u32::MAX`).
    pub fn char_count(&self) -> u32 {
        u32::try_from(self.chars.len()).unwrap_or(u32::MAX)
    }

    /// The character under `(x, y)` (page units), for a press or a release. Each line is measured
    /// in its own direction (stored when the page was built, so a hit costs a step or two per line
    /// plus the chosen line's characters). Only lines within half their height of the point
    /// (across) count. A line level with the point (its height holds the point) is preferred, as
    /// MuPDF's own closest-line rule does (`find_closest_in_page`, stext-search.c): the nearest
    /// line, by the distance from the point to its box in its own frame (0 inside), is taken only
    /// when no level line runs along the same stretch of the text in the same direction, which
    /// means it lies in another column. So past the end of a short line or in a paragraph indent
    /// the point stays on its own line, while in the gap of a column whose baselines do not line
    /// up with the next column's it goes to the line under it. Ties go to a level line, then to the
    /// earlier line. In the line: the character under the point, else the one whose centre is
    /// nearest (left of a line is its first character, right of it its last). `None` when no line
    /// is near, the page has no text or a coordinate is not finite.
    pub fn hit(&self, x: f32, y: f32) -> Option<u32> {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let p = [x, y];
        // (distance, outside the line's height, line), smallest first.
        let mut best: Option<(f32, bool, &LineSpan)> = None;
        for line in &self.lines {
            let (s, t) = (dot(p, line.u), dot(p, across(line.u)));
            let (lo, hi) = line.band;
            let outside = !(lo <= t && t < hi);
            let off = distance(t, lo, hi);
            // Within half the line's height; false for every empty band and for NaN.
            let near = off <= (hi - lo) / 2.0;
            if !near {
                continue;
            }
            let d = far_if_nan(off.hypot(distance(s, line.extent.0, line.extent.1)));
            let better = best.is_none_or(|(bd, bout, _)| d < bd || (d == bd && bout && !outside));
            if better && self.line_chars(line).is_some() {
                best = Some((d, outside, line));
            }
        }
        let (_, outside, nearest) = best?;
        let line = if outside {
            self.level_in_same_column(p, nearest).unwrap_or(nearest)
        } else {
            nearest
        };
        let s = dot(p, line.u);
        let mut best: Option<(f32, u32)> = None;
        for (k, c) in self.line_chars(line)?.iter().enumerate() {
            // `line_chars` checked `first..end` against the characters, so this always fits.
            let Some(i) = u32::try_from(k)
                .ok()
                .and_then(|k| line.first.checked_add(k))
            else {
                break;
            };
            let (lo, hi) = span(c, line.u);
            if lo <= s && s < hi {
                return Some(i);
            }
            let d = far_if_nan((s - (lo + hi) / 2.0).abs());
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// The highlight of characters `a..=b` (inclusive, in either order; indices past the end mean
    /// the last character): one quad per run of characters that follow each other on a line,
    /// which is one per line for ordinary text. Zero-width characters add nothing. Empty for a
    /// page without text.
    pub fn selection_quads(&self, a: u32, b: u32) -> Vec<Quad> {
        let Some(chars) = self.range(a, b) else {
            return Vec::new();
        };
        let mut quads = Vec::new();
        let mut run: Option<(u32, Corners)> = None;
        for c in chars {
            let q = Corners::of(&c.quad);
            if q.ll == q.lr && q.ul == q.ur {
                continue;
            }
            if let Some((line, end)) = run.as_mut()
                && *line == c.line
            {
                if extends(end, &q, true) {
                    (end.ur, end.lr) = (q.ur, q.lr);
                    continue;
                }
                if extends(end, &q, false) {
                    (end.ul, end.ll) = (q.ul, q.ll);
                    continue;
                }
            }
            if let Some((_, end)) = run.replace((c.line, q)) {
                quads.push(end.quad());
            }
        }
        if let Some((_, end)) = run {
            quads.push(end.quad());
        }
        quads
    }

    /// The text of characters `a..=b` (inclusive, in either order; indices past the end mean the
    /// last character), with a `\n` wherever the line changes. Empty for a page without text.
    pub fn copy(&self, a: u32, b: u32) -> String {
        let Some(chars) = self.range(a, b) else {
            return String::new();
        };
        let mut out = String::with_capacity(chars.len() + chars.len() / 16);
        let mut line = None;
        for c in chars {
            if line.is_some_and(|l| l != c.line) {
                out.push('\n');
            }
            line = Some(c.line);
            out.push(c.ch);
        }
        out
    }

    /// The line level with `p` (its height holds `p`) that runs in `nearest`'s direction and
    /// overlaps it along the text, so lies in the same column; the one nearest `p` along the text
    /// if several do, the earlier on a tie.
    fn level_in_same_column(&self, p: Pt, nearest: &LineSpan) -> Option<&LineSpan> {
        let mut best: Option<(f32, &LineSpan)> = None;
        for line in &self.lines {
            let t = dot(p, across(line.u));
            let level = line.band.0 <= t && t < line.band.1;
            let same_column = dot(line.u, nearest.u) >= SAME_DIRECTION
                && line.extent.0 < nearest.extent.1
                && nearest.extent.0 < line.extent.1;
            if !(level && same_column) || self.line_chars(line).is_none() {
                continue;
            }
            let along = far_if_nan(distance(dot(p, line.u), line.extent.0, line.extent.1));
            if best.is_none_or(|(d, _)| along < d) {
                best = Some((along, line));
            }
        }
        best.map(|(_, line)| line)
    }

    /// Characters `min(a, b)..=max(a, b)`, both clamped to the last character; `None` when the
    /// page has none.
    fn range(&self, a: u32, b: u32) -> Option<&[CharBox]> {
        let last = self.chars.len().checked_sub(1)?;
        let clamp = |i: u32| usize::try_from(i).map_or(last, |i| i.min(last));
        self.chars.get(clamp(a.min(b))..=clamp(a.max(b)))
    }

    /// The characters of `line`; `None` for an empty line or a range outside the page.
    fn line_chars(&self, line: &LineSpan) -> Option<&[CharBox]> {
        let first = usize::try_from(line.first).ok()?;
        let end = usize::try_from(line.end).ok()?;
        self.chars.get(first..end).filter(|c| !c.is_empty())
    }
}

/// Whether character `q` extends the quad `end` of the run before it: after it (left to right in
/// the run's direction) when `after`, else before it (right to left). MuPDF's `is_near` on both
/// edges: the touching corners of `q` lie within [`ALONG_FUZZ`] heights of `end`'s along the text
/// and [`ACROSS_FUZZ`] across, and `q` lies on the far side of them.
fn extends(end: &Corners, q: &Corners, after: bool) -> bool {
    let Some(u) = unit(sub(end.ur, end.ul)).or_else(|| unit(sub(q.ur, q.ul))) else {
        return false;
    };
    let height = {
        let d = sub(q.ll, q.ul);
        d[0].hypot(d[1])
    };
    let near = |from: Pt, touch: Pt, far: Pt| {
        let off = dot(sub(touch, from), across(u)).abs();
        let d1 = dot(sub(touch, from), u).abs();
        let d2 = dot(sub(far, from), u).abs();
        off < ACROSS_FUZZ * height && d1 < ALONG_FUZZ * height && d1 < d2
    };
    if after {
        near(end.lr, q.ll, q.lr) && near(end.ur, q.ul, q.ur)
    } else {
        near(end.ll, q.lr, q.ll) && near(end.ul, q.ur, q.ul)
    }
}

#[cfg(test)]
mod tests {
    use crate::text::{CharBox, LineSpan, PageText, Quad};

    /// A quad from its left, top, right and bottom edges (horizontal text).
    fn rect_quad(x0: f32, y0: f32, x1: f32, y1: f32) -> Quad {
        Quad {
            p: [x0, y0, x1, y0, x0, y1, x1, y1],
        }
    }

    /// A page of lines, each a list of character quads; every character is `'x'`.
    fn page(lines: &[Vec<Quad>]) -> PageText {
        let mut chars = Vec::new();
        let mut spans = Vec::new();
        for (line, quads) in lines.iter().enumerate() {
            let first = chars.len() as u32;
            for &quad in quads {
                chars.push(CharBox {
                    quad,
                    ch: 'x',
                    line: line as u32,
                });
            }
            spans.push(LineSpan::measure(first, chars.len() as u32, &chars));
        }
        PageText {
            chars,
            lines: spans,
        }
    }

    /// Two lines, "Hello" at y 0..10 and "world" at y 20..30, characters 10 units wide from x = 0.
    fn two_lines() -> PageText {
        let mut chars = Vec::new();
        let mut lines = Vec::new();
        for (line, (word, y)) in [("Hello", 0.0_f32), ("world", 20.0)]
            .into_iter()
            .enumerate()
        {
            let first = chars.len() as u32;
            for (i, ch) in word.chars().enumerate() {
                let x = i as f32 * 10.0;
                chars.push(CharBox {
                    quad: Quad {
                        p: [x, y, x + 10.0, y, x, y + 10.0, x + 10.0, y + 10.0],
                    },
                    ch,
                    line: line as u32,
                });
            }
            lines.push(LineSpan::measure(first, chars.len() as u32, &chars));
        }
        PageText { chars, lines }
    }

    #[test]
    fn hit_finds_the_character_under_the_point_and_snaps_to_line_ends() {
        let t = two_lines();
        assert_eq!(t.char_count(), 10);
        assert_eq!(t.hit(15.0, 5.0), Some(1), "inside 'e'");
        assert_eq!(
            t.hit(-30.0, 5.0),
            Some(0),
            "left of the line → its first character"
        );
        assert_eq!(
            t.hit(400.0, 25.0),
            Some(9),
            "right of the line → its last character"
        );
        assert_eq!(
            t.hit(15.0, 14.0),
            Some(1),
            "between lines → the nearer line within half a line height"
        );
        assert_eq!(t.hit(15.0, 200.0), None, "far below every line");
    }

    #[test]
    fn selection_is_inclusive_order_independent_and_one_quad_per_line() {
        let t = two_lines();
        let q = t.selection_quads(7, 2);
        assert_eq!(q.len(), 2);
        assert_eq!(
            q[0].p,
            [20.0, 0.0, 50.0, 0.0, 20.0, 10.0, 50.0, 10.0],
            "'llo' on line 1"
        );
        assert_eq!(
            q[1].p,
            [0.0, 20.0, 30.0, 20.0, 0.0, 30.0, 30.0, 30.0],
            "'wor' on line 2"
        );
        assert_eq!(t.selection_quads(3, 3).len(), 1);
    }

    #[test]
    fn copy_joins_lines_with_newlines_and_clamps_the_range() {
        let t = two_lines();
        assert_eq!(t.copy(2, 7), "llo\nwor");
        assert_eq!(t.copy(7, 2), "llo\nwor");
        assert_eq!(t.copy(0, 999), "Hello\nworld");
        assert_eq!(PageText::empty().copy(0, 5), "");
        assert!(PageText::empty().selection_quads(0, 5).is_empty());
        assert_eq!(PageText::empty().hit(0.0, 0.0), None);
    }

    #[test]
    fn ranges_past_the_end_clamp_to_the_last_character() {
        let t = two_lines();
        assert_eq!(t.copy(900, 999), "d");
        assert_eq!(t.copy(u32::MAX, 8), "ld");
        let q = t.selection_quads(999, 5);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].p, [0.0, 20.0, 50.0, 20.0, 0.0, 30.0, 50.0, 30.0]);
    }

    /// Text turned a quarter clockwise (a `/Rotate 90` page): lines run down the page and the
    /// next line sits to the left. A glyph's top faces +x, so `ul` is its top-right corner.
    fn down_quad(x0: f32, x1: f32, y0: f32, y1: f32) -> Quad {
        Quad {
            p: [x1, y0, x1, y1, x0, y0, x0, y1],
        }
    }

    #[test]
    fn hit_measures_vertical_lines_in_their_own_direction() {
        let t = page(&[
            (0..3)
                .map(|i| down_quad(100.0, 110.0, i as f32 * 10.0, i as f32 * 10.0 + 10.0))
                .collect(),
            (0..3)
                .map(|i| down_quad(80.0, 90.0, i as f32 * 10.0, i as f32 * 10.0 + 10.0))
                .collect(),
        ]);
        assert_eq!(t.hit(105.0, 15.0), Some(1), "second character of line 1");
        assert_eq!(t.hit(85.0, 15.0), Some(4), "second character of line 2");
        assert_eq!(t.hit(85.0, 25.0), Some(5));
        assert_eq!(t.hit(85.0, -40.0), Some(3), "above line 2 → its first");
        assert_eq!(t.hit(85.0, 90.0), Some(5), "below line 2 → its last");
        assert_eq!(t.hit(40.0, 15.0), None, "far to the left of every line");
        let q = t.selection_quads(3, 5);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].p, [90.0, 0.0, 90.0, 30.0, 80.0, 0.0, 80.0, 30.0]);
    }

    /// Two columns of two lines; the right column sits 5 units lower than the left one.
    fn two_columns() -> PageText {
        let line = |x: f32, y: f32| -> Vec<Quad> {
            (0..5)
                .map(|i| {
                    let x0 = x + i as f32 * 10.0;
                    rect_quad(x0, y, x0 + 10.0, y + 10.0)
                })
                .collect()
        };
        page(&[
            line(0.0, 0.0),
            line(0.0, 20.0),
            line(100.0, 5.0),
            line(100.0, 25.0),
        ])
    }

    #[test]
    fn hit_picks_the_line_in_the_column_under_the_point() {
        let t = two_columns();
        assert_eq!(t.hit(125.0, 8.0), Some(12), "inside the right column");
        assert_eq!(t.hit(25.0, 8.0), Some(2), "inside the left column");
        assert_eq!(
            t.hit(70.0, 7.0),
            Some(4),
            "gutter, nearer the left line's end"
        );
        assert_eq!(
            t.hit(90.0, 7.0),
            Some(10),
            "gutter, nearer the right line's start"
        );
        // Between lines: the left column's second line is nearer across (2 vs 3 units) but 70
        // units away along; the right column's first line holds the point along its length.
        assert_eq!(t.hit(120.0, 18.0), Some(12));
        // Inside the left column's second line's height but 70 units past its end; the right
        // column's second line is 4 units away across, under the point, and does not overlap the
        // left line along the text (another column): the nearer line wins.
        assert_eq!(t.hit(120.0, 21.0), Some(17));
    }

    /// Lines of 10-unit characters, 10 units high, from `x0` to `x1` at top `y`.
    fn line_of(x0: f32, x1: f32, y: f32) -> Vec<Quad> {
        let n = ((x1 - x0) / 10.0) as usize;
        (0..n)
            .map(|i| {
                let x = x0 + i as f32 * 10.0;
                rect_quad(x, y, x + 10.0, y + 10.0)
            })
            .collect()
    }

    #[test]
    fn in_one_column_the_line_level_with_the_point_wins_over_a_nearer_one() {
        // MuPDF's quads leave only a small gap between lines (2 units here), so the lower half
        // of a line lies within half a height of the next one.
        // A short line: dragging past its end, in its lower half, stays on it.
        let short = page(&[line_of(0.0, 50.0, 0.0), line_of(0.0, 140.0, 12.0)]);
        assert_eq!(
            short.hit(100.0, 8.0),
            Some(4),
            "the short line's last character"
        );
        assert_eq!(
            short.hit(100.0, 11.0),
            Some(4 + 1 + 10),
            "in the gap: the nearer line"
        );
        // A paragraph indent: a press in it, in the upper half of the indented line, lands on that
        // line's first character, not on the line above.
        let indent = page(&[line_of(0.0, 140.0, 0.0), line_of(20.0, 140.0, 12.0)]);
        assert_eq!(
            indent.hit(10.0, 14.0),
            Some(14),
            "the indented line's first character"
        );
        assert_eq!(indent.hit(10.0, 8.0), Some(1), "level with the first line");
    }

    #[test]
    fn right_to_left_runs_give_one_quad_and_gaps_split_them() {
        // Logical order placed right to left (Hebrew or Arabic): x 40..50, 30..40, 20..30.
        let rtl = page(&[(0..3)
            .map(|i| {
                let x0 = 40.0 - i as f32 * 10.0;
                rect_quad(x0, 0.0, x0 + 10.0, 10.0)
            })
            .collect()]);
        let q = rtl.selection_quads(0, 2);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].p, [20.0, 0.0, 50.0, 0.0, 20.0, 10.0, 50.0, 10.0]);
        assert_eq!(rtl.hit(45.0, 5.0), Some(0));
        assert_eq!(
            rtl.hit(-10.0, 5.0),
            Some(2),
            "left of the line → its leftmost"
        );

        let gaps = page(&[vec![
            rect_quad(0.0, 0.0, 10.0, 10.0),
            rect_quad(10.0, 0.0, 20.0, 10.0),
            rect_quad(20.0, -4.0, 30.0, 6.0), // raised 4 units (more than a tenth of its height)
            rect_quad(40.0, 0.0, 50.0, 10.0), // 10 units after the raised one, past half a height
            rect_quad(50.0, 0.0, 50.0, 10.0), // zero width: not part of any quad
            rect_quad(50.0, 0.0, 60.0, 10.0),
        ]]);
        let q = gaps.selection_quads(0, 5);
        let p: Vec<[f32; 8]> = q.iter().map(|q| q.p).collect();
        assert_eq!(
            p,
            vec![
                [0.0, 0.0, 20.0, 0.0, 0.0, 10.0, 20.0, 10.0],
                [20.0, -4.0, 30.0, -4.0, 20.0, 6.0, 30.0, 6.0],
                [40.0, 0.0, 60.0, 0.0, 40.0, 10.0, 60.0, 10.0],
            ]
        );
        assert_eq!(gaps.copy(0, 5), "xxxxxx");
    }

    #[test]
    fn hostile_input_never_panics() {
        let t = two_lines();
        assert_eq!(t.hit(f32::NAN, 5.0), None);
        assert_eq!(t.hit(5.0, f32::INFINITY), None);
        assert_eq!(t.hit(f32::NEG_INFINITY, 5.0), None);
        // Line ranges that point outside the characters and quads that are not numbers.
        let chars = vec![CharBox {
            quad: Quad { p: [f32::NAN; 8] },
            ch: 'x',
            line: 0,
        }];
        let lines = vec![
            LineSpan::measure(1, 0, &chars),
            LineSpan::measure(0, 7, &chars),
            LineSpan::measure(0, 1, &chars),
        ];
        let bad = PageText { chars, lines };
        assert_eq!(bad.hit(0.0, 0.0), None);
        let _ = bad.selection_quads(0, 3);
        assert_eq!(bad.copy(0, 3), "x");
        assert_eq!(bad.char_count(), 1);
        // A line measured over real characters whose range then stops fitting them is skipped.
        let mut t = two_lines();
        t.lines[1].end = 99;
        assert_eq!(
            t.hit(15.0, 25.0),
            None,
            "line 2 no longer fits; line 1 is too far"
        );
        assert_eq!(t.hit(15.0, 5.0), Some(1));
    }
}
