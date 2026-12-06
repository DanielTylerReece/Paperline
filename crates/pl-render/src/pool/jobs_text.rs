// SPDX-License-Identifier: AGPL-3.0-or-later
//! MuPDF text page → `PageText`, search quads and links, converted to page units. Stubs by Task
//! C2b; filled by Task C4. Runs on a pool worker: every MuPDF object here is the worker's own.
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

use mupdf::text_page::SearchHitResponse;
use mupdf::{TextBlockType, TextPageFlags};

use crate::error::RenderError;
use crate::geom::{Rect, UNITS_PER_PT};
use crate::text::{CharBox, LineSpan, LinkTarget, PageLink, PageText, Quad};

/// The most characters one page's text keeps: 262,144 (10 MiB of `CharBox`es), some 25 times a
/// dense real page. A hostile page past it keeps its first characters in reading order; the rest
/// cannot be selected or copied (a warning logs the counts). This bounds what is kept, not the
/// extraction: MuPDF has built the whole text page by then, and the rest is only counted.
const MAX_PAGE_CHARS: usize = 1 << 18;
/// The most links one page keeps; later ones are left out (a warning logs the count). Like
/// [`MAX_PAGE_CHARS`] it bounds what is kept: MuPDF has loaded (and mupdf-rs resolves, one by
/// one) every link of the page, and the rest are only counted.
const MAX_PAGE_LINKS: usize = 4096;
/// The longest URI a link keeps, in bytes. Longer ones are dropped: a browser would refuse most
/// of them, and the page's links stay in memory while it shows.
const MAX_URI_BYTES: usize = 16 * 1024;
/// The most quads one search keeps per page (MuPDF's own cap; a hit across a line break has one
/// per line). Whole hits only: see [`Hits`].
const MAX_SEARCH_QUADS: usize = 512;
/// Structured-text options of text and search: MuPDF's only flag here is `CLIP`, which leaves out
/// characters entirely outside the current clip (and so outside the page box), as MuPDF's own
/// option parser does by default. Without it, text outside the crop box or under a clip path
/// could be hit, copied and found though the page never shows it.
const STEXT_FLAGS: TextPageFlags = TextPageFlags::CLIP;
/// A dropped link's scheme is logged at most this many characters long.
const SCHEME_LOG_CHARS: usize = 16;
/// Distinct dropped schemes logged per page; the rest are only counted.
const SCHEMES_LOGGED: usize = 8;

/// fz page space → page units on one page (research note R3 §2.7): with the page bounds `b` in
/// points and `W = (b.x1 − b.x0) × UNITS_PER_PT`, `x_u = (x − b.x0) × UNITS_PER_PT − W / 2` and
/// `y_u = (y − b.y0) × UNITS_PER_PT`. `PageGeometry` maps the other way.
#[derive(Clone, Copy)]
struct Units {
    x0: f32,
    y0: f32,
    half_w: f32,
}

impl Units {
    fn new(b: mupdf::Rect) -> Units {
        Units {
            x0: b.x0,
            y0: b.y0,
            half_w: (b.x1 - b.x0) * UNITS_PER_PT / 2.0,
        }
    }

    fn point(&self, p: &mupdf::Point) -> (f32, f32) {
        (
            (p.x - self.x0) * UNITS_PER_PT - self.half_w,
            (p.y - self.y0) * UNITS_PER_PT,
        )
    }

    /// The quad in page units, or `None` when a coordinate is not finite.
    fn quad(&self, q: &mupdf::Quad) -> Option<Quad> {
        let (a, b) = self.point(&q.ul);
        let (c, d) = self.point(&q.ur);
        let (e, f) = self.point(&q.ll);
        let (g, h) = self.point(&q.lr);
        let p = [a, b, c, d, e, f, g, h];
        p.iter().all(|v| v.is_finite()).then_some(Quad { p })
    }

    /// The rectangle in page units, or `None` when it is not finite.
    fn rect(&self, r: &mupdf::Rect) -> Option<Rect> {
        let (x, y) = self.point(&mupdf::Point::new(r.x0, r.y0));
        let rect = Rect {
            x,
            y,
            w: (r.x1 - r.x0) * UNITS_PER_PT,
            h: (r.y1 - r.y0) * UNITS_PER_PT,
        };
        [rect.x, rect.y, rect.w, rect.h]
            .iter()
            .all(|v| v.is_finite())
            .then_some(rect)
    }
}

