// SPDX-License-Identifier: AGPL-3.0-or-later
//! The §8.9 typed-text style table and paragraph descriptions for the Qt layout (Task E12).
//!
//! The tablet's style table (R5 §1.2) is forced in code: pixel sizes, line pitch, block margins,
//! indent and text width never come from font metrics. Decision #26 (2026-12-05): the bundled
//! fonts are the upstream static files, so spec §8.9's weights map to the nearest static instance
//! (Plex 440 → Text 450, 540 → Medium 500, 680 → Bold 700; Source Serif 4 `opsz` 20 → the static
//! Text-optical-size files). `app/src/textlayout.cpp` carries the same table for Qt; the test
//! `the_cpp_tables_match_this_file` keeps the two equal.
//!
//! [`block_of`] turns a page's [`TextView`] and its anchored ink groups into the [`Block`] the Qt
//! layout lays out (`TextLayoutEngine`, through `CanvasBackend::text_block` or E15's export queue).
//! Typed text is hostile input: a block holds at most [`MAX_TEXT_CHARS`] characters and
//! [`MAX_PARAGRAPHS`] paragraphs and [`MAX_RUNS`] stretches (the shaping work Qt does), looks up at
//! most [`MAX_ANCHORS`] anchor characters, and anchor lookup is `O((runs + anchors) log anchors)`.
use std::hash::{DefaultHasher, Hash, Hasher};

use pl_format::crdt::CrdtId;
use pl_format::rm::scene::{ParagraphStyle, TextView};
use pl_render::ink::{AnchoredGroup, InkMesh, InkVertex, PAGE_INK_BUDGET};
use pl_render::vector::FontFace;

/// A paragraph's style (spec §8.9). The discriminants are the `ParagraphDesc.style` codes the
/// C++ layout reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleCode {
    /// Title (`ParagraphStyle::Title`).
    Title = 0,
    /// Spec "Subheading" (`ParagraphStyle::Heading`, contract C1).
    Subheading = 1,
    /// Spec "Subheading 2" (`ParagraphStyle::Subheading`).
    Subheading2 = 2,
    /// Body text (`ParagraphStyle::Body` and `Other(_)`).
    Body = 3,
    /// A bullet list item (laid out as Body).
    Bullet = 4,
    /// A numbered list item (laid out as Body).
    Numbered = 5,
    /// A checkbox item (laid out as Body; checked adds strike-out).
    Checkbox = 6,
}

/// One row of the style table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// The style.
    pub code: StyleCode,
    /// The font family.
    pub family: &'static str,
    /// usWeightClass of the bundled static file Qt must pick for regular runs (decision #26).
    pub weight: u16,
    /// usWeightClass of the file for bold runs.
    pub bold_weight: u16,
    /// Font size, page units (pixels at 226 dpi).
    pub size_px: f32,
    /// Space above the paragraph's first line, page units.
    pub top_margin: f32,
    /// Distance between the tops of two lines of one paragraph, page units.
    pub pitch: f32,
}

/// The style table (spec §8.9, R5 §1.2, decision #26): Title, Subheading, Subheading 2, Body.
/// Lists and checkboxes use Body.
pub const STYLES: [Style; 4] = [
    Style {
        code: StyleCode::Title,
        family: "Source Serif 4",
        // Never 300: Source Serif 4 has a Light face, which a 300 request would pick.
        weight: 400,
        bold_weight: 700,
        size_px: 64.0,
        top_margin: 88.0,
        pitch: 75.50,
    },
    Style {
        code: StyleCode::Subheading,
        family: "Source Serif 4",
        weight: 400,
        bold_weight: 700,
        size_px: 46.0,
        top_margin: 56.0,
        pitch: 54.27,
    },
    Style {
        code: StyleCode::Subheading2,
        family: "IBM Plex Sans",
        // Spec wght 540 → the static Medium file (decision #26).
        weight: 500,
        // Plex's maximum; the tablet uses 800.
        bold_weight: 700,
        size_px: 36.0,
        top_margin: 40.0,
        pitch: 42.47,
    },
    Style {
        code: StyleCode::Body,
        family: "IBM Plex Sans",
        // Spec wght 440 → the static Text file; bold 680 → Bold (decision #26).
        weight: 450,
        bold_weight: 700,
        size_px: 32.0,
        top_margin: 24.0,
        pitch: 45.30,
    },
];

/// Indent, page units. A list item at `level` is indented `INDENT × (level + 1)`. (A tab is not a
/// 48-px stop: it is laid out as pl-render's export draws it, as the face's `.notdef` glyph with
/// that glyph's advance, since no bundled face maps U+0009; controller ruling, E12 review I3.)
pub const INDENT: f32 = 48.0;
/// Text width when the file stores none (or one that is not a positive finite number).
pub const DEFAULT_WIDTH: f32 = 936.0;
/// The narrowest text block laid out, page units (a narrower stored width is held to this, so a
/// tiny width cannot make a line per character).
pub const MIN_WIDTH: f32 = 2.0 * INDENT;
/// The widest text block laid out, page units (a wider stored width is held to this, so Qt's
/// fixed-point layout never overflows; a reMarkable page is 1,404 wide).
pub const MAX_WIDTH: f32 = 65_536.0;
/// The farthest a text origin may sit from the page's origin, page units (pl-render's coordinate
/// limit; a non-finite origin becomes 0).
pub const MAX_COORD: f32 = 1.0e6;
/// The most characters one page's block lays out, a paragraph break counting as one (the same
/// bound as a PDF page's text, C4). The rest is left out ([`Block::truncated`]).
pub const MAX_TEXT_CHARS: usize = 262_144;
/// The most paragraphs one page's block lays out: each costs the GUI thread a `QTextLayout` (and a
/// marker's for a list item), so the bound is far below what the character budget alone allows
/// (E12 review I2). The rest is left out ([`Block::truncated`]).
pub const MAX_PARAGRAPHS: usize = 4_096;
/// The most stretches one page's block lays out: a run costs one per maximal stretch of characters
/// of one stretch class ([`SCRIPTS`]), and one per character outside the table. Qt shapes a
/// paragraph item by item, splitting items at every change of script or bidi level, and font run
/// by font run inside an item, so a paragraph that alternates such characters costs one shaping
/// call per character (review R3-M2); the classes change wherever Qt can split one character from
/// the next. Qt also searches the fallback fonts for each character its font lacks, all of them
/// for one no installed font maps, so a character outside the table costs a stretch every time it
/// occurs (G38). A tab stretch is also a `QTextLayout::FormatRange` of its own (`TextLayoutEngine`
/// draws tabs without font fallback). The text past the limit is left out ([`Block::truncated`]).
/// Measured per layout on the GUI thread of the build host (G38, Debug, two cores, load 1-5): R3's
/// alternating rows up to 0.2 s at their cut; G27's hostile rows (ZWJ emoji, bidi isolates,
/// plane-2 Han), any one character outside the stretch table repeated, and Hangul without spaces
/// up to 0.7 s (plane-2 Han); E12 accepted about 1.5 s. Accepted residual, not charged (G38): a
/// script of the table whose font comes far down Qt's fallback list costs Qt that search for each
/// character, uncut (a run of one such letter repeated as well, being one stretch), so the cost
/// grows with the fallback families the host lists before the script's font. On the build host
/// (981 fonts, load 1-5): Mandaic 0.66-0.76 s, Samaritan 1.09-1.34 s, Tibetan 1.25-1.32 s; a script
/// no installed font maps up to 2.6 s, as plane-2 Han cost uncut.
pub const MAX_RUNS: usize = 65_536;
/// The most lines the Qt layout makes for one block (`TextLayoutEngine`; the C++ copy is pinned).
/// Lines past it are not laid out and the engine reports itself truncated.
pub const MAX_LINES: usize = 16_384;
/// The most anchored groups whose character one block looks up. Groups past it get
/// [`ANCHOR_UNRESOLVED`] requests: placed at `(origin_x, 0)` on screen and in export alike.
pub const MAX_ANCHORS: usize = 65_536;
/// The most anchor requests one block holds, one per anchored group: more groups than pl-render's
/// tessellation can make, since every group holds at least one mesh and every mesh charges at
/// least its `InkMesh` header and one 32-byte vertex against `PAGE_INK_BUDGET`
/// (`pl_render::ink::tessellate_page`), so a real page never reaches it. A group past it (only a
/// hand-made `PageInk` could have one) gets no request: drawn without an offset on screen, at
/// pl-render's own fallback in export, and logged.
pub const MAX_ANCHOR_REQUESTS: usize = (PAGE_INK_BUDGET
    / (std::mem::size_of::<InkMesh>() + std::mem::size_of::<InkVertex>()) as u64)
    as usize;
/// [`AnchorRequest::paragraph`] of a group whose anchor character is not in the laid-out text (a
/// sentinel, a deleted character, or text past the limits): the layout places it at
/// `(origin_x, 0)`, C10a's fallback, and export keeps that fallback (nothing is stored for it).
pub const ANCHOR_NOT_FOUND: u32 = u32::MAX;
/// [`AnchorRequest::paragraph`] of a group past [`MAX_ANCHORS`], whose character was not looked up:
/// the layout places it at `(origin_x, 0)` and `set_text_lines` stores that position, so export
/// draws it there too (pl-render's own fallback could otherwise borrow another group's line).
pub const ANCHOR_UNRESOLVED: u32 = u32::MAX - 1;

/// A paragraph's style, list level and checkbox state.
pub fn style_of(p: &ParagraphStyle) -> (StyleCode, u8, bool) {
    match *p {
        ParagraphStyle::Title => (StyleCode::Title, 0, false),
        ParagraphStyle::Heading => (StyleCode::Subheading, 0, false),
        ParagraphStyle::Subheading => (StyleCode::Subheading2, 0, false),
        ParagraphStyle::Body | ParagraphStyle::Other(_) => (StyleCode::Body, 0, false),
        ParagraphStyle::Bullet { level } => (StyleCode::Bullet, level, false),
        ParagraphStyle::Numbered { level } => (StyleCode::Numbered, level, false),
        ParagraphStyle::Checkbox { level, checked } => (StyleCode::Checkbox, level, checked),
    }
}

/// The table row of `code` (lists and checkboxes: Body's).
pub fn style(code: StyleCode) -> &'static Style {
    match code {
        StyleCode::Title => &STYLES[0],
        StyleCode::Subheading => &STYLES[1],
        StyleCode::Subheading2 => &STYLES[2],
        StyleCode::Body | StyleCode::Bullet | StyleCode::Numbered | StyleCode::Checkbox => {
            &STYLES[3]
        }
    }
}

