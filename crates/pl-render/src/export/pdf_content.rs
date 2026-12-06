// SPDX-License-Identifier: AGPL-3.0-or-later
//! Grafting a source page and isolating its original content from Paperline's overlay (spec
//! §8.10). Task C10b.
//!
//! Pages are grafted the way MuPDF's `pdf_graft_mapped_page` does it (the same copy list of page
//! keys), but through one graft map per export: an object several grafted pages share (a font, an
//! optional-content group) is copied once, so the optional-content groups the pages reference are
//! the very objects the copied `/OCProperties` lists (`pdf_annots`).
//!
//! An original page's content may leave `q` open or pop more `Q` than it pushed (a known
//! real-world malformation). `PdfPage::wrap_contents` adds one `q` before and one `Q` after,
//! which isolates neither case, so the content is lexed ([`balance`]: strings, comments, hex
//! strings and inline image data skipped) and padded with as many `q` before it as it ever pops
//! below its start, plus one, and as many `Q` after it as close everything that is then still
//! open. The overlay that follows therefore always starts from the page's default graphics state.
//! An extra `Q` in the original then restores the default state that the padding saved, as MuPDF
//! does when it draws the source page itself (its interpreter keeps one saved level below the
//! content), so the original draws as on the CPU path.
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

use mupdf::pdf::{PdfDocument, PdfGraftMap, PdfPage};

use crate::error::RenderError;

/// The page keys `pdf_graft_mapped_page` copies (MuPDF `pdf-graft.c`), inherited values included.
/// Nothing else of a page is copied: `/Annots` and the like can refer to other pages.
const COPIED_KEYS: [&str; 9] = [
    "Contents",
    "Resources",
    "MediaBox",
    "CropBox",
    "BleedBox",
    "TrimBox",
    "ArtBox",
    "Rotate",
    "UserUnit",
];

/// Appends source page `n` to `out` as vector, through the export's graft map.
///
/// # Errors
///
/// `MuPdf` for a page that does not exist or a MuPDF failure.
pub(crate) fn graft_page(
    out: &mut PdfDocument,
    map: &mut PdfGraftMap,
    src: &PdfDocument,
    n: u32,
) -> Result<(), RenderError> {
    let index = i32::try_from(n).map_err(|_| RenderError::MuPdf("page index".into()))?;
    if index >= src.page_count()? {
        return Err(RenderError::MuPdf("the source has no such page".into()));
    }
    let source = src.find_page(index)?;
    let mut page = out.new_object_from_str("<< /Type /Page >>")?;
    for key in COPIED_KEYS {
        if let Some(value) = source.get_dict_inheritable(key)? {
            page.dict_put(key, map.graft_object(&value)?)?;
        }
    }
    let page = out.add_object(&page)?;
    let at = out.page_count()?;
    out.insert_page(at, &page)?;
    Ok(())
}

/// How a content stream moves the graphics-state stack: the lowest depth it reaches below its
/// start (0 or negative) and the depth it ends at, counting `q` as +1 and `Q` as −1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Balance {
    pub(crate) min: i64,
    pub(crate) end: i64,
}

/// Pads `pg`'s original content so it starts and ends at the page's default graphics state (see
/// the module documentation): `1 − min` `q` before it, `1 − min + end` `Q` after it (one each for
/// balanced content, as `wrap_contents`).
///
/// # Errors
///
/// `MuPdf` when MuPDF fails to read or write the content.
pub(crate) fn isolate_original(out: &mut PdfDocument, pg: &mut PdfPage) -> Result<(), RenderError> {
    let mut content = Vec::new();
    if let Some(contents) = pg.contents()? {
        if contents.is_array()? {
            for i in 0..contents.len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("contents".into()))?;
                if let Some(stream) = contents.get_array(i)?
                    && stream.is_stream()?
                {
                    content.extend(stream.read_stream()?);
                    // MuPDF joins the streams of a /Contents array with whitespace.
                    content.push(b'\n');
                }
            }
        } else if contents.is_stream()? {
            content = contents.read_stream()?;
        }
    }
    let b = balance(&content);
    drop(content);
    let before = usize::try_from(1 - b.min).unwrap_or(usize::MAX);
    let after = usize::try_from(1 - b.min + b.end).unwrap_or(usize::MAX);
    pg.insert_contents(out, "q\n".repeat(before).as_bytes(), false)?;
    pg.insert_contents(out, "Q\n".repeat(after).as_bytes(), true)?;
    Ok(())
}

