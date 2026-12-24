// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline's own look-alikes of six fixed built-in forms (G50): Checklist, Cornell, Lined
//! heading, US Legal, Dots S bottom and Day. Like the sized families, each is drawn from
//! Paperline's own numbers, chosen from generic paper conventions (spec §8.8); the tablet's
//! template files are never read, copied, shipped or fetched.
//!
//! Numbers are page units: device pixels at 226 dpi, so 226 units are an inch and a note page is
//! 1404 × 1872. Every form uses the shared pen ([`PEN_WIDTH`]) and colours: ruling in the line
//! colour, dots in the dot colour, and the lines and boxes that structure the page in the frame
//! colour, drawn after the ruling (on top, as the margin frame of `Grid margin`). A form goes on down a long page, as ruled lines do; it
//! draws nothing on a page too small for one row of it, and nothing past
//! [`MAX_BUILTIN_PRIMS`] (a page is drawn whole or not at all).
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

use super::grammar::Form;
use super::{Axis, DOT_RADIUS, DOT_RGBA, FRAME_RGBA, MAX_BUILTIN_PRIMS, PEN_WIDTH, line};
use pl_format::template::TemplatePrim;

/// The look-alike of `form` on a `w × h` page (finite and positive).
pub(super) fn draw(form: Form, w: f64, h: f64) -> Vec<TemplatePrim> {
    match form {
        Form::Checklist => checklist(w, h),
        Form::Cornell => cornell(w, h),
        Form::LinedHeading => lined_heading(w, h),
        Form::UsLegal => us_legal(w, h),
        Form::DotsBottom => dots_bottom(w, h),
        Form::Day => day(w, h),
    }
    .unwrap_or_default()
}

/// Room for `total` primitives, or `None` past [`MAX_BUILTIN_PRIMS`].
fn room(total: usize) -> Option<Vec<TemplatePrim>> {
    (total <= MAX_BUILTIN_PRIMS).then(|| Vec::with_capacity(total))
}

/// The positions of `axis`, or `None` when it has none.
fn some(axis: Axis) -> Option<Axis> {
    (axis.n > 0).then_some(axis)
}

/// The last position of `axis` (which has one).
fn last(axis: Axis) -> f64 {
    axis.start + f64::from(axis.n.saturating_sub(1)) * axis.step
}

/// A structure line: the shared pen in the frame colour.
fn rule(x0: f64, y0: f64, x1: f64, y1: f64) -> TemplatePrim {
    TemplatePrim::Line {
        x0,
        y0,
        x1,
        y1,
        width: PEN_WIDTH,
        rgba: FRAME_RGBA,
    }
}

/// Checklist: the row pitch (about 9 mm).
const CHECK_PITCH: f64 = 80.0;
/// Checklist: the boxes' left edge, and the rules' margin from the right edge.
const CHECK_MARGIN: f64 = 80.0;
/// Checklist: a box's side.
const CHECK_BOX: f64 = 40.0;
/// Checklist: from a box to its rule.
const CHECK_GAP: f64 = 40.0;

/// Checklist: a row every 80, its rule from y = 2 × 80 down to h − 80 (as the `Lines` family
/// places its rules), running from x = 160 to w − 80; left of each rule a 40-unit box (about
/// 4.5 mm) at x = 80, 40 short of the rule, halfway between its rule and the one above (from 60 to
/// 20 above it). Rules first, then the boxes. A note page has 21 rows.
fn checklist(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    let (x0, x1) = (CHECK_MARGIN + CHECK_BOX + CHECK_GAP, w - CHECK_MARGIN);
    if x1 <= x0 {
        return None;
    }
    let rows = some(Axis::new(2.0 * CHECK_PITCH, CHECK_PITCH, h - CHECK_PITCH)?)?;
    let mut out = room(2 * rows.len())?;
    out.extend(rows.iter().map(|y| line(x0, y, x1, y)));
    out.extend(rows.iter().map(|y| TemplatePrim::Rect {
        x: CHECK_MARGIN,
        y: y - (CHECK_PITCH + CHECK_BOX) / 2.0,
        w: CHECK_BOX,
        h: CHECK_BOX,
        stroke: Some((PEN_WIDTH, FRAME_RGBA)),
        fill: None,
    }));
    Some(out)
}