/// The faces in their code order (the [`FontFace`] declaration order).
const FACES: [FontFace; 10] = [
    FontFace::PlexRegular,
    FontFace::PlexBold,
    FontFace::PlexItalic,
    FontFace::PlexBoldItalic,
    FontFace::PlexMedium,
    FontFace::PlexMediumItalic,
    FontFace::SerifRegular,
    FontFace::SerifBold,
    FontFace::SerifItalic,
    FontFace::SerifBoldItalic,
];

/// The face code of a run (`TextLineDesc.face`): the [`FontFace`] declaration order, which
/// `face_of` reads back.
pub fn face_code(code: StyleCode, bold: bool, italic: bool) -> u8 {
    let face = match (code, bold, italic) {
        (StyleCode::Title | StyleCode::Subheading, false, false) => FontFace::SerifRegular,
        (StyleCode::Title | StyleCode::Subheading, true, false) => FontFace::SerifBold,
        (StyleCode::Title | StyleCode::Subheading, false, true) => FontFace::SerifItalic,
        (StyleCode::Title | StyleCode::Subheading, true, true) => FontFace::SerifBoldItalic,
        (StyleCode::Subheading2, false, false) => FontFace::PlexMedium,
        (StyleCode::Subheading2, false, true) => FontFace::PlexMediumItalic,
        (_, false, false) => FontFace::PlexRegular,
        (_, false, true) => FontFace::PlexItalic,
        (_, true, false) => FontFace::PlexBold,
        (_, true, true) => FontFace::PlexBoldItalic,
    };
    FACES
        .iter()
        .position(|f| *f == face)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(0)
}

/// The face of a face code; a code no style produces is `PlexRegular`.
pub fn face_of(code: u8) -> FontFace {
    FACES
        .get(usize::from(code))
        .copied()
        .unwrap_or(FontFace::PlexRegular)
}

/// A page's typed text as the Qt layout takes it. No `Debug`: it carries the user's text.
#[derive(Clone, PartialEq)]
pub struct Block {
    /// Text origin x, page units (x from the page's centre).
    pub x: f32,
    /// Text origin y, page units (from the page's top).
    pub y: f32,
    /// Text width, page units.
    pub width: f32,
    /// Hash of the text, its formatting, the paragraph styles and the width (not the origin or the
    /// anchors): a layout with the same hash breaks the same lines.
    pub content_hash: u64,
    /// The paragraphs in reading order.
    pub paragraphs: Vec<ParagraphBlock>,
    /// One request per anchored group, in group order, at most [`MAX_ANCHOR_REQUESTS`] (groups past
    /// [`MAX_ANCHORS`] are [`ANCHOR_UNRESOLVED`]).
    pub anchors: Vec<AnchorRequest>,
    /// Text past [`MAX_TEXT_CHARS`], [`MAX_PARAGRAPHS`] or [`MAX_RUNS`] was left out: the page is
    /// shown in part (`pagePartial`).
    pub truncated: bool,
}

/// One paragraph of a [`Block`]. No `Debug`: it carries the user's text.
#[derive(Clone, PartialEq)]
pub struct ParagraphBlock {
    /// Its style.
    pub code: StyleCode,
    /// List level (0 for paragraphs that are not list items).
    pub level: u8,
    /// A checked checkbox.
    pub checked: bool,
    /// Its runs: text, bold, italic.
    pub runs: Vec<(String, bool, bool)>,
}

/// Where an anchored group's character is: the Qt layout answers with the top of its line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorRequest {
    /// Index of the group in the page's `PageInk::anchored` (`InkMeshRef.anchor_group`).
    pub group: u32,
    /// Paragraph index, or [`ANCHOR_NOT_FOUND`] / [`ANCHOR_UNRESOLVED`].
    pub paragraph: u32,
    /// Character offset inside the paragraph (Unicode scalar values, as `TextHit` counts).
    pub offset: u32,
    /// The anchor character.
    pub char_id: CrdtId,
    /// The group's stored x origin (`AnchoredGroup::origin_x`): the anchor's x.
    pub origin_x: f32,
}

/// One run of the laid-out text: ids `first.counter ..` (`chars` of them, author `first.author`)
/// are characters `offset ..` of paragraph `paragraph`. A paragraph's starting `\n` is a span of
/// one at offset 0.
#[derive(Clone, Copy)]
struct Span {
    first: CrdtId,
    chars: u64,
    paragraph: u32,
    offset: u32,
}

impl Span {
    /// The character offset of `id` in its paragraph, if this span holds it.
    fn offset_of(&self, id: CrdtId) -> Option<u32> {
        if id.author != self.first.author || id.counter < self.first.counter {
            return None;
        }
        let k = id.counter - self.first.counter;
        if k >= self.chars {
            return None;
        }
        u32::try_from(k)
            .ok()
            .and_then(|k| self.offset.checked_add(k))
    }
}

/// A kept run: its text (cut at the limit), bold, italic.
type KeptRun<'a> = (&'a str, bool, bool);

/// The text `block_of` lays out, within [`MAX_TEXT_CHARS`]: each kept paragraph with its kept runs
/// (the last cut at the limit), and every span of characters in reading order.
struct Kept<'a> {
    paragraphs: Vec<(ParagraphStyle, Vec<KeptRun<'a>>)>,
    spans: Vec<Span>,
    truncated: bool,
}

fn kept<'a>(text: &'a TextView<'_>) -> Kept<'a> {
    let mut out = Kept {
        paragraphs: Vec::new(),
        spans: Vec::new(),
        truncated: false,
    };
    let mut budget = MAX_TEXT_CHARS;
    let mut runs_left = MAX_RUNS;
    'paragraphs: for (i, p) in text.paragraphs.iter().enumerate() {
        if i >= MAX_PARAGRAPHS {
            out.truncated = true;
            break;
        }
        if i > 0 {
            // The `\n` that starts the paragraph.
            if budget == 0 {
                out.truncated = true;
                break;
            }
            budget -= 1;
        }
        let Ok(paragraph) = u32::try_from(i) else {
            out.truncated = true;
            break;
        };
        if !p.start_id.is_null() && !p.start_id.is_sentinel() {
            out.spans.push(Span {
                first: p.start_id,
                chars: 1,
                paragraph,
                offset: 0,
            });
        }
        // Sized by the limit, never by the parsed count alone (review R2-M2).
        let mut runs = Vec::with_capacity(p.runs.len().min(runs_left));
        let mut offset: u32 = 0;
        for run in &p.runs {
            let full = run.text();
            // The stretches the run costs in Qt count against MAX_RUNS (reviews R2-I1, R3-M2).
            let (bytes, chars, stretches) = fit(full, budget, runs_left);
            runs_left -= stretches;
            let cut = full.get(..bytes).unwrap_or("");
            if !cut.is_empty() {
                runs.push((cut, run.bold(), run.italic()));
                out.spans.push(Span {
                    first: run.first_id(),
                    chars: u64::try_from(chars).unwrap_or(u64::MAX),
                    paragraph,
                    offset,
                });
            }
            budget -= chars;
            offset = offset.saturating_add(u32::try_from(chars).unwrap_or(u32::MAX));
            if cut.len() < full.len() {
                out.truncated = true;
                out.paragraphs.push((p.style, runs));
                break 'paragraphs;
            }
        }
        out.paragraphs.push((p.style, runs));
    }
    out
}

/// How much of a run's `text` fits in at most `chars_left` characters and `stretches_left`
/// stretches ([`MAX_RUNS`]), in one pass: `(bytes, characters, stretches)`.
fn fit(text: &str, chars_left: usize, stretches_left: usize) -> (usize, usize, usize) {
    let mut chars = 0;
    let mut stretches = 0;
    let mut current = None;
    for (byte, c) in text.char_indices() {
        if chars == chars_left {
            return (byte, chars, stretches);
        }
        if opens(&mut current, c) {
            if stretches == stretches_left {
                return (byte, chars, stretches);
            }
            stretches += 1;
        }
        chars += 1;
    }
    (text.len(), chars, stretches)
}

/// Stretch class of a character the bundled faces map and Qt never splits from its neighbours:
/// spaces, punctuation, symbols, combining marks (scripts Common and Inherited), and the controls
/// `TextLayoutEngine` lays out as spaces.
const NEUTRAL: u32 = 0;
/// Stretch class of a digit the bundled faces map. Qt gives digits a bidi level of their own after
/// right-to-left text, so they never join a neutral stretch or the letters around them.
const DIGIT: u32 = 1;
/// Stretch class of a tab (U+0009, or U+E000, laid out the same; never in [`SCRIPTS`]).
const TAB: u32 = 2;
/// Stretch class of the Latin letters the bundled faces map; Greek 4 and Cyrillic 5 follow.
const LATIN: u32 = 3;
/// The last class of letters the bundled faces map: a neutral stretch joins a stretch of these.
const LAST_COVERED: u32 = 5;
/// A character outside [`SCRIPTS`] is a stretch class of its own: `EACH | code point`. It opens a
/// stretch every time, even after itself (G38).
const EACH: u32 = 1 << 24;

