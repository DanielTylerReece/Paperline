// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text on PDF and EPUB pages (VIEW-09, VIEW-10, VIEW-15): hit testing, selection, copy, search
//! quads, links, all in page units. Types by Task C2a; behaviour by C4.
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

pub mod find;
mod select;

use crate::geom::Rect;

/// The characters of one page with their quads, grouped into lines. No `Debug`: document text.
/// Hit testing, selection and copy are its methods (`text/select.rs`); characters are numbered
/// in MuPDF's reading order, from 0.
pub struct PageText {
    pub(crate) chars: Vec<CharBox>,
    pub(crate) lines: Vec<LineSpan>,
}

/// One character and where it is.
pub(crate) struct CharBox {
    /// Its quad in page units, every coordinate finite.
    pub(crate) quad: Quad,
    /// The character (U+FFFD where the PDF gives no Unicode for a glyph).
    pub(crate) ch: char,
    /// Index of its line in [`PageText::lines`].
    pub(crate) line: u32,
}

/// Characters `first..end` of [`PageText::chars`] form one line (a run of characters MuPDF puts
/// on one baseline), measured in its own direction so vertical and rotated text work like
/// horizontal text. Built by `LineSpan::measure` (`text/select.rs`), which fills the frame.
pub(crate) struct LineSpan {
    pub(crate) first: u32,
    pub(crate) end: u32,
    /// Unit vector along the text: the characters' mean baseline direction, `(1, 0)` if none.
    pub(crate) u: [f32; 2],
    /// Extent across the text (along `u` turned a quarter, top to bottom), over every corner.
    pub(crate) band: (f32, f32),
    /// Extent along `u`, over every corner.
    pub(crate) extent: (f32, f32),
}

impl PageText {
    /// A page without text (tests; the worker builds pages with `pool::jobs_text`).
    #[cfg(test)]
    pub(crate) fn empty() -> PageText {
        PageText {
            chars: Vec::new(),
            lines: Vec::new(),
        }
    }
}

/// A quadrilateral in page units: `[ulx, uly, urx, ury, llx, lly, lrx, lry]` (MuPDF's corner order).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Quad {
    /// Corner coordinates.
    pub p: [f32; 8],
}

/// A link on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageLink {
    /// Active area in page units.
    pub rect: Rect,
    /// Where it goes.
    pub target: LinkTarget,
}

/// Where a link goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A 0-based page index in the same document.
    Page(u32),
    /// An external URI (opened in the browser after a hover preview, VIEW-09).
    Uri(String),
}