/// Cornell: the ruling's pitch (as `P Lines medium`).
const CORNELL_PITCH: f64 = 70.0;
/// Cornell: the title rule.
const CORNELL_TITLE: f64 = 140.0;
/// Cornell: the cue rule.
const CORNELL_CUE: f64 = 420.0;
/// Cornell: the least height of the summary band.
const CORNELL_SUMMARY: f64 = 350.0;

/// Cornell, on the medium ruling (70): a title band above a title rule across the page at
/// 2 × 70; the cue column left of a rule at x = 420 (6 × 70, about 30 % of a note page, as the
/// classic 2.5 in of a letter page's 8.5 in); a summary band below a rule across the page on the
/// ruling's last position at least 350 (5 × 70) above the bottom, so it stays at the bottom of a
/// long page. Note rules every 70 between the title and summary rules, right of the cue rule
/// only; the cue column and the summary band stay blank. Note rules first, then the title, cue
/// and summary rules. A note page: note rules from 210 to 1400, the summary rule at 1470.
fn cornell(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    if w <= CORNELL_CUE + CORNELL_PITCH {
        return None;
    }
    // The ruling below the title rule: its last position is the summary rule, the rest note rules.
    let ruling = Axis::new(
        CORNELL_TITLE + CORNELL_PITCH,
        CORNELL_PITCH,
        h - CORNELL_SUMMARY,
    )?;
    if ruling.n < 2 {
        return None;
    }
    let notes = Axis {
        n: ruling.n - 1,
        ..ruling
    };
    let summary = last(ruling);
    let mut out = room(notes.len() + 3)?;
    out.extend(notes.iter().map(|y| line(CORNELL_CUE, y, w, y)));
    out.push(rule(0.0, CORNELL_TITLE, w, CORNELL_TITLE));
    out.push(rule(CORNELL_CUE, CORNELL_TITLE, CORNELL_CUE, summary));
    out.push(rule(0.0, summary, w, summary));
    Some(out)
}

/// Lined heading: the ruling's pitch (as `P Lines medium`).
const HEADING_PITCH: f64 = 70.0;
/// Lined heading: the heading rule.
const HEADING_RULE: f64 = 280.0;

/// Lined heading: a heading band four pitches of the medium ruling high, closed by a heading rule
/// across the page at 4 × 70 = 280; below it rules across the page every 70 from 350 down to
/// h − 70, the very rules of `P Lines medium` there. Rules first, then the heading rule. A note
/// page has 21 rules under the heading.
fn lined_heading(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    let rows = some(Axis::new(
        HEADING_RULE + HEADING_PITCH,
        HEADING_PITCH,
        h - HEADING_PITCH,
    )?)?;
    let mut out = room(rows.len() + 1)?;
    out.extend(rows.iter().map(|y| line(0.0, y, w, y)));
    out.push(rule(0.0, HEADING_RULE, w, HEADING_RULE));
    Some(out)
}

/// US Legal: legal (wide) ruling, 11/32 in (77.7 units, rounded).
const LEGAL_PITCH: f64 = 78.0;
/// US Legal: the margin rule.
const LEGAL_MARGIN: f64 = 226.0;

/// US Legal: rules across the page every 78 from y = 2 × 78 down to h − 78 (as the `Lines`
/// family places its rules); a margin rule the page's full height 1 in (226) from the left edge,
/// near a legal pad's 1.25 in on 8.5 in scaled to a note page (0.91 in). Rules first, then the
/// margin rule. A note page has 22 rules.
fn us_legal(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    if w <= LEGAL_MARGIN + LEGAL_PITCH {
        return None;
    }
    let rows = some(Axis::new(2.0 * LEGAL_PITCH, LEGAL_PITCH, h - LEGAL_PITCH)?)?;
    let mut out = room(rows.len() + 1)?;
    out.extend(rows.iter().map(|y| line(0.0, y, w, y)));
    out.push(rule(LEGAL_MARGIN, 0.0, LEGAL_MARGIN, h));
    Some(out)
}

/// Dots S bottom: the dot spacing (as `P Dots S`).
const BOTTOM_SPACING: f64 = 44.0;
/// Dots S bottom: the blank band's height (ten spacings, about a quarter of a note page).
const BOTTOM_BAND: f64 = 440.0;