/// Stretch classes, `(first, last, class)`: sorted, not overlapping (`TextLayoutEngine` carries the
/// same table; `the_cpp_tables_match_this_file` keeps them equal). Classes 0-5 are the characters
/// every bundled face maps (`fc-query` over `assets/fonts`, checked against the faces by
/// `tst_textlayout`), so Qt shapes them with the paragraph's own font; 6 and up are Unicode blocks
/// of the BMP the faces do not map, one script and one fallback font each (Arabic digits and number
/// signs, of another bidi class, apart from Arabic letters). Every other character (the faces'
/// gaps, symbols, emoji, bidi controls, rare scripts, every astral code point) is a class of its
/// own, which costs a stretch every time ([`EACH`]). Classes are coarse on purpose: a stretch never
/// holds two characters Qt shapes apart one by one, and extra stretches only cut hostile text
/// sooner.
#[rustfmt::skip]
const SCRIPTS: [(u32, u32, u32); 193] = [
    (0x0000, 0x002F, 0), // neutral
    (0x0030, 0x0039, 1), // digit
    (0x003A, 0x0040, 0), // neutral
    (0x0041, 0x005A, 3), // Latin
    (0x005B, 0x0060, 0), // neutral
    (0x0061, 0x007A, 3), // Latin
    (0x007B, 0x007F, 0), // neutral
    (0x0085, 0x0085, 0), // neutral
    (0x00A0, 0x00A9, 0), // neutral
    (0x00AA, 0x00AA, 3), // Latin
    (0x00AB, 0x00B1, 0), // neutral
    (0x00B2, 0x00B3, 1), // digit
    (0x00B4, 0x00B8, 0), // neutral
    (0x00B9, 0x00B9, 1), // digit
    (0x00BA, 0x00BA, 3), // Latin
    (0x00BB, 0x00BF, 0), // neutral
    (0x00C0, 0x00D6, 3), // Latin
    (0x00D7, 0x00D7, 0), // neutral
    (0x00D8, 0x00F6, 3), // Latin
    (0x00F7, 0x00F7, 0), // neutral
    (0x00F8, 0x012B, 3), // Latin
    (0x012E, 0x0131, 3), // Latin
    (0x0134, 0x0165, 3), // Latin
    (0x0168, 0x017F, 3), // Latin
    (0x018F, 0x018F, 3), // Latin
    (0x0192, 0x0192, 3), // Latin
    (0x01A0, 0x01A1, 3), // Latin
    (0x01AF, 0x01B0, 3), // Latin
    (0x01CD, 0x01DC, 3), // Latin
    (0x0218, 0x021B, 3), // Latin
    (0x0237, 0x0237, 3), // Latin
    (0x0259, 0x0259, 3), // Latin
    (0x02BB, 0x02BC, 0), // neutral
    (0x02C6, 0x02C7, 0), // neutral
    (0x02D8, 0x02DD, 0), // neutral
    (0x0300, 0x0304, 0), // neutral
    (0x0306, 0x030C, 0), // neutral
    (0x031B, 0x031B, 0), // neutral
    (0x0323, 0x0323, 0), // neutral
    (0x0326, 0x0328, 0), // neutral
    (0x032E, 0x032E, 0), // neutral
    (0x0331, 0x0331, 0), // neutral
    (0x037E, 0x037E, 0), // neutral
    (0x0384, 0x0384, 4), // Greek
    (0x0385, 0x0385, 0), // neutral
    (0x0386, 0x0386, 4), // Greek
    (0x0387, 0x0387, 0), // neutral
    (0x0388, 0x038A, 4), // Greek
    (0x038C, 0x038C, 4), // Greek
    (0x038E, 0x03A1, 4), // Greek
    (0x03A3, 0x03CE, 4), // Greek
    (0x0400, 0x045F, 5), // Cyrillic
    (0x0462, 0x0463, 5), // Cyrillic
    (0x0472, 0x0475, 5), // Cyrillic
    (0x0490, 0x0493, 5), // Cyrillic
    (0x0496, 0x049B, 5), // Cyrillic
    (0x04A0, 0x04A3, 5), // Cyrillic
    (0x04AA, 0x04AB, 5), // Cyrillic
    (0x04AE, 0x04B3, 5), // Cyrillic
    (0x04B6, 0x04B7, 5), // Cyrillic
    (0x04BA, 0x04BB, 5), // Cyrillic
    (0x04C0, 0x04C2, 5), // Cyrillic
    (0x04CF, 0x04D1, 5), // Cyrillic
    (0x04D4, 0x04D9, 5), // Cyrillic
    (0x04E2, 0x04E3, 5), // Cyrillic
    (0x04E6, 0x04E9, 5), // Cyrillic
    (0x04EE, 0x04EF, 5), // Cyrillic
    (0x04F2, 0x04F3, 5), // Cyrillic
    (0x0530, 0x058F, 6), // Armenian
    (0x0590, 0x05FF, 7), // Hebrew
    (0x0600, 0x0605, 9), // Arabic number
    (0x0606, 0x065F, 8), // Arabic
    (0x0660, 0x0669, 9), // Arabic number
    (0x066A, 0x066A, 8), // Arabic
    (0x066B, 0x066C, 9), // Arabic number
    (0x066D, 0x06DC, 8), // Arabic
    (0x06DD, 0x06DD, 9), // Arabic number
    (0x06DE, 0x06EF, 8), // Arabic
    (0x06F0, 0x06F9, 9), // Arabic number
    (0x06FA, 0x06FF, 8), // Arabic
    (0x0700, 0x074F, 10), // Syriac
    (0x0750, 0x077F, 8), // Arabic
    (0x0780, 0x07BF, 11), // Thaana
    (0x07C0, 0x07FF, 12), // NKo
    (0x0800, 0x083F, 13), // Samaritan
    (0x0840, 0x085F, 14), // Mandaic
    (0x0860, 0x086F, 10), // Syriac
    (0x0870, 0x088F, 8), // Arabic
    (0x0890, 0x0891, 9), // Arabic number
    (0x0892, 0x08E1, 8), // Arabic
    (0x08E2, 0x08E2, 9), // Arabic number
    (0x08E3, 0x08FF, 8), // Arabic
    (0x0900, 0x097F, 15), // Devanagari
    (0x0980, 0x09FF, 16), // Bengali
    (0x0A00, 0x0A7F, 17), // Gurmukhi
    (0x0A80, 0x0AFF, 18), // Gujarati
    (0x0B00, 0x0B7F, 19), // Oriya
    (0x0B80, 0x0BFF, 20), // Tamil
    (0x0C00, 0x0C7F, 21), // Telugu
    (0x0C80, 0x0CFF, 22), // Kannada
    (0x0D00, 0x0D7F, 23), // Malayalam
    (0x0D80, 0x0DFF, 24), // Sinhala
    (0x0E00, 0x0E7F, 25), // Thai
    (0x0E80, 0x0EFF, 26), // Lao
    (0x0F00, 0x0FFF, 27), // Tibetan
    (0x1000, 0x109F, 28), // Myanmar
    (0x10A0, 0x10FF, 29), // Georgian
    (0x1100, 0x11FF, 30), // Hangul
    (0x1200, 0x139F, 31), // Ethiopic
    (0x13A0, 0x13FF, 32), // Cherokee
    (0x1400, 0x167F, 33), // Canadian syllabics
    (0x1780, 0x17FF, 34), // Khmer
    (0x1800, 0x18AF, 35), // Mongolian
    (0x1E0C, 0x1E0D, 3), // Latin
    (0x1E24, 0x1E25, 3), // Latin
    (0x1E36, 0x1E37, 3), // Latin
    (0x1E42, 0x1E47, 3), // Latin
    (0x1E62, 0x1E63, 3), // Latin
    (0x1E6C, 0x1E6D, 3), // Latin
    (0x1E80, 0x1E85, 3), // Latin
    (0x1E92, 0x1E93, 3), // Latin
    (0x1E9E, 0x1E9E, 3), // Latin
    (0x1EA0, 0x1EF9, 3), // Latin
    (0x1F00, 0x1FFF, 36), // Greek extended
    (0x2002, 0x2007, 0), // neutral
    (0x2009, 0x200B, 0), // neutral
    (0x2010, 0x2015, 0), // neutral
    (0x2018, 0x201A, 0), // neutral
    (0x201C, 0x201E, 0), // neutral
    (0x2020, 0x2022, 0), // neutral
    (0x2026, 0x2026, 0), // neutral
    (0x2028, 0x2029, 0), // neutral
    (0x202F, 0x2030, 0), // neutral
    (0x2032, 0x2033, 0), // neutral
    (0x2039, 0x203A, 0), // neutral
    (0x203C, 0x203C, 0), // neutral
    (0x2044, 0x2044, 0), // neutral
    (0x2047, 0x2049, 0), // neutral
    (0x2070, 0x2070, 1), // digit
    (0x2074, 0x2079, 1), // digit
    (0x2080, 0x2089, 1), // digit
    (0x20A1, 0x20A1, 0), // neutral
    (0x20A4, 0x20A4, 0), // neutral
    (0x20A6, 0x20A6, 0), // neutral
    (0x20A9, 0x20A9, 0), // neutral
    (0x20AB, 0x20AC, 0), // neutral
    (0x20AE, 0x20AE, 0), // neutral
    (0x20B1, 0x20B2, 0), // neutral
    (0x20B4, 0x20B5, 0), // neutral
    (0x20B8, 0x20BA, 0), // neutral
    (0x20BD, 0x20BD, 0), // neutral
    (0x20BF, 0x20BF, 0), // neutral
    (0x2113, 0x2113, 0), // neutral
    (0x2116, 0x2116, 0), // neutral
    (0x2122, 0x2122, 0), // neutral
    (0x2126, 0x2126, 4), // Greek
    (0x212E, 0x212E, 0), // neutral
    (0x2153, 0x2154, 0), // neutral
    (0x215B, 0x215E, 0), // neutral
    (0x2190, 0x2193, 0), // neutral
    (0x2196, 0x2199, 0), // neutral
    (0x2202, 0x2202, 0), // neutral
    (0x2206, 0x2206, 0), // neutral
    (0x220F, 0x220F, 0), // neutral
    (0x2211, 0x2212, 0), // neutral
    (0x2215, 0x2215, 0), // neutral
    (0x2219, 0x221A, 0), // neutral
    (0x221E, 0x221E, 0), // neutral
    (0x222B, 0x222B, 0), // neutral
    (0x2248, 0x2248, 0), // neutral
    (0x2260, 0x2260, 0), // neutral
    (0x2264, 0x2265, 0), // neutral
    (0x25CA, 0x25CA, 0), // neutral
    (0x2713, 0x2713, 0), // neutral
    (0x2E3A, 0x2E3B, 0), // neutral
    (0x2E80, 0x2FDF, 37), // Han radicals
    (0x3000, 0x303F, 38), // CJK symbols
    (0x3040, 0x309F, 39), // Hiragana
    (0x30A0, 0x30FF, 40), // Katakana
    (0x3100, 0x312F, 41), // Bopomofo
    (0x3130, 0x318F, 30), // Hangul
    (0x31A0, 0x31BF, 41), // Bopomofo
    (0x31F0, 0x31FF, 40), // Katakana
    (0x3400, 0x4DBF, 42), // Han extension A
    (0x4E00, 0x9FFF, 43), // Han
    (0xA000, 0xA4CF, 44), // Yi
    (0xA960, 0xA97F, 30), // Hangul
    (0xAC00, 0xD7FF, 30), // Hangul
    (0xF900, 0xFAFF, 45), // Han compatibility
    (0xFB01, 0xFB02, 3), // Latin
    (0xFB1D, 0xFB4F, 7), // Hebrew
    (0xFB50, 0xFDFF, 8), // Arabic
    (0xFE70, 0xFEFE, 8), // Arabic
];

/// The stretch class of `c`.
fn class_of(c: char) -> u32 {
    if c == '\t' || c == '\u{E000}' {
        return TAB;
    }
    if c.is_ascii() {
        // The table's first rows, without the search.
        return if c.is_ascii_alphabetic() {
            LATIN
        } else if c.is_ascii_digit() {
            DIGIT
        } else {
            NEUTRAL
        };
    }
    let cp = u32::from(c);
    let row = SCRIPTS.partition_point(|&(_, last, _)| last < cp);
    match SCRIPTS.get(row) {
        Some(&(first, _, class)) if first <= cp => class,
        _ => EACH | cp,
    }
}

