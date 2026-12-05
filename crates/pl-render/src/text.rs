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

use crate::geom::Rect;

/// The characters of one page with their quads, grouped into lines. No `Debug`: document text.
pub struct PageText {
    #[allow(dead_code)] // used by Task C4, which removes this line
    pub(crate) chars: Vec<CharBox>,
    #[allow(dead_code)] // used by Task C4, which removes this line
    pub(crate) lines: Vec<LineSpan>,
}

/// One character and where it is.
#[allow(dead_code)] // used by Task C4, which removes this line
pub(crate) struct CharBox {
    pub(crate) quad: Quad,
    pub(crate) ch: char,
    pub(crate) line: u32,
}

/// Characters `first..end` of [`PageText::chars`] form one line with box `bbox`.
#[allow(dead_code)] // used by Task C4, which removes this line
pub(crate) struct LineSpan {
    pub(crate) first: u32,
    pub(crate) end: u32,
    pub(crate) bbox: Rect,
}

impl PageText {
    #[allow(dead_code)] // used by Task C2b, which removes this line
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
