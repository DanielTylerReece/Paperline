// SPDX-License-Identifier: AGPL-3.0-or-later
//! The body of [`super::describe_pages`]: one pass over the document's files, one over its live
//! pages, applying the description rules of Task C7 (spec §8.6, §8.7; research note R3 §4.1-4.3).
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

use pl_format::ids::Hash;
use pl_format::json::{Content, FileType};

use super::{
    Background, DocKey, FileRef, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, PageKind, PdfInfo,
    TemplateRef,
};

/// See [`super::describe_pages`].
pub(super) fn describe(
    key: DocKey,
    content: &Content,
    files: &[FileRef<'_>],
    pdf: Option<&PdfInfo>,
) -> Vec<PageDescriptor> {
    let doc = DocFiles::of(files);
    let file_type = content.file_type();
    let is_epub = file_type == FileType::Epub;
    // Only PDF and EPUB documents have source pages: a `redir` in a notebook (or a document of
    // unknown type) is ignored, so its page keeps its template.
    let paged = matches!(file_type, FileType::Pdf | FileType::Epub);
    // Already-parsed entries: their count is bounded by the `.content` itself, so it is safe to
    // size the result by it (an EPUB never opened on a tablet has none: the result is empty).
    let pages = content.pages();
    let mut out = Vec::with_capacity(pages.len());
    for (i, entry) in pages.into_iter().enumerate() {
        // The page's own template name, moved out of the entry; an empty name is no template.
        let template = entry.template.filter(|name| !name.is_empty());
        let (geometry, background) = match entry.redir.filter(|_| paged) {
            None => (
                PageGeometry::note(NOTE_W, NOTE_H),
                note_background(template.as_deref()),
            ),
            Some(r) => source_page(r, is_epub, doc.pdf, pdf),
        };
        out.push(PageDescriptor {
            doc: key,
            page: entry.id,
            number: u32::try_from(i).map_or(u32::MAX, |n| n.saturating_add(1)),
            geometry,
            rm: doc.rm_of(entry.id.0),
            template,
            background,
        });
    }
    out
}

/// What the description needs from the document's files, read in one pass.
struct DocFiles<'a> {
    /// Each `.rm`'s hash by the page id text in its name (the first file wins).
    rm: HashMap<&'a str, Hash>,
    /// The first `.pdf` (a PDF document's file, or an EPUB's generated PDF).
    pdf: Option<Hash>,
}

impl<'a> DocFiles<'a> {
    fn of(files: &[FileRef<'a>]) -> DocFiles<'a> {
        let mut doc = DocFiles {
            rm: HashMap::new(),
            pdf: None,
        };
        for f in files {
            if let Some(id) = rm_page(f.name) {
                doc.rm.entry(id).or_insert(f.hash);
            } else if doc.pdf.is_none() && f.name.ends_with(".pdf") {
                doc.pdf = Some(f.hash);
            }
        }
        doc
    }

    /// The `.rm` of page `id`: the file named `…/<id>.rm`, the id hyphenated and lowercase. The id
    /// is written into a stack buffer, so the lookup allocates nothing.
    fn rm_of(&self, id: uuid::Uuid) -> Option<Hash> {
        let mut text = [0_u8; uuid::fmt::Hyphenated::LENGTH];
        let id: &str = id.hyphenated().encode_lower(&mut text);
        self.rm.get(id).copied()
    }
}

/// The text between the last `/` and the `.rm` suffix of a file name, if it has both.
fn rm_page(name: &str) -> Option<&str> {
    let (_, file) = name.strip_suffix(".rm")?.rsplit_once('/')?;
    Some(file)
}

/// The geometry and background of a page that shows page `r` of the document's PDF (rows 3-6 of
/// the description rules, first match wins): the Info box when Info covers `r`; before Info, a
/// provisional note-sized page over the PDF; an EPUB page with nothing to show is pending; any
/// other page with nothing to show is a plain note page (the session decides how to say so).
fn source_page(
    r: u32,
    is_epub: bool,
    pdf_file: Option<Hash>,
    info: Option<&PdfInfo>,
) -> (PageGeometry, Background) {
    let over_pdf = || {
        pdf_file.map_or(Background::None, |source| Background::Pdf {
            source,
            page: r,
        })
    };
    let nothing = || {
        if is_epub {
            (PageGeometry::epub_pending(), Background::None)
        } else {
            (PageGeometry::note(NOTE_W, NOTE_H), Background::None)
        }
    };
    match info {
        Some(info) => match usize::try_from(r).ok().and_then(|i| info.pages.get(i)) {
            Some(b) => (PageGeometry::pdf_backed(r, b), over_pdf()),
            None => nothing(),
        },
        None if pdf_file.is_some() => {
            let provisional = PageGeometry {
                kind: PageKind::PdfBacked {
                    pdf_page: r,
                    rotate: 0,
                },
                ..PageGeometry::note(NOTE_W, NOTE_H)
            };
            (provisional, over_pdf())
        }
        None => nothing(),
    }
}

/// The background of a note page with template `name`: Paperline's look-alike of a built-in
/// name; nothing for no name or a Methods reference `<uuid>:p`, which the bridge resolves to the
/// template document's `.template` (CR5).
fn note_background(name: Option<&str>) -> Background {
    match name {
        Some(name) if !is_methods_ref(name) => {
            Background::Template(TemplateRef::Builtin(name.to_owned()))
        }
        _ => Background::None,
    }
}

/// `<uuid>:p`: a page of a Methods template document.
fn is_methods_ref(name: &str) -> bool {
    name.strip_suffix(":p")
        .is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rm_names_give_the_text_after_the_last_slash() {
        assert_eq!(rm_page("doc/page.rm"), Some("page"));
        assert_eq!(rm_page("a/b/page.rm"), Some("page"));
        assert_eq!(rm_page("doc/.rm"), Some(""));
        assert_eq!(rm_page("page.rm"), None, "no directory");
        assert_eq!(rm_page("doc/page.rm.bak"), None);
        assert_eq!(rm_page("doc/page.RM"), None);
    }

    #[test]
    fn methods_references_are_a_uuid_and_p() {
        assert!(is_methods_ref("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p"));
        assert!(!is_methods_ref("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f"));
        assert!(!is_methods_ref(":p"));
        assert!(!is_methods_ref("P Lines medium"));
        assert!(!is_methods_ref("0b4bd1d6-5f2b-4b6b-9b1f-7d1c2b3a4e5f:p:p"));
    }
}