/// PDF whitespace.
fn is_space(c: u8) -> bool {
    matches!(c, b'\0' | b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

/// PDF delimiters.
fn is_delimiter(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// The `q`/`Q` [`Balance`] of a content stream. Operators are counted only as whole regular
/// tokens: strings (nested parentheses, backslash escapes), hex strings, dictionaries, names,
/// comments and the data of inline images (`BI … ID <data> EI`, the data ending at the first `EI`
/// with whitespace before it and whitespace, a delimiter or the end after it) are skipped.
/// Malformed input ends the scan where it stops making sense; nothing here fails.
pub(crate) fn balance(content: &[u8]) -> Balance {
    let at = |i: usize| content.get(i).copied();
    let (mut depth, mut min) = (0_i64, 0_i64);
    let mut inline_dict = false;
    let mut i = 0;
    while let Some(c) = at(i) {
        if is_space(c) {
            i += 1;
        } else if c == b'%' {
            while at(i).is_some_and(|c| c != b'\n' && c != b'\r') {
                i += 1;
            }
        } else if c == b'(' {
            let mut nesting = 0_usize;
            while let Some(c) = at(i) {
                i += 1;
                match c {
                    b'\\' => i += 1,
                    b'(' => nesting += 1,
                    b')' => {
                        nesting -= 1;
                        if nesting == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        } else if c == b'<' {
            if at(i + 1) == Some(b'<') {
                i += 2;
            } else {
                while at(i).is_some_and(|c| c != b'>') {
                    i += 1;
                }
                i += 1;
            }
        } else if c == b'/' {
            i += 1;
            while at(i).is_some_and(|c| !is_space(c) && !is_delimiter(c)) {
                i += 1;
            }
        } else if is_delimiter(c) {
            i += 1;
        } else {
            let start = i;
            while at(i).is_some_and(|c| !is_space(c) && !is_delimiter(c)) {
                i += 1;
            }
            match content.get(start..i).unwrap_or_default() {
                b"q" if !inline_dict => depth += 1,
                b"Q" if !inline_dict => {
                    depth -= 1;
                    min = min.min(depth);
                }
                b"BI" => inline_dict = true,
                b"ID" if inline_dict => {
                    inline_dict = false;
                    i = inline_data_end(content, i + 1);
                }
                _ => {}
            }
        }
    }
    Balance { min, end: depth }
}

/// Where an inline image's data starting at `from` ends: just after its `EI`, or the end.
fn inline_data_end(content: &[u8], from: usize) -> usize {
    let mut j = from;
    while j + 1 < content.len() {
        let space_before = j == from || content.get(j - 1).is_some_and(|&c| is_space(c));
        let after = content.get(j + 2).copied();
        if content.get(j..j + 2) == Some(b"EI")
            && space_before
            && after.is_none_or(|c| is_space(c) || is_delimiter(c))
        {
            return j + 2;
        }
        j += 1;
    }
    content.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &[u8]) -> (i64, i64) {
        let r = balance(s);
        (r.min, r.end)
    }

    #[test]
    fn q_and_q_are_counted_only_as_operators() {
        assert_eq!(b(b"q 1 0 0 1 5 5 cm Q"), (0, 0));
        assert_eq!(b(b"q q 0 0 10 10 re W n"), (0, 2));
        assert_eq!(b(b"0 0 1 rg Q Q 0 0 9 9 re f q"), (-2, -1));
        assert_eq!(b(b"q\nQ\nQ"), (-1, -1));
        // Strings (nested, escaped), hex strings, names, dictionaries and comments hide them.
        assert_eq!(
            b(b"BT (Q q (nested Q) \\) Q) Tj <51 71> Tj ET /q gs /Q gs % Q Q\nq"),
            (0, 1)
        );
        assert_eq!(b(b"/OC <</Q 1/q 2>> BDC EMC q Q"), (0, 0));
        // Tokens run together with delimiters and numbers.
        assert_eq!(b(b"q[1 2]0 d Q(Q)Tj"), (0, 0));
        assert_eq!(b(b"Qq"), (0, 0), "one regular token, not two operators");
        assert_eq!(b(b""), (0, 0));
    }

    #[test]
    fn inline_image_data_is_skipped() {
        let mut s = b"q BI /W 4 /H 1 /CS /G /BPC 8 /F (Q) ID ".to_vec();
        s.extend_from_slice(b"Q q\nQ\x00");
        s.extend_from_slice(b" EI Q Q");
        assert_eq!(b(&s), (-1, -1), "only the two Q after EI count");
        // Data containing "EI" not surrounded by whitespace does not end the image.
        let mut t = b"BI /W 2 /H 1 ID ".to_vec();
        t.extend_from_slice(b"xEIQ");
        t.extend_from_slice(b"\nEI\nq");
        assert_eq!(b(&t), (0, 1));
        // An image that never ends swallows the rest.
        assert_eq!(b(b"q BI /W 1 ID Q Q Q"), (0, 1));
    }

    #[test]
    fn malformed_content_ends_the_scan_quietly() {
        assert_eq!(b(b"q (never closed Q Q"), (0, 1));
        assert_eq!(b(b"q <414243"), (0, 1));
        assert_eq!(b(b"Q %"), (-1, -1));
    }

    #[test]
    fn padding_isolates_both_kinds_of_unbalanced_content() {
        for (original, before, after) in [
            (&b"q q 1 0 0 1 5 5 cm"[..], 1, 3),
            (&b"0 0 1 rg Q Q 1 0 0 rg"[..], 3, 1),
            (&b"q Q"[..], 1, 1),
        ] {
            let mut out = PdfDocument::new();
            let mut pg = out.new_page((100.0, 100.0)).unwrap();
            pg.insert_contents(&mut out, original, true).unwrap();
            isolate_original(&mut out, &mut pg).unwrap();
            let contents = pg.contents().unwrap().unwrap();
            let mut all = Vec::new();
            for i in 0..contents.len().unwrap() {
                all.extend(
                    contents
                        .get_array(i as i32)
                        .unwrap()
                        .unwrap()
                        .read_stream()
                        .unwrap(),
                );
                all.push(b'\n');
            }
            let text = String::from_utf8(all.clone()).unwrap();
            assert!(text.starts_with(&"q\n".repeat(before)), "{text}");
            assert!(
                text.trim_end()
                    .ends_with(&"Q\n".repeat(after).trim_end().to_owned())
            );
            assert_eq!(b(&all), (0, 0), "balanced, never below its start: {text}");
        }
    }

    #[test]
    fn a_grafted_page_keeps_its_inherited_boxes_and_a_missing_page_is_an_error() {
        let src = PdfDocument::from_copied_bytes(&pl_testkit::pdf::rotated_cropped_pdf(1)).unwrap();
        let mut out = PdfDocument::new();
        let mut map = out.new_graft_map().unwrap();
        graft_page(&mut out, &mut map, &src, 1).unwrap();
        graft_page(&mut out, &mut map, &src, 3).unwrap();
        assert_eq!(out.page_count().unwrap(), 2);
        let pg = out.load_pdf_page(0).unwrap();
        assert_eq!(pg.rotation().unwrap(), 90);
        let crop = pg.object().get_dict("CropBox").unwrap().unwrap();
        let crop: Vec<f32> = (0..4)
            .map(|i| crop.get_array(i).unwrap().unwrap().as_float().unwrap())
            .collect();
        assert_eq!(crop, [36.0, 48.0, 576.0, 744.0]);
        assert!(pg.object().get_dict("Annots").unwrap().is_none());
        // Both pages share the source's one resources object: copied once.
        let r0 = pg.object().get_dict("Resources").unwrap().unwrap();
        let r1 = out
            .load_pdf_page(1)
            .unwrap()
            .object()
            .get_dict("Resources")
            .unwrap()
            .unwrap();
        assert_eq!(r0.as_indirect().unwrap(), r1.as_indirect().unwrap());
        assert!(matches!(
            graft_page(&mut out, &mut map, &src, 4),
            Err(RenderError::MuPdf(_))
        ));
    }
}