/// Whether `c` opens a new stretch after the run's `current` class, which it moves on. A neutral
/// character joins a neutral stretch or one of letters the faces map (same font, script and
/// level); such a letter takes over a neutral stretch. A class of its own (`EACH`) opens one every
/// time, even after itself: Qt searches the fallback fonts for each such character, all of them
/// for one no installed font maps (G38). Any other change of class opens a stretch.
fn opens(current: &mut Option<u32>, c: char) -> bool {
    let class = class_of(c);
    let covered = |k: u32| (LATIN..=LAST_COVERED).contains(&k);
    match *current {
        Some(now) if now == class && class < EACH => false,
        Some(now) if class == NEUTRAL && (now == NEUTRAL || covered(now)) => false,
        Some(NEUTRAL) if covered(class) => {
            *current = Some(class);
            false
        }
        _ => {
            *current = Some(class);
            true
        }
    }
}

/// A text origin coordinate: finite and within [`MAX_COORD`], else 0.
fn coord(v: f64) -> f32 {
    if v.is_finite() {
        v.clamp(-f64::from(MAX_COORD), f64::from(MAX_COORD)) as f32
    } else {
        0.0
    }
}

/// The block of `text` with one anchor request per group of `groups`.
pub fn block_of(text: &TextView<'_>, groups: &[AnchoredGroup]) -> Block {
    let kept = kept(text);
    let width = if text.width.is_finite() && text.width > 0.0 {
        text.width.clamp(MIN_WIDTH, MAX_WIDTH)
    } else {
        DEFAULT_WIDTH
    };
    let paragraphs: Vec<ParagraphBlock> = kept
        .paragraphs
        .iter()
        .map(|(style, runs)| {
            let (code, level, checked) = style_of(style);
            ParagraphBlock {
                code,
                level,
                checked,
                runs: runs
                    .iter()
                    .map(|&(t, bold, italic)| (t.to_owned(), bold, italic))
                    .collect(),
            }
        })
        .collect();
    let mut hasher = DefaultHasher::new();
    width.to_bits().hash(&mut hasher);
    paragraphs.len().hash(&mut hasher);
    for p in &paragraphs {
        (p.code as u8, p.level, p.checked, p.runs.len()).hash(&mut hasher);
        for (t, bold, italic) in &p.runs {
            (t, bold, italic).hash(&mut hasher);
        }
    }
    let groups = groups.get(..MAX_ANCHOR_REQUESTS).unwrap_or(groups);
    let looked_up = groups.get(..MAX_ANCHORS).unwrap_or(groups);
    let mut positions = positions(&kept.spans, looked_up.iter().map(|g| g.anchor_char));
    positions.resize(groups.len(), Some((ANCHOR_UNRESOLVED, 0)));
    let anchors = groups
        .iter()
        .zip(positions)
        .enumerate()
        .map(|(i, (g, at))| {
            let (paragraph, offset) = at.unwrap_or((ANCHOR_NOT_FOUND, 0));
            AnchorRequest {
                group: u32::try_from(i).unwrap_or(u32::MAX),
                paragraph,
                offset,
                char_id: g.anchor_char,
                origin_x: g.origin_x,
            }
        })
        .collect();
    Block {
        x: coord(text.pos_x),
        y: coord(text.pos_y),
        width,
        content_hash: hasher.finish(),
        paragraphs,
        anchors,
        truncated: kept.truncated,
    }
}

/// Where each id of `ids` is among `spans`: the first span in reading order that holds it, as
/// [`char_position`] answers. `O((spans + ids) log ids)`: the ids are sorted once, each span finds
/// its ids by binary search, and an id already placed is skipped through a next-unplaced chain, so
/// overlapping spans of a hostile file cannot make the walk quadratic.
fn positions(spans: &[Span], ids: impl Iterator<Item = CrdtId>) -> Vec<Option<(u32, u32)>> {
    let ids: Vec<CrdtId> = ids.collect();
    let mut out = vec![None; ids.len()];
    let mut order: Vec<usize> = (0..ids.len())
        .filter(|&i| {
            ids.get(i)
                .is_some_and(|id| !id.is_null() && !id.is_sentinel())
        })
        .collect();
    order.sort_unstable_by_key(|&i| ids.get(i).copied());
    let sorted: Vec<CrdtId> = order.iter().filter_map(|&i| ids.get(i).copied()).collect();
    // next[k]: the first unplaced position at or after k in `order` (k = len: none).
    let mut next: Vec<usize> = (0..=order.len()).collect();
    fn find(next: &mut [usize], k: usize) -> usize {
        let mut root = k;
        while let Some(&n) = next.get(root) {
            if n == root {
                break;
            }
            root = n;
        }
        let mut at = k;
        while let Some(slot) = next.get_mut(at) {
            if *slot == root {
                break;
            }
            at = std::mem::replace(slot, root);
        }
        root
    }
    for span in spans {
        let start = (span.first.author, span.first.counter);
        let lo = sorted.partition_point(|id| (id.author, id.counter) < start);
        let hi = match span.first.counter.checked_add(span.chars) {
            Some(end) => {
                sorted.partition_point(|id| (id.author, id.counter) < (span.first.author, end))
            }
            None => sorted.partition_point(|id| id.author <= span.first.author),
        };
        let mut k = find(&mut next, lo);
        while k < hi {
            if let (Some(&i), Some(&id)) = (order.get(k), sorted.get(k))
                && let Some(slot) = out.get_mut(i)
            {
                *slot = span.offset_of(id).map(|offset| (span.paragraph, offset));
            }
            if let Some(slot) = next.get_mut(k) {
                *slot = k + 1;
            }
            k = find(&mut next, k + 1);
        }
    }
    out
}