/// Dots S bottom: the dots of `P Dots S` (every 44, centred on the page) without the rows above
/// y = 440, a blank band at the top; row by row from the top. A note page keeps 33 of the 43
/// rows, from y = 452.
fn dots_bottom(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    let cols = Axis::centred(0.0, w, BOTTOM_SPACING)?;
    let rows = Axis::centred(0.0, h, BOTTOM_SPACING)?;
    // The band holds a handful of rows, so this stops after a few.
    let above = rows.iter().take_while(|&y| y < BOTTOM_BAND).count();
    let kept = rows.len() - above;
    // Each axis is at most MAX_BUILTIN_PRIMS; `saturating_mul` keeps the product in range on any `usize`.
    let total = cols.len().saturating_mul(kept);
    if total == 0 {
        return None;
    }
    let mut out = room(total)?;
    for cy in rows.iter().skip(above) {
        out.extend(cols.iter().map(|cx| TemplatePrim::Circle {
            cx,
            cy,
            r: DOT_RADIUS,
            stroke: None,
            fill: Some(DOT_RGBA),
        }));
    }
    Some(out)
}

/// Day: the header rule (about an inch down).
const DAY_HEADER: f64 = 240.0;
/// Day: an hour row's height (about 11 mm).
const DAY_HOUR: f64 = 96.0;
/// Day: the time column's width.
const DAY_TIMES: f64 = 144.0;