/// Structured text of a page's display list. `bounds` is the page's fz page-space rectangle.
/// Characters the page does not show ([`STEXT_FLAGS`]) or without a finite position are left out
/// (debug log, counts only); a page past [`MAX_PAGE_CHARS`] keeps its first characters.
pub(crate) fn text(
    list: &mupdf::DisplayList,
    bounds: mupdf::Rect,
) -> Result<PageText, RenderError> {
    let units = Units::new(bounds);
    let page = list.to_text_page(STEXT_FLAGS)?;
    let lines = page
        .blocks()
        .filter(|b| b.r#type() == TextBlockType::Text)
        .flat_map(|b| b.lines())
        .map(|line| {
            line.chars()
                .map(move |c| (c.char().unwrap_or('\u{FFFD}'), units.quad(&c.quad())))
        });
    let (text, unplaced, over) = collect_text(lines, MAX_PAGE_CHARS);
    if unplaced > 0 {
        tracing::debug!(
            unplaced,
            "pdf text characters without a finite position left out"
        );
    }
    if over > 0 {
        tracing::warn!(
            kept = MAX_PAGE_CHARS,
            left_out = over,
            "page text over its character budget; the rest cannot be selected"
        );
    }
    Ok(text)
}

/// Builds a `PageText` from lines of `(character, quad)`. A character without a quad is left out
/// (counted first), and so is every character past `limit` (counted second); a line left with no
/// characters is dropped, so line numbers stay dense. Each line is measured once here.
fn collect_text<L, C>(lines: L, limit: usize) -> (PageText, usize, usize)
where
    L: IntoIterator<Item = C>,
    C: IntoIterator<Item = (char, Option<Quad>)>,
{
    let mut chars: Vec<CharBox> = Vec::new();
    let mut spans: Vec<LineSpan> = Vec::new();
    let (mut unplaced, mut over) = (0_usize, 0_usize);
    for line in lines {
        let (Ok(line_no), Ok(first)) = (u32::try_from(spans.len()), u32::try_from(chars.len()))
        else {
            break;
        };
        for (ch, quad) in line {
            match quad {
                None => unplaced += 1,
                Some(_) if chars.len() >= limit => over += 1,
                Some(quad) => chars.push(CharBox {
                    quad,
                    ch,
                    line: line_no,
                }),
            }
        }
        match u32::try_from(chars.len()) {
            Ok(end) if end > first => spans.push(LineSpan::measure(first, end, &chars)),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    (
        PageText {
            chars,
            lines: spans,
        },
        unplaced,
        over,
    )
}

/// Every hit of `needle` (case-insensitive, MuPDF's matcher) as page-unit quads, whole hits in
/// reading order up to [`MAX_SEARCH_QUADS`] quads, and whether hits were left out (logged at debug,
/// counts only); over the same structured text as [`text`] (`DisplayList::search` builds
/// its own without [`STEXT_FLAGS`], so it would find text the page does not show). An empty
/// needle, or one with a NUL character (MuPDF takes a C string, so it can match nothing), finds
/// nothing.
pub(crate) fn search(
    list: &mupdf::DisplayList,
    bounds: mupdf::Rect,
    needle: &str,
) -> Result<(Vec<Quad>, bool), RenderError> {
    if needle.is_empty() || needle.contains('\0') {
        return Ok((Vec::new(), false));
    }
    let units = Units::new(bounds);
    let page = list.to_text_page(STEXT_FLAGS)?;
    let mut hits = Hits::new(MAX_SEARCH_QUADS);
    page.search_cb(needle, &mut hits, |hits: &mut Hits, hit| {
        hits.add(hit.iter().filter_map(|q| units.quad(q)));
        // MuPDF 1.27.2 does not read this answer (`fz_match_stext_page_cb` in stext-search.c), so
        // the whole page is always searched; `Hits` only counts what does not fit.
        SearchHitResponse::ContinueSearch
    })?;
    if hits.left_out > 0 {
        tracing::debug!(
            kept_quads = hits.quads.len(),
            left_out = hits.left_out,
            "search hits past the per-page cap left out"
        );
    }
    Ok((hits.quads, hits.left_out > 0))
}

/// The hits of one search: whole hits in MuPDF's reading order until the next one would pass
/// `cap` quads. That hit and every later one are only counted, so the kept hits stay a prefix
/// and no multi-quad hit is ever cut in half.
struct Hits {
    quads: Vec<Quad>,
    /// Hits left out.
    left_out: u32,
    /// A hit did not fit; every later one is left out too.
    full: bool,
    cap: usize,
}

impl Hits {
    fn new(cap: usize) -> Hits {
        Hits {
            quads: Vec::new(),
            left_out: 0,
            full: false,
            cap,
        }
    }

    /// Adds one hit's quads (those with finite coordinates), or counts the hit as left out.
    fn add(&mut self, hit: impl Iterator<Item = Quad>) {
        if !self.full {
            let start = self.quads.len();
            self.quads.extend(hit);
            if self.quads.len() <= self.cap {
                return;
            }
            self.quads.truncate(start);
            self.full = true;
        }
        self.left_out = self.left_out.saturating_add(1);
    }
}

/// The links of page `page` of `doc`, rectangles in page units (spec §12.1, untrusted input): a
/// link to a page keeps that page if the document has it; a URI link only if its scheme is
/// `http`, `https` or `mailto` (any letter case) and every byte of the URI is printable ASCII
/// (0x21-0x7E, RFC 3986: anything else must be percent-encoded) and it is at most
/// [`MAX_URI_BYTES`] long. That rules out spaces, C0 and C1 controls, line and paragraph
/// separators and bidi embeddings, overrides and isolates, which could reshape or spoof a hover
/// preview of the target. Every other link is dropped and logged by its scheme alone.
pub(crate) fn links(
    doc: &mupdf::Document,
    page: &mupdf::Page,
    bounds: mupdf::Rect,
) -> Result<Vec<PageLink>, RenderError> {
    let pages = u32::try_from(doc.page_count()?).unwrap_or(0);
    let units = Units::new(bounds);
    let found = page.links()?.map(|l| RawLink {
        rect: units.rect(&l.bounds),
        page: l.dest.map(|d| d.loc.page_number),
        uri: l.uri,
    });
    let (links, dropped) = filter_links(found, pages, MAX_PAGE_LINKS);
    dropped.log();
    Ok(links)
}

/// A link as MuPDF reports it, rectangle already in page units (`None`: not finite).
struct RawLink {
    rect: Option<Rect>,
    page: Option<u32>,
    uri: String,
}

/// Why a link was dropped.
#[derive(Debug, PartialEq)]
enum Dropped {
    /// A URI scheme other than `http`, `https` and `mailto` (lowercased, at most
    /// [`SCHEME_LOG_CHARS`] characters).
    Scheme(String),
    /// An allowed scheme, but the URI holds a byte outside printable ASCII or is too long.
    BadUri,
    /// Neither a page nor a URI with a scheme (an internal link MuPDF could not resolve).
    NoTarget,
    /// A page the document does not have.
    NoSuchPage,
}

/// What [`filter_links`] left out, for one log summary per page.
#[derive(Debug, Default, PartialEq)]
struct DropLog {
    /// Up to [`SCHEMES_LOGGED`] distinct dropped schemes with their counts.
    schemes: Vec<(String, u32)>,
    /// Dropped links whose scheme was not among those.
    other_schemes: u32,
    /// Links with an allowed scheme but a URI with bytes outside printable ASCII or past the
    /// length limit.
    bad_uris: u32,
    /// Links with no target, to a page outside the document, or with a rectangle that is not
    /// finite.
    no_target: u32,
    /// Links past [`MAX_PAGE_LINKS`].
    over: u32,
}

impl DropLog {
    fn note(&mut self, why: Dropped) {
        match why {
            Dropped::Scheme(s) => {
                if let Some(entry) = self.schemes.iter_mut().find(|(k, _)| *k == s) {
                    entry.1 = entry.1.saturating_add(1);
                } else if self.schemes.len() < SCHEMES_LOGGED {
                    self.schemes.push((s, 1));
                } else {
                    self.other_schemes = self.other_schemes.saturating_add(1);
                }
            }
            Dropped::BadUri => self.bad_uris = self.bad_uris.saturating_add(1),
            Dropped::NoTarget | Dropped::NoSuchPage => {
                self.no_target = self.no_target.saturating_add(1);
            }
        }
    }

    /// Logs the summary: schemes and counts only, never a URI.
    fn log(&self) {
        for (scheme, count) in &self.schemes {
            tracing::info!(scheme = scheme.as_str(), count, "pdf link dropped");
        }
        if self.other_schemes > 0 {
            tracing::info!(
                count = self.other_schemes,
                "pdf links with other schemes dropped"
            );
        }
        if self.bad_uris > 0 {
            tracing::info!(
                count = self.bad_uris,
                "pdf web or mail links with characters outside printable ASCII or over the length limit dropped"
            );
        }
        if self.no_target > 0 {
            tracing::debug!(
                count = self.no_target,
                "pdf links without a usable target dropped"
            );
        }
        if self.over > 0 {
            tracing::warn!(
                kept = MAX_PAGE_LINKS,
                left_out = self.over,
                "page links over the per-page limit left out"
            );
        }
    }
}

/// Applies the link policy of [`links`] to every link found, keeping at most `limit`.
fn filter_links(
    found: impl IntoIterator<Item = RawLink>,
    pages: u32,
    limit: usize,
) -> (Vec<PageLink>, DropLog) {
    let mut kept = Vec::new();
    let mut log = DropLog::default();
    for link in found {
        let Some(rect) = link.rect else {
            log.note(Dropped::NoTarget);
            continue;
        };
        match target(link.page, link.uri, pages) {
            Ok(_) if kept.len() >= limit => log.over = log.over.saturating_add(1),
            Ok(target) => kept.push(PageLink { rect, target }),
            Err(why) => log.note(why),
        }
    }
    (kept, log)
}

/// The target of a link to `page` (MuPDF's resolved destination) or to `uri`.
fn target(page: Option<u32>, uri: String, pages: u32) -> Result<LinkTarget, Dropped> {
    if let Some(n) = page {
        return if n < pages {
            Ok(LinkTarget::Page(n))
        } else {
            Err(Dropped::NoSuchPage)
        };
    }
    let Some(scheme) = scheme(&uri) else {
        return Err(Dropped::NoTarget);
    };
    let lower = scheme.to_ascii_lowercase();
    if !matches!(lower.as_str(), "http" | "https" | "mailto") {
        return Err(Dropped::Scheme(
            lower.chars().take(SCHEME_LOG_CHARS).collect(),
        ));
    }
    if uri.len() > MAX_URI_BYTES || !uri.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Dropped::BadUri);
    }
    Ok(LinkTarget::Uri(uri))
}

/// The scheme of `uri` (RFC 3986 §3.1: a letter, then letters, digits, `+`, `-` or `.`, ending at
/// the first `:`), or `None` when it has none.
fn scheme(uri: &str) -> Option<&str> {
    let (scheme, _) = uri.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(scheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32, y: f32) -> mupdf::Point {
        mupdf::Point::new(x, y)
    }

    #[test]
    fn page_units_put_x_zero_at_the_page_centre_and_y_zero_at_its_top() {
        let u = Units::new(mupdf::Rect::new(0.0, 0.0, 612.0, 792.0));
        assert_eq!(u.point(&point(0.0, 0.0)), (-960.5, 0.0));
        assert_eq!(u.point(&point(306.0, 72.0)), (0.0, 226.0));
        assert_eq!(u.point(&point(612.0, 792.0)), (960.5, 2486.0));
        // Bounds that do not start at the origin are moved there first.
        let shifted = Units::new(mupdf::Rect::new(10.0, 20.0, 622.0, 812.0));
        assert_eq!(shifted.point(&point(10.0, 20.0)), (-960.5, 0.0));
        let r = shifted
            .rect(&mupdf::Rect::new(82.0, 182.0, 310.0, 212.0))
            .unwrap();
        assert_eq!(
            (r.x, r.y),
            (72.0 * UNITS_PER_PT - 960.5, 162.0 * UNITS_PER_PT)
        );
        assert!(
            (r.w - 228.0 * UNITS_PER_PT).abs() < 1e-3 && (r.h - 30.0 * UNITS_PER_PT).abs() < 1e-3
        );
        // Coordinates that are not finite give no quad and no rectangle.
        let q = mupdf::Quad::new(
            point(f32::NAN, 0.0),
            point(1.0, 0.0),
            point(0.0, 1.0),
            point(1.0, 1.0),
        );
        assert!(u.quad(&q).is_none());
        assert!(
            u.rect(&mupdf::Rect::new(0.0, 0.0, f32::INFINITY, 1.0))
                .is_none()
        );
    }

    fn q(x: f32) -> Option<Quad> {
        Some(Quad {
            p: [x, 0.0, x + 1.0, 0.0, x, 1.0, x + 1.0, 1.0],
        })
    }

    #[test]
    fn characters_without_a_position_or_past_the_budget_are_left_out() {
        let lines = vec![
            vec![('a', q(0.0)), ('?', None), ('b', q(1.0))],
            vec![('?', None)], // nothing placed: no line
            vec![('c', q(0.0)), ('d', q(1.0)), ('e', q(2.0))],
            vec![('f', q(0.0))], // past the budget: no line
        ];
        let (text, unplaced, over) = collect_text(lines, 3);
        let chars: String = text.chars.iter().map(|c| c.ch).collect();
        assert_eq!(chars, "abc");
        assert_eq!((unplaced, over), (2, 3));
        let spans: Vec<(u32, u32)> = text.lines.iter().map(|l| (l.first, l.end)).collect();
        assert_eq!(spans, vec![(0, 2), (2, 3)]);
        let line_of: Vec<u32> = text.chars.iter().map(|c| c.line).collect();
        assert_eq!(line_of, vec![0, 0, 1], "line numbers stay dense");
        assert_eq!(text.copy(0, 2), "ab\nc");
    }

    fn raw(page: Option<u32>, uri: &str) -> RawLink {
        RawLink {
            rect: Some(Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            }),
            page,
            uri: uri.to_owned(),
        }
    }

    #[test]
    fn only_web_and_mail_uris_and_pages_of_the_document_are_kept() {
        let ok = |page, uri: &str| target(page, uri.to_owned(), 3);
        assert_eq!(ok(Some(2), "#page=3"), Ok(LinkTarget::Page(2)));
        assert_eq!(ok(Some(3), "#page=4"), Err(Dropped::NoSuchPage));
        assert_eq!(ok(Some(u32::MAX), ""), Err(Dropped::NoSuchPage));
        for keep in [
            "http://example.invalid/",
            "https://example.invalid/a?b=c#d",
            "HTTPS://example.invalid/",
            "MailTo:someone@example.invalid",
        ] {
            assert_eq!(
                ok(None, keep),
                Ok(LinkTarget::Uri(keep.to_owned())),
                "{keep}"
            );
        }
        for (uri, scheme) in [
            ("javascript:alert(1)", "javascript"),
            ("file:///etc/hostname", "file"),
            ("JavaScript:x", "javascript"),
            ("data:text/html,x", "data"),
            ("a-very-long-custom-scheme+v1.2:x", "a-very-long-cust"),
        ] {
            assert_eq!(
                ok(None, uri),
                Err(Dropped::Scheme(scheme.to_owned())),
                "{uri}"
            );
        }
        for uri in [
            "",
            "#page=9",
            "no scheme",
            ":x",
            "1http://x",
            " https://x",
            "ht tp://x",
            "https",
        ] {
            assert_eq!(ok(None, uri), Err(Dropped::NoTarget), "{uri:?}");
        }
        for uri in ["https://x/\n", "https://x/\u{7f}", "mailto:a\tb"] {
            assert_eq!(ok(None, uri), Err(Dropped::BadUri), "{uri:?}");
        }
        let long = format!("https://example.invalid/{}", "a".repeat(MAX_URI_BYTES));
        assert_eq!(ok(None, &long), Err(Dropped::BadUri));
        let longest = format!("https://example.invalid/{}", "a".repeat(MAX_URI_BYTES - 24));
        assert_eq!(longest.len(), MAX_URI_BYTES);
        assert!(ok(None, &longest).is_ok());
    }

    #[test]
    fn search_keeps_whole_hits_up_to_the_cap_and_counts_the_rest() {
        let hit = |n: usize| (0..n).map(|i| q(i as f32).unwrap());
        let mut hits = Hits::new(5);
        for n in [1, 2, 2, 2, 1, 1] {
            hits.add(hit(n));
        }
        assert_eq!(
            hits.quads.len(),
            5,
            "1 + 2 + 2; the next two-quad hit would pass 5"
        );
        assert_eq!(
            hits.left_out, 3,
            "that hit and every later one, so the kept hits stay a prefix in reading order"
        );
        let mut exact = Hits::new(4);
        exact.add(hit(2));
        exact.add(hit(2));
        assert_eq!(
            (exact.quads.len(), exact.left_out),
            (4, 0),
            "exactly at the cap"
        );
        let mut none = Hits::new(4);
        none.add(hit(0)); // a hit none of whose quads was finite
        assert_eq!((none.quads.len(), none.left_out), (0, 0));
    }

    #[test]
    fn a_kept_uri_is_printable_ascii_only() {
        let ok = |uri: &str| target(None, uri.to_owned(), 1);
        // Every printable ASCII character a URI may carry, percent-encoding included.
        for keep in [
            "http://example.invalid/a?b=c&d=%20#e",
            "https://user@example.invalid:8443/~!$'()*+,;=:@-._[]",
            "mailto:someone@example.invalid?subject=a%20b",
        ] {
            assert_eq!(ok(keep), Ok(LinkTarget::Uri(keep.to_owned())), "{keep}");
        }
        let classes: [(&str, &[char]); 6] = [
            ("C0 control", &['\n', '\t', '\0']),
            ("DEL", &['\u{7f}']),
            ("C1 control", &['\u{80}', '\u{85}', '\u{9b}', '\u{9f}']),
            ("line or paragraph separator", &['\u{2028}', '\u{2029}']),
            (
                "bidi embedding, override or isolate",
                &[
                    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
                    '\u{2067}', '\u{2068}', '\u{2069}',
                ],
            ),
            (
                "space or other non-ASCII",
                &[' ', '\u{a0}', 'é', '\u{feff}'],
            ),
        ];
        for (class, chars) in classes {
            for &c in chars {
                let uri = format!("https://example.invalid/{c}gpj.exe");
                assert_eq!(
                    ok(&uri),
                    Err(Dropped::BadUri),
                    "{class}: U+{:04X}",
                    c as u32
                );
            }
        }
    }

    #[test]
    fn links_past_the_limit_are_counted_and_drops_are_summarised_by_scheme() {
        let mut found = vec![
            raw(None, "javascript:a"),
            raw(Some(0), ""),
            raw(None, "https://example.invalid/1"),
            raw(None, "javascript:b"),
            RawLink {
                rect: None,
                ..raw(Some(0), "")
            },
            raw(None, "https://example.invalid/2"),
            raw(Some(1), ""),
            raw(Some(7), ""),
            raw(None, "#unresolved"),
            raw(None, "https://example.invalid/\r"),
        ];
        for i in 0..SCHEMES_LOGGED + 2 {
            found.push(raw(None, &format!("s{i}:x")));
        }
        let (kept, log) = filter_links(found, 2, 2);
        let targets: Vec<LinkTarget> = kept.into_iter().map(|l| l.target).collect();
        assert_eq!(
            targets,
            vec![
                LinkTarget::Page(0),
                LinkTarget::Uri("https://example.invalid/1".to_owned())
            ]
        );
        assert_eq!(log.over, 2, "the second https link and page 1");
        assert_eq!(log.schemes.len(), SCHEMES_LOGGED);
        assert_eq!(log.schemes[0], ("javascript".to_owned(), 2));
        assert_eq!(log.other_schemes, 3);
        assert_eq!(log.bad_uris, 1);
        assert_eq!(log.no_target, 3, "no rectangle, page 7, an unresolved name");
    }
}