/// Where character `id` is: paragraph index and character offset (the `\n` that starts a
/// paragraph is offset 0 of that paragraph). `None` for an id that names no character of the
/// laid-out text (the null id, the anchor sentinels, format codes, deleted characters, characters
/// past [`MAX_TEXT_CHARS`]).
pub fn char_position(text: &TextView<'_>, id: CrdtId) -> Option<(u32, u32)> {
    if id.is_null() || id.is_sentinel() {
        return None;
    }
    kept(text)
        .spans
        .iter()
        .find_map(|span| span.offset_of(id).map(|offset| (span.paragraph, offset)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::fixtures::typed_text_page;
    use pl_format::rm::blocks::{BlockView, RootText, TextItem, TextValue, encode_block};
    use pl_format::rm::file::{HEADER, RmFile};
    use pl_render::ink::{PageInk, tessellate_page};
    use pl_render::pens::PenRegistry;

    fn parse(bytes: &[u8]) -> RmFile {
        RmFile::parse(bytes).expect("the fixture parses")
    }

    fn ink_of(file: &RmFile) -> PageInk {
        let scene = file.scene().expect("the fixture's scene");
        tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 1)
    }

    fn block_from(file: &RmFile) -> Block {
        let scene = file.scene().expect("the fixture's scene");
        let ink = tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 1);
        block_of(scene.text().expect("typed text"), &ink.anchored)
    }

    /// `bytes` with its RootText block changed by `edit` (every other block byte for byte).
    fn with_root_text(bytes: &[u8], edit: impl FnOnce(&mut RootText)) -> Vec<u8> {
        let file = parse(bytes);
        let mut edit = Some(edit);
        let mut out = HEADER.to_vec();
        for b in file.blocks() {
            let h = b.header();
            if let Some(BlockView::RootText(root)) = b.view()
                && let Some(edit) = edit.take()
            {
                let mut root = root.clone();
                edit(&mut root);
                let block = encode_block(
                    &BlockView::RootText(root),
                    h.kind,
                    h.min_version,
                    h.cur_version,
                )
                .expect("the edited RootText encodes");
                out.extend_from_slice(&block);
                continue;
            }
            out.extend_from_slice(&h.len.to_le_bytes());
            out.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
            out.extend_from_slice(b.raw());
        }
        assert!(edit.is_none(), "the page has a RootText block");
        out
    }

    fn chars(s: &str) -> u32 {
        u32::try_from(s.chars().count()).unwrap()
    }

    fn group(anchor_char: CrdtId, origin_x: f32) -> AnchoredGroup {
        AnchoredGroup {
            anchor_char,
            origin_x,
            mesh_range: 0..0,
        }
    }

    #[test]
    fn the_table_is_the_spec_table() {
        let row = |s: &Style| {
            (
                s.code,
                s.family,
                s.weight,
                s.bold_weight,
                s.size_px,
                s.top_margin,
                s.pitch,
            )
        };
        assert_eq!(
            STYLES.map(|s| row(&s)),
            [
                (
                    StyleCode::Title,
                    "Source Serif 4",
                    400,
                    700,
                    64.0,
                    88.0,
                    75.50
                ),
                (
                    StyleCode::Subheading,
                    "Source Serif 4",
                    400,
                    700,
                    46.0,
                    56.0,
                    54.27
                ),
                (
                    StyleCode::Subheading2,
                    "IBM Plex Sans",
                    500,
                    700,
                    36.0,
                    40.0,
                    42.47
                ),
                (
                    StyleCode::Body,
                    "IBM Plex Sans",
                    450,
                    700,
                    32.0,
                    24.0,
                    45.30
                ),
            ]
        );
        assert!(STYLES.iter().all(|s| s.weight != 300), "Title never 300");
        assert_eq!(INDENT, 48.0);
        assert_eq!(DEFAULT_WIDTH, 936.0);
        // Body: 45.30 inside a paragraph, 69.30 paragraph to paragraph.
        let body = style(StyleCode::Body);
        assert_eq!(((body.pitch + body.top_margin) * 100.0).round(), 6930.0);
        for code in [
            StyleCode::Body,
            StyleCode::Bullet,
            StyleCode::Numbered,
            StyleCode::Checkbox,
        ] {
            assert_eq!(style(code), &STYLES[3], "{code:?} uses Body");
        }
        for (i, code) in [
            StyleCode::Title,
            StyleCode::Subheading,
            StyleCode::Subheading2,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(style(code), &STYLES[i]);
        }
        // The ParagraphDesc codes PageCanvas and TextLayoutEngine read.
        assert_eq!(
            [
                StyleCode::Title,
                StyleCode::Subheading,
                StyleCode::Subheading2,
                StyleCode::Body,
                StyleCode::Bullet,
                StyleCode::Numbered,
                StyleCode::Checkbox,
            ]
            .map(|c| c as u8),
            [0, 1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn rm_styles_map_to_codes() {
        assert_eq!(
            style_of(&ParagraphStyle::Title),
            (StyleCode::Title, 0, false)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Heading),
            (StyleCode::Subheading, 0, false)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Subheading),
            (StyleCode::Subheading2, 0, false)
        );
        assert_eq!(style_of(&ParagraphStyle::Body), (StyleCode::Body, 0, false));
        assert_eq!(
            style_of(&ParagraphStyle::Bullet { level: 1 }),
            (StyleCode::Bullet, 1, false)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Numbered { level: 2 }),
            (StyleCode::Numbered, 2, false)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Checkbox {
                level: 0,
                checked: true
            }),
            (StyleCode::Checkbox, 0, true)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Checkbox {
                level: 3,
                checked: false
            }),
            (StyleCode::Checkbox, 3, false)
        );
        assert_eq!(
            style_of(&ParagraphStyle::Other(9)),
            (StyleCode::Body, 0, false)
        );
    }

    #[test]
    fn faces_cover_every_style() {
        use FontFace::*;
        let expected = [
            // (style, bold, italic) -> face
            (StyleCode::Title, false, false, SerifRegular),
            (StyleCode::Title, true, false, SerifBold),
            (StyleCode::Title, false, true, SerifItalic),
            (StyleCode::Title, true, true, SerifBoldItalic),
            (StyleCode::Subheading2, false, false, PlexMedium),
            (StyleCode::Subheading2, true, false, PlexBold),
            (StyleCode::Subheading2, false, true, PlexMediumItalic),
            (StyleCode::Subheading2, true, true, PlexBoldItalic),
            (StyleCode::Body, false, false, PlexRegular),
            (StyleCode::Body, true, false, PlexBold),
            (StyleCode::Body, false, true, PlexItalic),
            (StyleCode::Body, true, true, PlexBoldItalic),
        ];
        for (code, bold, italic, face) in expected {
            assert_eq!(
                face_of(face_code(code, bold, italic)),
                face,
                "{code:?} bold {bold} italic {italic}"
            );
        }
        // The italic Subheading 2 run selects the medium-italic file in export as on screen.
        assert_eq!(
            face_of(face_code(StyleCode::Subheading2, false, true)),
            FontFace::PlexMediumItalic
        );
        // Subheading draws the serif faces like Title; lists draw Body's.
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(
                face_code(StyleCode::Subheading, bold, italic),
                face_code(StyleCode::Title, bold, italic)
            );
            for list in [StyleCode::Bullet, StyleCode::Numbered, StyleCode::Checkbox] {
                assert_eq!(
                    face_code(list, bold, italic),
                    face_code(StyleCode::Body, bold, italic)
                );
            }
        }
        // Codes are the FontFace declaration order, each face once, and round-trip.
        let all = [
            PlexRegular,
            PlexBold,
            PlexItalic,
            PlexBoldItalic,
            PlexMedium,
            PlexMediumItalic,
            SerifRegular,
            SerifBold,
            SerifItalic,
            SerifBoldItalic,
        ];
        for (code, face) in all.into_iter().enumerate() {
            assert_eq!(face_of(u8::try_from(code).unwrap()), face);
        }
        assert_eq!(face_of(10), PlexRegular, "an unknown code");
        assert_eq!(face_of(u8::MAX), PlexRegular, "an unknown code");
    }

    #[test]
    fn a_block_carries_runs_and_anchor_offsets() {
        let file = parse(&typed_text_page(3));
        let scene = file.scene().unwrap();
        let text = scene.text().expect("the fixture has typed text");
        let ink = ink_of(&file);
        assert_eq!(ink.anchored.len(), 1, "the fixture's anchored group");
        let block = block_of(text, &ink.anchored);
        assert_eq!(block.x, text.pos_x as f32);
        assert_eq!(block.y, text.pos_y as f32);
        assert_eq!(block.width, text.width);
        assert_eq!(block.paragraphs.len(), text.paragraphs.len());
        assert_eq!(block.paragraphs.len(), 10, "every style of the fixture");
        for (b, p) in block.paragraphs.iter().zip(&text.paragraphs) {
            assert_eq!((b.code, b.level, b.checked), style_of(&p.style));
            let runs: Vec<(String, bool, bool)> = p
                .runs
                .iter()
                .map(|r| (r.text().to_owned(), r.bold(), r.italic()))
                .collect();
            assert!(b.runs == runs, "runs with their bold and italic flags");
        }
        // The body paragraph carries bold and italic runs.
        let body = &block.paragraphs[3];
        assert!(body.runs.iter().any(|r| r.0 == "bold" && r.1 && !r.2));
        assert!(body.runs.iter().any(|r| r.0 == "italic" && !r.1 && r.2));
        assert_eq!(
            block.paragraphs.iter().map(|p| p.code).collect::<Vec<_>>(),
            [
                StyleCode::Title,
                StyleCode::Subheading,
                StyleCode::Subheading2,
                StyleCode::Body,
                StyleCode::Bullet,
                StyleCode::Bullet,
                StyleCode::Numbered,
                StyleCode::Numbered,
                StyleCode::Checkbox,
                StyleCode::Checkbox,
            ]
        );
        assert_eq!(
            block.paragraphs.iter().map(|p| p.level).collect::<Vec<_>>(),
            [0, 0, 0, 0, 0, 1, 0, 1, 0, 0]
        );
        assert!(block.paragraphs[9].checked && !block.paragraphs[8].checked);
        // Every anchor found, with its offset inside its paragraph: the fixture anchors its group
        // to the `\n` that starts the bullet paragraph.
        assert_eq!(block.anchors.len(), ink.anchored.len());
        for (i, (a, g)) in block.anchors.iter().zip(&ink.anchored).enumerate() {
            assert_eq!(a.group, u32::try_from(i).unwrap());
            assert_eq!(a.char_id, g.anchor_char);
            assert_eq!(a.origin_x, g.origin_x);
            let p = text
                .paragraphs
                .get(usize::try_from(a.paragraph).unwrap())
                .expect("a found anchor");
            let len: u32 = p.runs.iter().map(|r| chars(r.text())).sum();
            assert!(a.offset <= len, "offset inside its paragraph");
        }
        assert_eq!(
            (block.anchors[0].paragraph, block.anchors[0].offset),
            (4, 0)
        );
        assert_eq!(block.anchors[0].char_id, text.paragraphs[4].start_id);
        assert_eq!(block.anchors[0].origin_x, -460.0);
    }

    #[test]
    fn char_positions_follow_implicit_run_ids() {
        let file = parse(&typed_text_page(3));
        let scene = file.scene().unwrap();
        let text = scene.text().unwrap();
        // The body paragraph: "Plain " then the run author 2 inserted ("synthetic "), then more.
        let body = &text.paragraphs[3];
        assert!(body.runs.len() >= 3, "a paragraph of several runs");
        let (first, second) = (&body.runs[0], &body.runs[1]);
        assert_ne!(first.first_id().author, second.first_id().author);
        let third = CrdtId {
            author: second.first_id().author,
            counter: second.first_id().counter + 2,
        };
        assert_eq!(
            char_position(text, third),
            Some((3, chars(first.text()) + 2))
        );
        // Character k of every run is (author, first_id.counter + k).
        let mut offset = 0;
        for run in &body.runs {
            for k in 0..chars(run.text()) {
                let id = CrdtId {
                    author: run.first_id().author,
                    counter: run.first_id().counter + u64::from(k),
                };
                assert_eq!(char_position(text, id), Some((3, offset + k)));
            }
            offset += chars(run.text());
        }
        // The `\n` that starts a paragraph is its offset 0; the first paragraph has none.
        for (i, p) in text.paragraphs.iter().enumerate().skip(1) {
            assert_eq!(
                char_position(text, p.start_id),
                Some((u32::try_from(i).unwrap(), 0))
            );
        }
        // Ids that name no laid-out character.
        assert_eq!(char_position(text, CrdtId::NULL), None);
        assert_eq!(char_position(text, CrdtId::ANCHOR_TOP), None);
        assert_eq!(char_position(text, CrdtId::ANCHOR_BOTTOM), None);
        // The bold-on format code sits just before the "bold" run.
        let bold = body.runs.iter().find(|r| r.text() == "bold").unwrap();
        let format = CrdtId {
            author: bold.first_id().author,
            counter: bold.first_id().counter - 1,
        };
        assert_eq!(char_position(text, format), None, "a format code");
        let unknown = CrdtId {
            author: 9,
            counter: 1,
        };
        assert_eq!(char_position(text, unknown), None);
    }

    #[test]
    fn the_content_hash_changes_with_the_text_only() {
        let page = typed_text_page(3);
        let a = block_from(&parse(&page));
        let b = block_from(&parse(&page));
        assert_eq!(a.content_hash, b.content_hash, "same page twice");
        // Another seed changes the fixture's strokes, not its text: the hash ignores the ink.
        let other_seed = block_from(&parse(&typed_text_page(4)));
        assert_eq!(a.content_hash, other_seed.content_hash);
        // One character of the text changed (same length, so every id stays).
        let edited = with_root_text(&page, |root| {
            let item = root
                .items
                .iter_mut()
                .find(|i| matches!(&i.value, TextValue::Text(s) if s == "Synthetic notebook"))
                .expect("the title run");
            item.value = TextValue::Text("Synthetic notebooK".to_owned());
        });
        let edited = block_from(&parse(&edited));
        assert_ne!(a.content_hash, edited.content_hash, "the text changed");
        // A paragraph style changed (Title → Body).
        let restyled = with_root_text(&page, |root| {
            let title = root
                .styles
                .iter_mut()
                .find(|s| s.char_id == CrdtId::NULL)
                .expect("the title's style");
            title.style = 1;
        });
        let restyled = block_from(&parse(&restyled));
        assert_ne!(a.content_hash, restyled.content_hash, "a style changed");
        // The width changed; the origin alone does not change the hash.
        let wider = block_from(&parse(&with_root_text(&page, |root| root.width = 1000.0)));
        assert_ne!(a.content_hash, wider.content_hash, "the width changed");
        let moved = block_from(&parse(&with_root_text(&page, |root| {
            root.pos_x += 10.0;
            root.pos_y += 10.0;
        })));
        assert_eq!(a.content_hash, moved.content_hash, "only the origin moved");
        assert_eq!(moved.y, a.y + 10.0);
    }

    #[test]
    fn anchors_that_name_no_character_are_marked_not_found() {
        let file = parse(&typed_text_page(3));
        let scene = file.scene().unwrap();
        let text = scene.text().unwrap();
        let body = &text.paragraphs[3];
        let found = CrdtId {
            author: body.runs[1].first_id().author,
            counter: body.runs[1].first_id().counter + 1,
        };
        let groups = [
            group(CrdtId::ANCHOR_TOP, -460.0),
            group(found, 12.5),
            group(CrdtId::ANCHOR_BOTTOM, -100.0),
            group(CrdtId::NULL, 3.0),
            group(
                CrdtId {
                    author: 7,
                    counter: 7,
                },
                4.0,
            ),
        ];
        let block = block_of(text, &groups);
        assert_eq!(block.anchors.len(), groups.len(), "one request per group");
        let positions: Vec<(u32, u32, u32, f32)> = block
            .anchors
            .iter()
            .map(|a| (a.group, a.paragraph, a.offset, a.origin_x))
            .collect();
        let first_len = chars(body.runs[0].text());
        assert_eq!(
            positions,
            [
                (0, ANCHOR_NOT_FOUND, 0, -460.0),
                (1, 3, first_len + 1, 12.5),
                (2, ANCHOR_NOT_FOUND, 0, -100.0),
                (3, ANCHOR_NOT_FOUND, 0, 3.0),
                (4, ANCHOR_NOT_FOUND, 0, 4.0),
            ]
        );
        for (a, g) in block.anchors.iter().zip(&groups) {
            assert_eq!(a.char_id, g.anchor_char);
        }
        // Both lookups agree.
        for g in &groups {
            let via_block = block
                .anchors
                .iter()
                .find(|a| a.char_id == g.anchor_char)
                .filter(|a| a.paragraph != ANCHOR_NOT_FOUND)
                .map(|a| (a.paragraph, a.offset));
            assert_eq!(via_block, char_position(text, g.anchor_char));
        }
    }

    /// The text between `begin` and `end` in `src`.
    fn between<'s>(src: &'s str, begin: &str, end: &str) -> &'s str {
        let from = src
            .find(begin)
            .unwrap_or_else(|| panic!("{begin} in the C++ source"))
            + begin.len();
        let to = from
            + src[from..]
                .find(end)
                .unwrap_or_else(|| panic!("{end} after {begin}"));
        &src[from..to]
    }

    /// The value of `constexpr float <name> = <v>F;` in `block`.
    fn cpp_float(block: &str, name: &str) -> f32 {
        let line = block
            .lines()
            .find(|l| l.contains(&format!("{name} =")))
            .unwrap_or_else(|| panic!("{name} in the style block"));
        line.split('=')
            .nth(1)
            .unwrap()
            .trim()
            .trim_end_matches(';')
            .trim_end_matches('F')
            .parse()
            .unwrap()
    }

    #[test]
    fn the_cpp_tables_match_this_file() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../app/src/textlayout.cpp"
        ))
        .expect("app/src/textlayout.cpp");
        let styles = between(&src, "// BEGIN STYLE TABLE", "// END STYLE TABLE");
        let rows: Vec<Vec<&str>> = styles
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with('{') && l.ends_with("},"))
            .map(|l| {
                l.trim_start_matches('{')
                    .trim_end_matches("},")
                    .split(',')
                    .map(str::trim)
                    .collect()
            })
            .collect();
        assert_eq!(rows.len(), STYLES.len(), "one C++ row per style");
        let f = |s: &str| s.trim_end_matches('F').parse::<f32>().unwrap();
        for (row, s) in rows.iter().zip(&STYLES) {
            assert_eq!(row.len(), 7, "{row:?}");
            assert_eq!(row[0].parse::<u8>().unwrap(), s.code as u8);
            assert_eq!(row[1].trim_matches('"'), s.family);
            assert_eq!(row[2].parse::<u16>().unwrap(), s.weight);
            assert_eq!(row[3].parse::<u16>().unwrap(), s.bold_weight);
            assert_eq!(
                (f(row[4]), f(row[5]), f(row[6])),
                (s.size_px, s.top_margin, s.pitch),
                "{:?}",
                s.code
            );
        }
        assert_eq!(cpp_float(styles, "kIndent"), INDENT);
        assert_eq!(cpp_float(styles, "kDefaultWidth"), DEFAULT_WIDTH);
        assert_eq!(cpp_float(styles, "kMaxWidth"), MAX_WIDTH);
        assert_eq!(cpp_float(styles, "kMaxCoord"), MAX_COORD);
        assert_eq!(cpp_float(styles, "kMinWidth"), MIN_WIDTH);
        assert_eq!(cpp_float(styles, "kMaxParagraphs") as usize, MAX_PARAGRAPHS);
        assert_eq!(cpp_float(styles, "kMaxLines") as usize, MAX_LINES);
        assert_eq!(cpp_float(styles, "kMaxRuns") as usize, MAX_RUNS);
        // The stretch classes (review R3-M2): the same table and the same class numbers.
        let scripts = between(&src, "// BEGIN SCRIPT TABLE", "// END SCRIPT TABLE");
        let rows: Vec<(u32, u32, u32)> = scripts
            .lines()
            .filter_map(|l| {
                // "{0x0041, 0x005A, 3}, // Latin"
                let row = l.trim().strip_prefix('{')?.split('}').next()?;
                let cells: Vec<&str> = row.split(',').map(str::trim).collect();
                let hex = |s: &str| u32::from_str_radix(s.strip_prefix("0x")?, 16).ok();
                Some((
                    hex(cells.first()?)?,
                    hex(cells.get(1)?)?,
                    cells.get(2)?.parse().ok()?,
                ))
            })
            .collect();
        assert_eq!(rows, SCRIPTS, "the C++ script table");
        for (name, value) in [
            ("kNeutral", NEUTRAL),
            ("kDigit", DIGIT),
            ("kTab", TAB),
            ("kLatin", LATIN),
            ("kLastCovered", LAST_COVERED),
            ("kEach", EACH),
        ] {
            assert_eq!(cpp_float(scripts, name) as u32, value, "{name}");
        }
        // pl-render's strike bar (the export reference, E12 review M7): one source for both.
        assert_eq!(
            cpp_float(styles, "kStrikeCentre"),
            pl_render::vector::STRIKE_CENTRE
        );
        assert_eq!(
            cpp_float(styles, "kStrikeHalf"),
            pl_render::vector::STRIKE_HALF
        );
        // The face table: every number after its `=`, in [style][bold][italic] order.
        let faces = between(&src, "// BEGIN FACE TABLE", "// END FACE TABLE");
        let values: Vec<u8> = faces
            .split_once('=')
            .expect("the face table's initialiser")
            .1
            .split(|c: char| !c.is_ascii_digit())
            .filter(|t| !t.is_empty())
            .map(|t| t.parse().unwrap())
            .collect();
        let codes = [
            StyleCode::Title,
            StyleCode::Subheading,
            StyleCode::Subheading2,
            StyleCode::Body,
            StyleCode::Bullet,
            StyleCode::Numbered,
            StyleCode::Checkbox,
        ];
        let mut expected = Vec::new();
        for code in codes {
            for bold in [false, true] {
                for italic in [false, true] {
                    expected.push(face_code(code, bold, italic));
                }
            }
        }
        assert_eq!(values, expected);
    }

    #[test]
    fn overlapping_spans_place_each_id_at_its_first_span() {
        // A hostile file whose runs all claim the same ids: every id goes to the first span in
        // reading order that holds it (as char_position answers), and each id is placed once.
        let span = |counter: u64, chars: u64, paragraph: u32| Span {
            first: CrdtId { author: 1, counter },
            chars,
            paragraph,
            offset: 0,
        };
        let mut spans: Vec<Span> = (0..20_000).map(|p| span(1, 50_000, p)).collect();
        spans.insert(0, span(100, 10, 77));
        spans.push(span(u64::MAX - 1, 5, 9)); // runs past the counter range
        const IDS: usize = 16_384;
        let ids: Vec<CrdtId> = (0..IDS as u64)
            .map(|k| CrdtId {
                author: 1,
                counter: 1 + k * 3,
            })
            .chain([
                CrdtId {
                    author: 1,
                    counter: u64::MAX,
                },
                CrdtId {
                    author: 2,
                    counter: 5,
                },
                CrdtId::ANCHOR_TOP,
            ])
            .collect();
        let placed = positions(&spans, ids.iter().copied());
        for (id, at) in ids.iter().zip(&placed) {
            let expected = spans
                .iter()
                .find_map(|s| s.offset_of(*id).map(|o| (s.paragraph, o)))
                .filter(|_| !id.is_sentinel());
            assert_eq!(*at, expected, "{id:?}");
        }
        assert_eq!(
            placed[33],
            Some((77, 0)),
            "counter 100 is in the first span"
        );
        assert_eq!(placed[0], Some((0, 0)));
        assert_eq!(placed[IDS], Some((9, 1)), "a span past the counter range");
        assert_eq!(placed[IDS + 1], None, "another author");
        assert_eq!(placed[IDS + 2], None, "a sentinel");
    }

    #[test]
    fn hostile_sizes_are_bounded() {
        // A run longer than the per-page limit, typed before everything else.
        let page = with_root_text(&typed_text_page(3), |root| {
            root.items.push(TextItem {
                id: CrdtId {
                    author: 5,
                    counter: 1,
                },
                left: CrdtId::NULL,
                right: CrdtId::NULL,
                deleted_length: 0,
                value: TextValue::Text("x".repeat(MAX_TEXT_CHARS + 10)),
            });
            root.width = f32::NAN;
            root.pos_x = f64::INFINITY;
            root.pos_y = -1.0e12;
        });
        let file = parse(&page);
        let scene = file.scene().unwrap();
        let text = scene.text().unwrap();
        let tail = text.paragraphs.last().unwrap().start_id;
        let mut groups: Vec<AnchoredGroup> = (0..MAX_ANCHORS + 5)
            .map(|k| {
                group(
                    CrdtId {
                        author: 5,
                        counter: 1 + u64::try_from(k).unwrap(),
                    },
                    0.0,
                )
            })
            .collect();
        groups.insert(0, group(tail, 1.0));
        let block = block_of(text, &groups);
        let kept: usize = block
            .paragraphs
            .iter()
            .flat_map(|p| &p.runs)
            .map(|r| r.0.chars().count())
            .sum::<usize>()
            + block.paragraphs.len().saturating_sub(1);
        assert!(kept <= MAX_TEXT_CHARS, "{kept} characters kept");
        assert!(kept >= MAX_TEXT_CHARS - 64, "the limit is used up");
        assert!(block.truncated, "the cut is reported");
        // Every group gets a request; those past the lookup limit are placed at (origin_x, 0).
        assert_eq!(block.anchors.len(), groups.len());
        assert!(
            block.anchors[MAX_ANCHORS..]
                .iter()
                .all(|a| a.paragraph == ANCHOR_UNRESOLVED && a.offset == 0)
        );
        assert_eq!(block.anchors[MAX_ANCHORS].origin_x, 0.0);
        assert_eq!(
            block.anchors[MAX_ANCHORS - 1].paragraph,
            0,
            "the last group looked up is found"
        );
        // The last paragraph lies past the limit: its anchor is not found, as char_position says.
        assert_eq!(block.anchors[0].paragraph, ANCHOR_NOT_FOUND);
        assert_eq!(char_position(text, tail), None);
        // The long run's characters, one after another (it lies in the first paragraph, before or
        // after the title's run, as the sequence orders the two inserts at the start).
        let base = block.anchors[1].offset;
        for k in 0..64 {
            let a = &block.anchors[1 + k];
            assert_eq!(a.paragraph, 0, "inside the long run");
            assert_eq!(a.offset, base + u32::try_from(k).unwrap());
        }
        assert_eq!(block.width, DEFAULT_WIDTH, "a NaN width");
        assert_eq!(block.x, 0.0, "a non-finite origin");
        assert_eq!(block.y, -MAX_COORD, "held to the coordinate limit");
        for (stored, used) in [
            (1.0e30, MAX_WIDTH),
            (1.0e-30, MIN_WIDTH),
            (50.0, MIN_WIDTH),
            (-5.0, DEFAULT_WIDTH),
            (200.0, 200.0),
        ] {
            let page = with_root_text(&typed_text_page(3), |root| root.width = stored);
            let file = parse(&page);
            let scene = file.scene().unwrap();
            assert_eq!(block_of(scene.text().unwrap(), &[]).width, used, "{stored}");
        }
        // The fixture itself is whole (positive control).
        assert!(!block_from(&parse(&typed_text_page(3))).truncated);
    }

    /// A RootText of one item per run in one paragraph, or of `breaks` paragraph breaks.
    fn root_of(runs: usize, breaks: usize) -> Vec<u8> {
        with_root_text(&typed_text_page(3), |root| {
            root.styles.clear();
            let mut items: Vec<TextItem> = (0..runs)
                .map(|k| {
                    let k = u64::try_from(k).unwrap();
                    TextItem {
                        id: CrdtId {
                            author: 6,
                            counter: 1 + k,
                        },
                        left: if k == 0 {
                            CrdtId::NULL
                        } else {
                            CrdtId {
                                author: 6,
                                counter: k,
                            }
                        },
                        right: CrdtId::NULL,
                        deleted_length: 0,
                        value: TextValue::Text("a".to_owned()),
                    }
                })
                .collect();
            if breaks > 0 {
                items.push(TextItem {
                    id: CrdtId {
                        author: 7,
                        counter: 1,
                    },
                    left: CrdtId::NULL,
                    right: CrdtId::NULL,
                    deleted_length: 0,
                    value: TextValue::Text("\n".repeat(breaks)),
                });
            }
            root.items = items;
        })
    }

    #[test]
    fn paragraph_and_run_limits_keep_exactly_their_count() {
        let count = |bytes: &[u8]| {
            let file = parse(bytes);
            let scene = file.scene().unwrap();
            let block = block_of(scene.text().unwrap(), &[]);
            let runs: usize = block.paragraphs.iter().map(|p| p.runs.len()).sum();
            (block.paragraphs.len(), runs, block.truncated)
        };
        // Exactly the limit is whole; one more is cut to the limit.
        assert_eq!(
            count(&root_of(0, MAX_PARAGRAPHS - 1)),
            (MAX_PARAGRAPHS, 0, false)
        );
        assert_eq!(
            count(&root_of(0, MAX_PARAGRAPHS)),
            (MAX_PARAGRAPHS, 0, true)
        );
        assert_eq!(
            count(&root_of(0, 4 * MAX_PARAGRAPHS)),
            (MAX_PARAGRAPHS, 0, true)
        );
        assert_eq!(count(&root_of(MAX_RUNS, 0)), (1, MAX_RUNS, false));
        assert_eq!(count(&root_of(MAX_RUNS + 1, 0)), (1, MAX_RUNS, true));
        // A paragraph's run list is sized by the limit, not by the parsed count (review R2-M2).
        let file = parse(&root_of(MAX_RUNS + 1, 0));
        let scene = file.scene().unwrap();
        assert!(kept(scene.text().unwrap()).paragraphs[0].1.capacity() <= MAX_RUNS);
    }

    /// A RootText of one run holding `text`.
    fn one_run(text: &str) -> Vec<u8> {
        with_root_text(&typed_text_page(3), |root| {
            root.styles.clear();
            root.items = vec![TextItem {
                id: CrdtId {
                    author: 6,
                    counter: 1,
                },
                left: CrdtId::NULL,
                right: CrdtId::NULL,
                deleted_length: 0,
                value: TextValue::Text(text.to_owned()),
            }];
        })
    }

    #[test]
    fn tab_stretches_count_against_the_run_limit() {
        // Each maximal stretch of tabs and of other characters is one Qt format range (review
        // R2-I1): a tab-dense paragraph is cut where its ranges reach MAX_RUNS.
        let all = usize::MAX;
        assert_eq!(fit("a\t\t\tb", all, all), (5, 5, 3));
        assert_eq!(
            fit("\t\u{E000}x", all, all),
            (5, 3, 2),
            "U+E000 is laid out as a tab"
        );
        assert_eq!(fit("a\u{E000}b", all, all), (5, 3, 3), "U+E000 alone");
        assert_eq!(fit("abc", all, all), (3, 3, 1));
        assert_eq!(fit("", all, all), (0, 0, 0));
        assert_eq!(
            fit("a\tb", all, 2),
            (2, 2, 2),
            "the second range ends the budget"
        );
        assert_eq!(fit("a\tb", all, 0), (0, 0, 0));
        assert_eq!(
            fit("é\tb", 2, all),
            (3, 2, 2),
            "the character budget, in bytes"
        );
        assert_eq!(fit("ab", 0, all), (0, 0, 0));
        let block = |text: &str| {
            let file = parse(&one_run(text));
            let scene = file.scene().unwrap();
            block_of(scene.text().unwrap(), &[])
        };
        // Exactly MAX_RUNS ranges is whole (positive control); the 262,144-character "a\t"
        // paragraph is cut to MAX_RUNS ranges, MAX_RUNS characters.
        let whole = block(&"a\t".repeat(MAX_RUNS / 2));
        assert!(!whole.truncated);
        assert_eq!(whole.paragraphs[0].runs[0].0.chars().count(), MAX_RUNS);
        let dense = block(&"a\t".repeat(MAX_TEXT_CHARS / 2));
        assert!(dense.truncated);
        let kept = &dense.paragraphs[0].runs[0].0;
        assert_eq!(kept.chars().count(), MAX_RUNS);
        assert_eq!(fit(kept, all, all).2, MAX_RUNS);
        // Tabs are typed characters: kept as U+0009 in the block.
        assert!(kept.starts_with("a\ta\t"));
    }

    /// The class the table alone gives `c` (no tab or ASCII shortcut).
    fn table_class(c: char) -> u32 {
        let cp = u32::from(c);
        SCRIPTS
            .iter()
            .find(|&&(first, last, _)| (first..=last).contains(&cp))
            .map_or(EACH | cp, |&(_, _, class)| class)
    }

    #[test]
    fn the_script_table_is_sorted_and_its_shortcuts_agree_with_it() {
        for pair in SCRIPTS.windows(2) {
            assert!(pair[0].0 <= pair[0].1 && pair[0].1 < pair[1].0, "{pair:?}");
        }
        assert!(
            SCRIPTS
                .iter()
                .all(|&(_, last, class)| last <= 0x10_FFFF && class != TAB && class < 64)
        );
        // No astral row (G38): no bundled face maps an astral code point, and no installed font
        // may (plane-2 Han on the build host), so each is a class of its own.
        assert!(SCRIPTS.iter().all(|&(_, last, _)| last <= 0xFFFF));
        for c in ['\u{20000}', '\u{2A6D6}', '\u{30000}', '\u{1F600}'] {
            assert_eq!(class_of(c), EACH | u32::from(c), "{c:?}");
        }
        for c in (0u8..0x80).map(char::from).filter(|&c| c != '\t') {
            assert_eq!(class_of(c), table_class(c), "{c:?}");
        }
        for c in ['\u{85}', '\u{2028}', '\u{2029}', '\u{7F}', '\r'] {
            assert_eq!(class_of(c), NEUTRAL, "laid out as a space: {c:?}");
        }
        for c in [
            'é', 'α', 'ж', 'ẞ', 'ﬁ', 'א', 'ب', '中', 'か', '١', '★', 'Ŧ', '😀',
        ] {
            assert_eq!(class_of(c), table_class(c), "{c:?}");
        }
        assert_eq!(class_of('\u{E000}'), TAB);
        assert_eq!(
            class_of('★'),
            EACH | 0x2605,
            "outside the table: a class of its own"
        );
    }

    #[test]
    fn stretches_change_with_script_font_and_bidi_class() {
        // Review R3-M2: a stretch never holds two characters Qt shapes apart one by one.
        let count = |text: &str| fit(text, usize::MAX, usize::MAX).2;
        // One stretch: one script and font, neutrals and digits after Latin letters.
        assert_eq!(count("Hello, world: naïve façade."), 1);
        assert_eq!(
            count("  leading spaces"),
            1,
            "letters take over a neutral stretch"
        );
        assert_eq!(count("Ωμέγα αλφα"), 1);
        assert_eq!(count("中文字"), 1);
        assert_eq!(count("שלום"), 1);
        // A change of script, or of font (a character the faces lack: Ŧ, ★, emoji).
        assert_eq!(count("aα"), 2);
        assert_eq!(count("aж"), 2);
        assert_eq!(count("a中"), 2);
        assert_eq!(count("中か"), 2);
        assert_eq!(count("aŦ"), 2);
        assert_eq!(count("a★a"), 3);
        assert_eq!(count("★☆"), 2);
        // Neutrals and digits do not join text in a fallback font or of another bidi level.
        assert_eq!(count("שלום עולם"), 3);
        assert_eq!(count("א1א1"), 4);
        assert_eq!(count("a1א2"), 4);
        assert_eq!(count("1 1"), 3);
        assert_eq!(count("ب١ب"), 3, "Arabic digits apart from Arabic letters");
        assert_eq!(
            count("a\u{202E}b"),
            3,
            "a bidi control is a class of its own"
        );
        assert_eq!(count("\t "), 2);
    }

    #[test]
    fn a_character_outside_the_table_costs_a_stretch_every_time() {
        // G38: Qt searches the fallback fonts for each character the paragraph's font lacks, and
        // all of them for one no font maps (1.2-2.6 s for 262,144 such characters on the build
        // host, load 1-5), so a class of its own never joins itself: a run of one such character
        // is cut at MAX_RUNS characters, as alternating ones are.
        let count = |text: &str| fit(text, usize::MAX, usize::MAX).2;
        assert_eq!(count("★★"), 2);
        assert_eq!(count("a★★a"), 4);
        assert_eq!(count(&"\u{E001}".repeat(5)), 5, "private use, no font");
        assert_eq!(count("\u{20000}\u{20000}\u{2A6D6}"), 3, "plane-2 Han");
        assert_eq!(count("\u{1F600}\u{1F600}"), 2, "an emoji");
        for control in ['\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}'] {
            assert_eq!(count(&control.to_string().repeat(3)), 3, "{control:?}");
        }
        for control in ['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200D}'] {
            assert_eq!(count(&control.to_string().repeat(3)), 3, "{control:?}");
        }
        // The table's classes still join themselves (positive controls).
        assert_eq!(count("中中中"), 1);
        assert_eq!(count("aaa"), 1);
        assert_eq!(count("\t\t\t"), 1);
        // The cut: at most MAX_RUNS characters of one such character.
        let all = usize::MAX;
        assert_eq!(fit("★★★", all, 2), (6, 2, 2));
        let text = "\u{E001}".repeat(MAX_TEXT_CHARS);
        assert_eq!(fit(&text, all, MAX_RUNS).1, MAX_RUNS);
    }

    /// The shared cuts (reviews R3-M2, R4-M2): a paragraph of `pattern` repeated to
    /// `MAX_TEXT_CHARS` characters keeps its first `kept` characters (it is truncated when that is
    /// fewer). tst_textlayout's `alternating_scripts_cost_bounded_stretches_as_rust_counts_them`
    /// expects the same cuts from the C++ count, from the same rows (`cpp_shared_cuts`).
    const SHARED_CUTS: [(&str, usize); 24] = [
        // Alternating scripts or bidi classes: one stretch per character.
        ("aא", 65_536),
        ("a中", 65_536),
        ("aب", 65_536),
        ("א1", 65_536),
        ("a1א2", 65_536),
        ("aα", 65_536),
        ("中か", 65_536),
        ("a★", 65_536),
        // Mixed text, cut where its stretches reach the limit.
        ("שלום עולם ", 163_840),
        ("Ωa ★1", 81_920),
        ("a1א2 b", 98_302),
        // One script throughout: whole (positive controls).
        ("ab", 262_144),
        ("a b", 262_144),
        // Combining marks (review R4-M2): U+0301 is neutral and joins the letter; U+0305, which
        // the faces lack, is a class of its own.
        ("a\u{301}", 262_144),
        ("a\u{301}\u{305}", 98_304),
        // A ZWJ sequence: two emoji and the joiner, each a class of its own.
        ("\u{1F468}\u{200D}\u{1F469}", 65_536),
        // Variation selector 16, a class of its own; a space after it opens a neutral stretch,
        // which the next letter takes over.
        ("a\u{FE0F}", 65_536),
        ("ab\u{FE0F} ", 131_071),
        // Astral code points, read whole: an emoji, and plane-2 Han (each a class of its own, G38).
        ("\u{1F600}a", 65_536),
        ("\u{20000}\u{2A6D6}", 65_536),
        ("\u{20000}中", 65_536),
        // Bidi controls, each a class of its own that never joins itself (paired in each pattern, as
        // GCC's -Wbidi-chars wants of the C++ literals; SHARED_REPEATS has unpaired ones).
        ("\u{202E}a\u{202C}", 65_536),
        ("\u{2066}ab c\u{2069} ", 114_688),
        ("\u{2067}\u{2068}1\u{2069}\u{2069} ", 65_536),
    ];

    /// The shared repeats (G38): a paragraph of one character repeated to `MAX_TEXT_CHARS`
    /// characters keeps its first `kept` characters. tst_textlayout builds its paragraphs from the
    /// code points (a lone bidi control in a C++ literal trips GCC's -Wbidi-chars) and expects the
    /// same cuts, from the same rows (`cpp_shared_repeats`).
    const SHARED_REPEATS: [(char, usize); 9] = [
        // A class of its own costs a stretch every time: cut at MAX_RUNS characters.
        ('\u{2066}', 65_536), // LRI, unpaired, nesting past the UBA's depth of 125
        ('\u{202B}', 65_536), // RLE
        ('\u{202C}', 65_536), // PDF, with nothing to close
        ('\u{200D}', 65_536), // ZWJ
        ('\u{E001}', 65_536), // private use, which no installed font maps
        ('★', 65_536),        // a symbol the faces lack
        ('\u{1F600}', 65_536),
        ('\u{20000}', 65_536),
        // A class of the table: whole (positive control).
        ('中', 262_144),
    ];

    /// The rows between the `SHARED REPEATS` markers of tst_textlayout.cpp, `{0x<code point>,
    /// <kept>},`.
    fn cpp_shared_repeats() -> Vec<(char, usize)> {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/cpp/tst_textlayout.cpp"
        ))
        .expect("tests/cpp/tst_textlayout.cpp");
        between(&src, "// BEGIN SHARED REPEATS", "// END SHARED REPEATS")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .map(|l| {
                let (cp, kept) = l
                    .strip_prefix("{0x")
                    .and_then(|r| r.strip_suffix("},"))
                    .and_then(|r| r.split_once(", "))
                    .unwrap_or_else(|| panic!("a shared-repeat row: {l}"));
                let c = u32::from_str_radix(cp, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or_else(|| panic!("a code point: {l}"));
                (c, kept.parse().expect("a character count"))
            })
            .collect()
    }

    /// The rows between the `SHARED CUTS` markers of tst_textlayout.cpp, `{u"<pattern>", <kept>},`,
    /// the pattern's `\uXXXX` and `\UXXXXXXXX` escapes decoded.
    fn cpp_shared_cuts() -> Vec<(String, usize)> {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/cpp/tst_textlayout.cpp"
        ))
        .expect("tests/cpp/tst_textlayout.cpp");
        let unescape = |literal: &str| {
            let mut out = String::new();
            let mut chars = literal.chars();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                let digits = match chars.next() {
                    Some('u') => 4,
                    Some('U') => 8,
                    other => panic!("escape {other:?} in u\"{literal}\""),
                };
                let hex: String = chars.by_ref().take(digits).collect();
                let cp = u32::from_str_radix(&hex, 16)
                    .ok()
                    .filter(|_| hex.len() == digits)
                    .and_then(char::from_u32)
                    .unwrap_or_else(|| panic!("escape {hex:?} in u\"{literal}\""));
                out.push(cp);
            }
            out
        };
        between(&src, "// BEGIN SHARED CUTS", "// END SHARED CUTS")
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .map(|l| {
                let (literal, kept) = l
                    .strip_prefix("{u\"")
                    .and_then(|r| r.strip_suffix("},"))
                    .and_then(|r| r.rsplit_once("\", "))
                    .unwrap_or_else(|| panic!("a shared-cut row: {l}"));
                (unescape(literal), kept.parse().expect("a character count"))
            })
            .collect()
    }

    #[test]
    fn alternating_scripts_count_against_the_run_limit() {
        // Review R3-M2: 262,144 characters alternating scripts or bidi classes cost one shaping
        // call each in Qt, and a character outside the table one fallback-font search each (G38);
        // they are cut at MAX_RUNS stretches. At the cut, a layout costs up to 0.7 s on the build
        // host at load 1-5 (G38; MAX_RUNS says what was measured).
        let kept_chars = |pattern: &str| {
            let text: String = pattern.chars().cycle().take(MAX_TEXT_CHARS).collect();
            let file = parse(&one_run(&text));
            let scene = file.scene().unwrap();
            let block = block_of(scene.text().unwrap(), &[]);
            let kept = &block.paragraphs[0].runs[0].0;
            assert_eq!(
                fit(kept, usize::MAX, usize::MAX).2,
                MAX_RUNS.min(fit(&text, usize::MAX, usize::MAX).2)
            );
            (kept.chars().count(), block.truncated)
        };
        for (pattern, kept) in SHARED_CUTS {
            assert_eq!(
                kept_chars(pattern),
                (kept, kept < MAX_TEXT_CHARS),
                "{pattern:?}"
            );
        }
        for (c, kept) in SHARED_REPEATS {
            assert_eq!(
                kept_chars(&c.to_string()),
                (kept, kept < MAX_TEXT_CHARS),
                "{c:?}"
            );
        }
        // The C++ count is checked against the same rows (review R4-M2, G38).
        let rows: Vec<(String, usize)> = SHARED_CUTS
            .iter()
            .map(|&(pattern, kept)| (pattern.to_owned(), kept))
            .collect();
        assert_eq!(cpp_shared_cuts(), rows, "tst_textlayout's shared cuts");
        assert_eq!(
            cpp_shared_repeats(),
            SHARED_REPEATS,
            "tst_textlayout's shared repeats"
        );
    }

    #[test]
    fn anchor_requests_stop_at_a_bound_tessellation_cannot_reach() {
        // Every group holds a mesh, every mesh charges its header and a vertex: one more group
        // than the bound would not fit pl-render's ink budget.
        let smallest = (std::mem::size_of::<InkMesh>() + std::mem::size_of::<InkVertex>()) as u64;
        assert!(MAX_ANCHOR_REQUESTS as u64 * smallest <= PAGE_INK_BUDGET);
        assert!((MAX_ANCHOR_REQUESTS as u64 + 1) * smallest > PAGE_INK_BUDGET);
        const { assert!(MAX_ANCHOR_REQUESTS > MAX_ANCHORS) };
        let file = parse(&typed_text_page(3));
        let scene = file.scene().unwrap();
        let text = scene.text().unwrap();
        let groups: Vec<AnchoredGroup> = (0..MAX_ANCHOR_REQUESTS + 3)
            .map(|k| group(text.paragraphs[4].start_id, k as f32))
            .collect();
        let block = block_of(text, &groups);
        assert_eq!(block.anchors.len(), MAX_ANCHOR_REQUESTS, "requests bounded");
        assert_eq!(block.anchors[0].paragraph, 4, "looked up");
        let last = block.anchors.last().unwrap();
        assert_eq!(
            (last.group as usize, last.paragraph, last.origin_x),
            (
                MAX_ANCHOR_REQUESTS - 1,
                ANCHOR_UNRESOLVED,
                (MAX_ANCHOR_REQUESTS - 1) as f32
            ),
            "the last request: past the lookups, at (origin_x, 0)"
        );
        // At the bound exactly, every group has its request (positive control).
        let at = block_of(text, &groups[..MAX_ANCHOR_REQUESTS]);
        assert_eq!(at.anchors.len(), MAX_ANCHOR_REQUESTS);
    }
}
