// SPDX-License-Identifier: AGPL-3.0-or-later
//! What each file of a document index is for (R2 §3.1; the file set is open, so anything
//! unrecognised is a base payload file and is fetched and kept with the document).

use pl_format::ids::DocId;
use uuid::Uuid;

/// Role of one entry of a document index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileRole {
    /// `<doc>.metadata`, fetched by the mirror.
    Metadata,
    /// `<doc>.content`, fetched by the mirror.
    Content,
    /// `<doc>.thumbnails/…`: never fetched.
    Thumbnail,
    /// The PDF, EPUB, `.pagedata`, template or an unknown entry: fetched first on open.
    Base,
    /// A file of one page.
    Page(Uuid),
}

/// `<doc uuid>` as it prefixes entry names.
pub(crate) fn prefix(doc: &DocId) -> String {
    doc.0.hyphenated().to_string()
}

/// The role of the entry `name` of the document whose id is `prefix`. Page files are matched by the parsed
/// page UUID (A6: never by the id's text), so `Page` carries the value.
pub(crate) fn role(prefix: &str, name: &str) -> FileRole {
    let Some(rest) = name.strip_prefix(prefix) else {
        return FileRole::Base;
    };
    match rest {
        ".metadata" => FileRole::Metadata,
        ".content" => FileRole::Content,
        _ if rest.starts_with(".thumbnails/") => FileRole::Thumbnail,
        _ => match rest
            .strip_prefix('/')
            .or_else(|| rest.strip_prefix(".highlights/"))
            .and_then(page_of)
        {
            Some(page) => FileRole::Page(page),
            None => FileRole::Base,
        },
    }
}

/// A page id at the start of `rest` (36 characters, then `.`, `-`, `/` or the end).
fn page_of(rest: &str) -> Option<Uuid> {
    let id = rest.get(..36)?;
    let next = rest.get(36..37).unwrap_or("");
    if !matches!(next, "" | "." | "-" | "/") {
        return None;
    }
    Uuid::parse_str(id).ok()
}

/// Longest document-index entry name accepted.
pub(crate) const MAX_NAME_BYTES: usize = 512;

/// Whether a document-index entry name has the document's shape (index names are not authenticated for
/// hash-of-hashes indexes, A5 note): the prefix then `.` or `/`, at most [`MAX_NAME_BYTES`], only bytes
/// 0x21-0x7E except `\`, and no empty, `.` or `..` segment. Such a name is safe as an `rm-filename`
/// header value, a `FileRow.name` and a zip entry name.
pub(crate) fn valid_name(prefix: &str, name: &str) -> bool {
    let shaped = name
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('/'));
    shaped
        && name.len() <= MAX_NAME_BYTES
        && name
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'\\')
        && name
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

/// Whether a file of this role is part of the payload (`fetch_payload`; `Ready` means every one is cached).
pub(crate) fn is_payload(role: FileRole) -> bool {
    matches!(role, FileRole::Base | FileRole::Page(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "11111111-2222-4333-8444-555555555555";
    const PAGE: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    #[test]
    fn only_names_of_the_documents_shape_are_valid() {
        for good in [
            format!("{DOC}.metadata"),
            format!("{DOC}/{PAGE}.rm"),
            format!("{DOC}.thumbnails/{PAGE}.png"),
            format!("{DOC}/{PAGE}/image-1.png"),
        ] {
            assert!(valid_name(DOC, &good), "{good}");
        }
        let long = format!("{DOC}/{}", "a".repeat(MAX_NAME_BYTES));
        let bad = [
            DOC.to_owned(),
            format!("{DOC}x.pdf"),
            "22222222-2222-4333-8444-555555555555.pdf".to_owned(),
            format!("{DOC}/../escape.rm"),
            format!("{DOC}/./x.rm"),
            format!("{DOC}//x.rm"),
            format!("{DOC}/x/"),
            format!("{DOC}\\x.pdf"),
            format!("{DOC}/a b.rm"),
            format!("{DOC}/\u{e9}.rm"),
            format!("{DOC}/x\n.rm"),
            long,
        ];
        for name in bad {
            assert!(!valid_name(DOC, &name), "{name:?}");
        }
    }

    #[test]
    fn roles_follow_the_entry_names() {
        let page = Uuid::parse_str(PAGE).unwrap();
        let cases = [
            (format!("{DOC}.metadata"), FileRole::Metadata),
            (format!("{DOC}.content"), FileRole::Content),
            (format!("{DOC}.pdf"), FileRole::Base),
            (format!("{DOC}.epub"), FileRole::Base),
            (format!("{DOC}.pagedata"), FileRole::Base),
            (format!("{DOC}.unknownthing"), FileRole::Base),
            (format!("{DOC}.thumbnails/{PAGE}.png"), FileRole::Thumbnail),
            (format!("{DOC}/{PAGE}.rm"), FileRole::Page(page)),
            (format!("{DOC}/{PAGE}-metadata.json"), FileRole::Page(page)),
            (format!("{DOC}/{PAGE}/image-1.png"), FileRole::Page(page)),
            (
                format!("{DOC}.highlights/{PAGE}.json"),
                FileRole::Page(page),
            ),
            (format!("{DOC}/not-a-page.rm"), FileRole::Base),
            ("something-else.bin".to_owned(), FileRole::Base),
        ];
        for (name, expected) in cases {
            assert_eq!(role(DOC, &name), expected, "{name}");
        }
        assert!(!is_payload(FileRole::Metadata) && !is_payload(FileRole::Thumbnail));
        assert!(is_payload(FileRole::Base) && is_payload(FileRole::Page(page)));
    }
}
