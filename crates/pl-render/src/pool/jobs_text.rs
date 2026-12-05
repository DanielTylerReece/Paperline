// SPDX-License-Identifier: AGPL-3.0-or-later
//! MuPDF text page → `PageText`, search quads and links, converted to page units. Stubs by Task
//! C2b; filled by Task C4.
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

use crate::error::RenderError;
use crate::text::{PageLink, PageText, Quad};

/// Structured text of a page's display list. `bounds` is the page's fz page-space rectangle.
pub(crate) fn text(
    list: &mupdf::DisplayList,
    bounds: mupdf::Rect,
) -> Result<PageText, RenderError> {
    let _ = (list, bounds);
    Ok(PageText::empty())
}

/// Every hit of `needle` (case-insensitive, MuPDF's matcher) as page-unit quads.
pub(crate) fn search(
    list: &mupdf::DisplayList,
    bounds: mupdf::Rect,
    needle: &str,
) -> Result<Vec<Quad>, RenderError> {
    let _ = (list, bounds, needle);
    Ok(Vec::new())
}

/// The links of `page`, rectangles in page units.
pub(crate) fn links(page: &mupdf::Page, bounds: mupdf::Rect) -> Result<Vec<PageLink>, RenderError> {
    let _ = (page, bounds);
    Ok(Vec::new())
}