/// Day: a header band for the date, above a header rule across the page at 240; below it an
/// hour row every 96, each closed by an hour rule across the page, from 336 down to h − 96, and
/// split by a half-hour rule 48 above its hour rule (near `P Lines small`'s 52). A time column
/// 144 wide (1.5 rows) for writing the hours, left of a rule from the header rule to the last
/// hour rule: half-hour rules start at it, so only hour rules cross it. No hour labels (a
/// template draws no text, CR-E1-15). Half-hour rules, hour rules, then the header and time
/// column rules. A note page has 16 hour rows (6:00 to 22:00, say).
fn day(w: f64, h: f64) -> Option<Vec<TemplatePrim>> {
    if w <= DAY_TIMES + DAY_HOUR {
        return None;
    }
    let hours = some(Axis::new(DAY_HEADER + DAY_HOUR, DAY_HOUR, h - DAY_HOUR)?)?;
    let mut out = room(2 * hours.len() + 2)?;
    let half = DAY_HOUR / 2.0;
    out.extend(hours.iter().map(|y| line(DAY_TIMES, y - half, w, y - half)));
    out.extend(hours.iter().map(|y| line(0.0, y, w, y)));
    out.push(rule(0.0, DAY_HEADER, w, DAY_HEADER));
    out.push(rule(DAY_TIMES, DAY_HEADER, DAY_TIMES, last(hours)));
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::template_draw::builtin_template;
    use pl_format::template::TemplatePrim;

    const W: f32 = 1404.0;
    const H: f32 = 1872.0;
    const LINE: u32 = 0xC3C3_C3FF;
    const FRAME: u32 = 0xA8A8_A8FF;
    const DOT: u32 = 0xA0A0_A0FF;

    /// A primitive by its look: every line and box in the 2-unit pen, every dot of radius 2.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Shape {
        /// A ruling line, `(x0, y0, x1, y1)`.
        L(f64, f64, f64, f64),
        /// A structure line in the frame colour.
        F(f64, f64, f64, f64),
        /// A box outlined in the frame colour, `(x, y, w, h)`.
        B(f64, f64, f64, f64),
        /// A dot, `(cx, cy)`.
        D(f64, f64),
    }
    use Shape::*;

    fn shapes(name: &str, w: f32, h: f32) -> Vec<Shape> {
        builtin_template(name, w, h)
            .iter()
            .map(|p| match *p {
                TemplatePrim::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    width: 2.0,
                    rgba: LINE,
                } => L(x0, y0, x1, y1),
                TemplatePrim::Line {
                    x0,
                    y0,
                    x1,
                    y1,
                    width: 2.0,
                    rgba: FRAME,
                } => F(x0, y0, x1, y1),
                TemplatePrim::Rect {
                    x,
                    y,
                    w,
                    h,
                    stroke: Some((2.0, FRAME)),
                    fill: None,
                } => B(x, y, w, h),
                TemplatePrim::Circle {
                    cx,
                    cy,
                    r: 2.0,
                    stroke: None,
                    fill: Some(DOT),
                } => D(cx, cy),
                ref other => panic!("{name}: unexpected {other:?}"),
            })
            .collect()
    }

    /// `n` positions from `start` every `step`.
    fn every(start: f64, step: f64, n: u32) -> impl Iterator<Item = f64> {
        (0..n).map(move |i| start + step * f64::from(i))
    }

    #[test]
    fn a_checklist_is_a_column_of_boxes_beside_ruled_lines() {
        // Rows every 80 from 160 down to 1760 (1840 > 1872 - 80): rules from x = 160 to 1404 - 80,
        // then a 40-unit box at x = 80 halfway between each rule and the one above it.
        let rows: Vec<f64> = every(160.0, 80.0, 21).collect();
        let want: Vec<Shape> = rows
            .iter()
            .map(|&y| L(160.0, y, 1324.0, y))
            .chain(rows.iter().map(|&y| B(80.0, y - 60.0, 40.0, 40.0)))
            .collect();
        assert_eq!(shapes("P Checklist", W, H), want);
    }

    #[test]
    fn a_cornell_page_has_a_cue_column_a_note_area_and_a_summary_band() {
        // The medium ruling (70) below a title rule at 140; the summary rule on the ruling's last
        // position at least 350 above the bottom (1470); note rules right of the cue rule at 420.
        let want: Vec<Shape> = every(210.0, 70.0, 18)
            .map(|y| L(420.0, y, 1404.0, y))
            .chain([
                F(0.0, 140.0, 1404.0, 140.0),
                F(420.0, 140.0, 420.0, 1470.0),
                F(0.0, 1470.0, 1404.0, 1470.0),
            ])
            .collect();
        assert_eq!(shapes("P Cornell", W, H), want);
        // Two screens: the summary band stays at the bottom (3744 - 350 = 3394; 140 + 46 x 70).
        let long = shapes("P Cornell", W, 2.0 * H);
        assert_eq!(long.last(), Some(&F(0.0, 3360.0, 1404.0, 3360.0)));
        assert_eq!(long.len(), 45 + 3);
    }

    #[test]
    fn lined_heading_is_a_heading_rule_above_the_medium_ruling() {
        let want: Vec<Shape> = every(350.0, 70.0, 21)
            .map(|y| L(0.0, y, 1404.0, y))
            .chain([F(0.0, 280.0, 1404.0, 280.0)])
            .collect();
        let got = shapes("P Lined heading", W, H);
        assert_eq!(got, want);
        // Below the heading, the very rules of "P Lines medium".
        let medium: Vec<Shape> = shapes("P Lines medium", W, H)
            .into_iter()
            .filter(|s| matches!(s, L(_, y, _, _) if *y > 280.0))
            .collect();
        assert_eq!(got[..got.len() - 1], medium[..]);
    }

    #[test]
    fn us_legal_is_wide_ruling_with_a_left_margin_rule() {
        // 11/32 in (78 units at 226 per inch) from 156 down to 1794 = 1872 - 78; the margin rule
        // 1 in (226) from the left edge, the page's full height.
        let want: Vec<Shape> = every(156.0, 78.0, 22)
            .map(|y| L(0.0, y, 1404.0, y))
            .chain([F(226.0, 0.0, 226.0, 1872.0)])
            .collect();
        assert_eq!(shapes("P US Legal", W, H), want);
    }

    #[test]
    fn dots_s_bottom_is_the_small_dot_grid_below_a_blank_band() {
        let got = shapes("P Dots S bottom", W, H);
        let small: Vec<Shape> = shapes("P Dots S", W, H)
            .into_iter()
            .filter(|s| matches!(s, D(_, y) if *y >= 440.0))
            .collect();
        assert_eq!(got, small);
        // Rows of "P Dots S" from y = 12: the first at or below 440 is 452; 32 columns x 33 rows.
        assert_eq!(got.first(), Some(&D(20.0, 452.0)));
        assert_eq!(got.len(), 32 * 33);
    }

    #[test]
    fn a_day_page_has_a_header_band_and_hour_rows() {
        // Hour rules every 96 from 336 down to 1776 = 1872 - 96 (16 hours below the header rule
        // at 240), each with a half-hour rule 48 above it from the time column (144) rightwards.
        let hours: Vec<f64> = every(336.0, 96.0, 16).collect();
        let want: Vec<Shape> = hours
            .iter()
            .map(|&y| L(144.0, y - 48.0, 1404.0, y - 48.0))
            .chain(hours.iter().map(|&y| L(0.0, y, 1404.0, y)))
            .chain([F(0.0, 240.0, 1404.0, 240.0), F(144.0, 240.0, 144.0, 1776.0)])
            .collect();
        assert_eq!(shapes("P Day", W, H), want);
    }

    #[test]
    fn a_form_needs_room_for_one_row_and_its_columns() {
        for (name, w, h, draws) in [
            // One row needs 3 pitches; the rules need the page wider than 160 + 80.
            ("P Checklist", W, 239.0, false),
            ("P Checklist", W, 240.0, true),
            ("P Checklist", 240.0, H, false),
            ("P Checklist", 241.0, H, true),
            // A note rule and the summary rule need 140 + 2 x 70 + 350; the note area 420 + 70.
            ("P Cornell", W, 629.0, false),
            ("P Cornell", W, 630.0, true),
            ("P Cornell", 490.0, H, false),
            ("P Cornell", 491.0, H, true),
            // One rule under the heading: 280 + 70 + 70.
            ("P Lined heading", W, 419.0, false),
            ("P Lined heading", W, 420.0, true),
            // One rule: 3 x 78; room right of the margin rule: 226 + 78.
            ("P US Legal", W, 233.0, false),
            ("P US Legal", W, 234.0, true),
            ("P US Legal", 304.0, H, false),
            ("P US Legal", 305.0, H, true),
            // A row of the centred 44 grid at or below 440 (on a 440 page, its bottom edge).
            ("P Dots S bottom", W, 439.0, false),
            ("P Dots S bottom", W, 440.0, true),
            ("P Dots S bottom", 1.0, H, true),
            // One hour row: 336 + 96; room right of the time column: 144 + 96.
            ("P Day", W, 431.0, false),
            ("P Day", W, 432.0, true),
            ("P Day", 240.0, H, false),
            ("P Day", 241.0, H, true),
        ] {
            assert_eq!(
                !builtin_template(name, w, h).is_empty(),
                draws,
                "{name} {w} x {h}"
            );
        }
    }

    #[test]
    fn long_pages_continue_each_form_and_stop_whole_at_the_cap() {
        // Ten screens: each form goes on down the page and stays on it.
        for name in [
            "P Checklist",
            "P Cornell",
            "P Lined heading",
            "P US Legal",
            "P Dots S bottom",
            "P Day",
        ] {
            let one = builtin_template(name, W, H).len();
            let ten = shapes(name, W, 10.0 * H);
            assert!(ten.len() > 5 * one, "{name}: {} of {one}", ten.len());
            let on_page =
                |x: f64, y: f64| (0.0..=1404.0).contains(&x) && (0.0..=18720.0).contains(&y);
            assert!(
                ten.iter().all(|s| match *s {
                    L(x0, y0, x1, y1) | F(x0, y0, x1, y1) => on_page(x0, y0) && on_page(x1, y1),
                    B(x, y, w, h) => on_page(x, y) && on_page(x + w, y + h),
                    D(cx, cy) => on_page(cx, cy),
                }),
                "{name}"
            );
        }
        // Two primitives a row: 50,000 checklist rows (h = 50,002 x 80) are the cap, one more is
        // nothing; 49,999 hour rows and their 2 structure lines are the cap, one more is nothing.
        assert_eq!(
            builtin_template("P Checklist", W, 4_000_160.0).len(),
            100_000
        );
        assert!(builtin_template("P Checklist", W, 4_000_240.0).is_empty());
        assert_eq!(builtin_template("P Day", W, 4_800_240.0).len(), 100_000);
        assert!(builtin_template("P Day", W, 4_800_336.0).is_empty());
        // A hundred screens of small dots below the band: 32 x 4245 dots, over the cap.
        assert!(builtin_template("P Dots S bottom", W, 100.0 * H).is_empty());
    }
}
