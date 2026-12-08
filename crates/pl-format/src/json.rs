// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.metadata` and `.content` readers (R3 §1.2-1.3, R2 §4.3; spec §7.1). Both are untyped,
//! order-preserving JSON: the input bytes are kept and `to_bytes()` returns them unchanged, so
//! a document Paperline only reads passes through byte for byte. Accessors are lenient: a
//! missing or mistyped key reads as its default, never as an error. Neither type has `Debug`
//! (names and tags are user content, spec §13.3).
//!
//! Parse rules, each pinned by a test:
//! - A key that appears twice reads as its last value; both copies stay in `to_bytes()`. A later
//!   switch to a typed parse that rejects duplicates must change that test on purpose.
//! - A number outside the `f64` range anywhere in the file (`1e400`) fails the whole parse with
//!   [`FormatError::Json`]: it fails closed rather than guessing.
//! - Nesting deeper than `serde_json`'s recursion limit (128) is [`FormatError::Json`].
//! - Where an integer is expected (`redir`, `redirectionPageMap`, `lastOpenedPage`,
//!   `coverPageNumber`), an integral float such as `12.0` counts as that integer [I];
//!   fractions and out-of-range values read as missing.

use crate::ids::{DocId, DocName, FormatError, PageId};
use bytes::Bytes;
use serde_json::{Map, Value};

/// Largest `.metadata` or `.content` parsed. The bound is set by the parse tree, not the input:
/// with `preserve_order` every `Value` costs 72 bytes, so an adversarial shape (many tiny values)
/// peaks at about 35x its input size while it parses, and a normal file keeps about 11x. 16 MiB
/// therefore holds one hostile parse to roughly 0.6 GB, which matters because `.content` files are
/// parsed concurrently. Real files stay far below the cap: a page entry costs a few hundred bytes,
/// so even a synthetic 2,400-page `.content` is under 1 MiB.
pub(crate) const MAX_JSON_BYTES: usize = 16 << 20;

fn object(bytes: &[u8]) -> Result<(Bytes, Map<String, Value>), FormatError> {
    if bytes.len() > MAX_JSON_BYTES {
        return Err(FormatError::TooLarge);
    }
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(map)) => Ok((Bytes::copy_from_slice(bytes), map)),
        _ => Err(FormatError::Json),
    }
}

/// A decimal ms-epoch time: a string of ASCII digits, or leniently a non-negative integer [I].
fn ms(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().ok()
        }
        Value::Number(n) => n.as_i64().filter(|t| *t >= 0),
        _ => None,
    }
}

/// An integer: a JSON integer, or an integral float (`12.0`) [I]. Fractions and values outside
/// `i64` are `None`.
fn int(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    // -2^63 converts exactly; `i64::MAX as f64` rounds up to 2^63, hence the strict bound.
    (f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64).then_some(f as i64)
}

fn page_id(v: Option<&Value>) -> Option<PageId> {
    uuid::Uuid::parse_str(v?.as_str()?).ok().map(PageId)
}

/// The value of an LWW register `{"timestamp": "a:c", "value": …}` (R3 §1.3.3).
fn register<'v>(entry: &'v Value, key: &str) -> Option<&'v Value> {
    entry.get(key)?.get("value")
}

/// One live `cPages` entry. A `deleted` register counts when its value is any non-zero number
/// (`as_f64` covers integers beyond `i64` and fractions alike) or JSON `true`.
fn v2_entry(v: &Value) -> Option<PageEntry> {
    let id = page_id(v.get("id"))?;
    let deleted = register(v, "deleted")
        .is_some_and(|d| d.as_f64().is_some_and(|x| x != 0.0) || d.as_bool() == Some(true));
    if deleted {
        return None;
    }
    Some(PageEntry {
        id,
        idx: register(v, "idx")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        template: register(v, "template")
            .and_then(Value::as_str)
            .map(str::to_owned),
        redir: register(v, "redir")
            .and_then(int)
            .and_then(|r| u32::try_from(r).ok()),
    })
}

/// Digits of a base-26 (`a`..`z`) key wide enough for `n` positions.
fn key_width(n: usize) -> usize {
    let (mut width, mut cap) = (1usize, 26usize);
    while cap < n {
        cap = cap.saturating_mul(26);
        width += 1;
    }
    width
}

/// Fixed-width base-26 key of position `i`: sorts in position order.
fn position_key(mut i: usize, width: usize) -> String {
    let mut out = vec![b'a'; width];
    for slot in out.iter_mut().rev() {
        *slot = b'a' + u8::try_from(i % 26).unwrap_or(0);
        i /= 26;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A document's `.metadata` (R3 §1.2).
pub struct Metadata {
    raw: Bytes,
    value: Map<String, Value>,
}

/// Where a document or folder lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parent {
    /// The library root (`""`).
    Root,
    /// The trash (`"trash"`).
    Trash,
    /// A folder.
    Folder(DocId),
}

/// The `type` of a `.metadata`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    /// `DocumentType`: notebook, PDF or EPUB.
    Document,
    /// `CollectionType`: a folder.
    Collection,
    /// `TemplateType`: a Methods template (3.x).
    Template,
}

impl Metadata {
    /// Parses a `.metadata` (a JSON object).
    pub fn parse(bytes: &[u8]) -> Result<Metadata, FormatError> {
        let (raw, value) = object(bytes)?;
        Ok(Metadata { raw, value })
    }

    /// The bytes exactly as parsed.
    pub fn to_bytes(&self) -> &[u8] {
        &self.raw
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.value.get(key).and_then(Value::as_str)
    }

    /// `visibleName` (empty when missing).
    pub fn visible_name(&self) -> DocName {
        DocName::new(self.text("visibleName").unwrap_or_default())
    }

    /// `parent`: `""` or missing is the root, `"trash"` the trash, a UUID a folder. Anything
    /// else reads as the root [I] (the catalogue re-roots orphans anyway).
    pub fn parent(&self) -> Parent {
        match self.text("parent") {
            None | Some("") => Parent::Root,
            Some("trash") => Parent::Trash,
            Some(s) => uuid::Uuid::parse_str(s).map_or(Parent::Root, |u| Parent::Folder(DocId(u))),
        }
    }

    /// `type`; an unknown or missing type reads as a document [I].
    pub fn kind(&self) -> DocKind {
        match self.text("type") {
            Some("CollectionType") => DocKind::Collection,
            Some("TemplateType") => DocKind::Template,
            _ => DocKind::Document,
        }
    }

    /// `pinned` (favourites; JSON `true` only).
    pub fn pinned(&self) -> bool {
        self.value
            .get("pinned")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// The legacy sync-v1 `deleted` flag (JSON `true` only). Such a document is still listed.
    pub fn deleted(&self) -> bool {
        self.value
            .get("deleted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// The tablet's own `new` flag, exactly as stored: JSON `true`; anything else false. What the
    /// library's "new" badge means is the catalogue's decision (pl-store), not this reader's.
    pub fn is_new(&self) -> bool {
        self.value
            .get("new")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// `lastModified`.
    pub fn last_modified_ms(&self) -> Option<i64> {
        ms(self.value.get("lastModified"))
    }

    /// `createdTime`.
    pub fn created_ms(&self) -> Option<i64> {
        ms(self.value.get("createdTime"))
    }

    /// `lastOpened` (`None` when never opened: `""` or `"0"`).
    pub fn last_opened_ms(&self) -> Option<i64> {
        ms(self.value.get("lastOpened")).filter(|t| *t > 0)
    }

    /// `lastOpenedPage` (`None` for `-1`).
    pub fn last_opened_page(&self) -> Option<u32> {
        self.value
            .get("lastOpenedPage")
            .and_then(int)
            .and_then(|p| u32::try_from(p).ok())
    }
}

/// A document's `.content` (R3 §1.3).
pub struct Content {
    raw: Bytes,
    value: Map<String, Value>,
}

/// `fileType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    /// `notebook`, or `""` from legacy uploads.
    Notebook,
    /// `pdf`.
    Pdf,
    /// `epub`.
    Epub,
    /// Missing (folders) or unknown.
    Unknown,
}

/// One live page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageEntry {
    /// The page id (names its `.rm`).
    pub id: PageId,
    /// Order key (synthetic for formatVersion 1).
    pub idx: String,
    /// Background template name.
    pub template: Option<String>,
    /// 0-based source page; `None` = inserted note page.
    pub redir: Option<u32>,
}

/// A document or page tag. No `Debug` (user content).
#[derive(Clone, PartialEq, Eq)]
pub struct Tag {
    /// The tag text.
    pub name: String,
    /// When it was set; `None` for legacy string tags.
    pub timestamp_ms: Option<i64>,
}

/// `orientation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// `portrait` (default).
    Portrait,
    /// `landscape`.
    Landscape,
}

/// `coverPageNumber`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverPage {
    /// `0`: the first page.
    First,
    /// `-1` or missing: the last opened page [I].
    LastOpened,
    /// A positive page number [I: not observed].
    Page(u32),
}

impl Content {
    /// Parses a `.content` (a JSON object).
    pub fn parse(bytes: &[u8]) -> Result<Content, FormatError> {
        let (raw, value) = object(bytes)?;
        Ok(Content { raw, value })
    }

    /// The bytes exactly as parsed.
    pub fn to_bytes(&self) -> &[u8] {
        &self.raw
    }

    fn array(&self, key: &str) -> &[Value] {
        self.value
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    fn c_pages(&self) -> Option<&Vec<Value>> {
        self.value.get("cPages")?.get("pages")?.as_array()
    }

    /// `fileType`.
    pub fn file_type(&self) -> FileType {
        match self.value.get("fileType").and_then(Value::as_str) {
            Some("notebook" | "") => FileType::Notebook,
            Some("pdf") => FileType::Pdf,
            Some("epub") => FileType::Epub,
            _ => FileType::Unknown,
        }
    }

    /// `formatVersion`; when absent (or not a non-negative integer), 2 if `cPages.pages` exists,
    /// else 1.
    pub fn format_version(&self) -> u32 {
        match self.value.get("formatVersion").and_then(Value::as_u64) {
            Some(v) => u32::try_from(v).unwrap_or(u32::MAX),
            None if self.c_pages().is_some() => 2,
            None => 1,
        }
    }

    /// Live pages in reading order, sorted by `(idx, id)` (JSON order is not reading order).
    /// Version 2 reads `cPages.pages`, skipping deleted entries and invalid ids. Version 1 reads
    /// `pages` with `redirectionPageMap` (without a map, PDF and EPUB pages map to themselves
    /// [I]; with a map shorter than `pages`, the pages past its end stay unmapped, `None` [I])
    /// and gives each page a synthetic fixed-width key that sorts in array order.
    pub fn pages(&self) -> Vec<PageEntry> {
        let mut pages = match self.c_pages() {
            Some(entries) => entries.iter().filter_map(v2_entry).collect(),
            None => self.v1_pages(),
        };
        pages.sort_by(|a, b| a.idx.cmp(&b.idx).then(a.id.cmp(&b.id)));
        pages
    }

    fn v1_pages(&self) -> Vec<PageEntry> {
        let list = self.array("pages");
        let map = self
            .value
            .get("redirectionPageMap")
            .and_then(Value::as_array);
        let paged = matches!(self.file_type(), FileType::Pdf | FileType::Epub);
        let width = key_width(list.len());
        list.iter()
            .enumerate()
            .filter_map(|(i, v)| {
                let id = page_id(Some(v))?;
                let redir = match map {
                    Some(map) => map.get(i).and_then(int).and_then(|r| u32::try_from(r).ok()),
                    None if paged => u32::try_from(i).ok(),
                    None => None,
                };
                Some(PageEntry {
                    id,
                    idx: position_key(i, width),
                    template: None,
                    redir,
                })
            })
            .collect()
    }

    /// `tags`: objects `{name, timestamp}` and legacy plain strings (TAG-07).
    pub fn tags(&self) -> Vec<Tag> {
        self.array("tags")
            .iter()
            .filter_map(|t| match t {
                Value::String(name) => Some(Tag {
                    name: name.clone(),
                    timestamp_ms: None,
                }),
                Value::Object(o) => Some(Tag {
                    name: o.get("name")?.as_str()?.to_owned(),
                    timestamp_ms: ms(o.get("timestamp")),
                }),
                _ => None,
            })
            .collect()
    }

    /// `pageTags` with a valid `pageId`.
    pub fn page_tags(&self) -> Vec<(PageId, Tag)> {
        self.array("pageTags")
            .iter()
            .filter_map(|t| {
                let page = page_id(t.get("pageId"))?;
                Some((
                    page,
                    Tag {
                        name: t.get("name")?.as_str()?.to_owned(),
                        timestamp_ms: ms(t.get("timestamp")),
                    },
                ))
            })
            .collect()
    }

    /// `orientation`.
    pub fn orientation(&self) -> Orientation {
        match self.value.get("orientation").and_then(Value::as_str) {
            Some("landscape") => Orientation::Landscape,
            _ => Orientation::Portrait,
        }
    }

    /// `sizeInBytes` (an approximate size, written as a string).
    pub fn size_in_bytes(&self) -> Option<u64> {
        match self.value.get("sizeInBytes")? {
            Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                s.parse().ok()
            }
            Value::Number(n) => n.as_u64(),
            _ => None,
        }
    }

    fn document_metadata(&self, key: &str) -> Option<&Value> {
        self.value.get("documentMetadata")?.get(key)
    }

    /// `documentMetadata.title`, if non-empty.
    pub fn document_title(&self) -> Option<DocName> {
        self.document_metadata("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(DocName::new)
    }

    /// `documentMetadata.authors`, non-empty strings only.
    pub fn document_authors(&self) -> Vec<DocName> {
        self.document_metadata("authors")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(DocName::new)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `coverPageNumber`.
    pub fn cover_page(&self) -> CoverPage {
        match self.value.get("coverPageNumber").and_then(int) {
            Some(0) => CoverPage::First,
            Some(n) if n > 0 => u32::try_from(n).map_or(CoverPage::LastOpened, CoverPage::Page),
            _ => CoverPage::LastOpened,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const P2: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    const P3: &str = "aaaaaaaa-0000-4000-8000-000000000003";
    const FOLDER: &str = "bbbbbbbb-0000-4000-8000-000000000001";

    fn page(s: &str) -> PageId {
        PageId(uuid::Uuid::parse_str(s).unwrap())
    }

    fn summary(c: &Content) -> Vec<(PageId, String, Option<String>, Option<u32>)> {
        c.pages()
            .into_iter()
            .map(|p| (p.id, p.idx, p.template, p.redir))
            .collect()
    }

    #[test]
    fn new_generation_metadata() {
        let bytes = format!(
            r#"{{"createdTime":"1767225600000","lastModified":"1767312000000","lastOpened":"1767398400000","lastOpenedPage":4,"new":false,"parent":"{FOLDER}","pinned":true,"source":"","type":"DocumentType","visibleName":"Synthetic notebook"}}"#
        );
        let m = Metadata::parse(bytes.as_bytes()).unwrap();
        assert_eq!(m.visible_name().as_str(), "Synthetic notebook");
        assert_eq!(
            m.parent(),
            Parent::Folder(DocId(uuid::Uuid::parse_str(FOLDER).unwrap()))
        );
        assert_eq!(m.kind(), DocKind::Document);
        assert!(m.pinned() && !m.deleted());
        assert_eq!(
            (m.created_ms(), m.last_modified_ms(), m.last_opened_ms()),
            (
                Some(1_767_225_600_000),
                Some(1_767_312_000_000),
                Some(1_767_398_400_000)
            )
        );
        assert_eq!(m.last_opened_page(), Some(4));
    }

    #[test]
    fn legacy_metadata_and_edge_values() {
        let legacy = br#"{"deleted":true,"lastModified":1767312000000,"lastOpened":"0","lastOpenedPage":-1,"metadatamodified":false,"modified":false,"parent":"trash","pinned":"true","synced":false,"type":"CollectionType","version":0,"visibleName":"Old"}"#;
        let m = Metadata::parse(legacy).unwrap();
        assert!(
            m.deleted(),
            "the legacy flag is read; the doc is still listed"
        );
        assert_eq!(m.parent(), Parent::Trash);
        assert_eq!(m.kind(), DocKind::Collection);
        assert!(!m.pinned(), "only JSON true counts");
        assert_eq!(
            m.last_modified_ms(),
            Some(1_767_312_000_000),
            "an integer time is read leniently [I]"
        );
        assert_eq!(
            (m.last_opened_ms(), m.last_opened_page(), m.created_ms()),
            (None, None, None)
        );
        let odd = Metadata::parse(
            br#"{"parent":"not-a-uuid","type":"TemplateType","createdTime":"12x","lastOpened":""}"#,
        )
        .unwrap();
        assert_eq!(
            (
                odd.parent(),
                odd.kind(),
                odd.created_ms(),
                odd.last_opened_ms()
            ),
            (Parent::Root, DocKind::Template, None, None)
        );
        assert_eq!(
            Metadata::parse(br#"{"type":"Mystery"}"#).unwrap().kind(),
            DocKind::Document
        );
        assert_eq!(Metadata::parse(b"{}").unwrap().visible_name().as_str(), "");
    }

    #[test]
    fn parse_keeps_the_exact_bytes_and_rejects_non_objects() {
        let bytes = b"{ \"visibleName\" : \"A\\u00e9\",\n  \"zeta\": [1, 2.50],  \"alpha\": {} }\n";
        assert_eq!(Metadata::parse(bytes).unwrap().to_bytes(), bytes);
        assert_eq!(Content::parse(bytes).unwrap().to_bytes(), bytes);
        for bad in [&b"[]"[..], b"\"x\"", b"{", b"", b"{\"a\":1}{"] {
            assert!(
                matches!(Metadata::parse(bad), Err(FormatError::Json)),
                "{bad:?}"
            );
            assert!(
                matches!(Content::parse(bad), Err(FormatError::Json)),
                "{bad:?}"
            );
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "16 MiB input is too slow under miri")]
    fn oversized_json_is_refused() {
        assert_eq!(
            MAX_JSON_BYTES,
            16 << 20,
            "the bound the parse-tree amplification is sized for"
        );
        let mut big = vec![b' '; MAX_JSON_BYTES];
        assert!(
            matches!(Metadata::parse(&big), Err(FormatError::Json)),
            "at the bound the input is parsed (whitespace is not an object)"
        );
        big.push(b' ');
        assert!(matches!(Metadata::parse(&big), Err(FormatError::TooLarge)));
        assert!(matches!(Content::parse(&big), Err(FormatError::TooLarge)));
    }

    #[test]
    fn v2_pages_are_live_entries_in_idx_then_id_order() {
        // JSON order is not reading order; P3 is deleted and shares P1's key (R3 §1.3.4).
        let bytes = format!(
            r#"{{"cPages":{{"pages":[
                {{"id":"{P2}","idx":{{"timestamp":"1:2","value":"bb"}},"template":{{"timestamp":"1:2","value":"P Grid small"}}}},
                {{"id":"{P3}","idx":{{"timestamp":"1:3","value":"ba"}},"deleted":{{"timestamp":"1:4","value":1}}}},
                {{"id":"{P1}","idx":{{"timestamp":"1:2","value":"ba"}},"redir":{{"timestamp":"1:2","value":12}}}},
                {{"id":"not-a-uuid","idx":{{"timestamp":"1:2","value":"aa"}}}}
            ]}},"fileType":"pdf","formatVersion":2}}"#
        );
        let c = Content::parse(bytes.as_bytes()).unwrap();
        assert_eq!(c.format_version(), 2);
        assert_eq!(c.file_type(), FileType::Pdf);
        assert_eq!(
            summary(&c),
            vec![
                (page(P1), "ba".to_owned(), None, Some(12)),
                (
                    page(P2),
                    "bb".to_owned(),
                    Some("P Grid small".to_owned()),
                    None
                ),
            ]
        );
        assert_eq!(
            c.to_bytes(),
            bytes.as_bytes(),
            "deleted entries stay in the bytes"
        );
    }

    #[test]
    fn equal_keys_order_by_page_id() {
        let bytes = format!(
            r#"{{"cPages":{{"pages":[{{"id":"{P2}","idx":{{"value":"ba"}}}},{{"id":"{P1}","idx":{{"value":"ba"}}}}]}}}}"#
        );
        let c = Content::parse(bytes.as_bytes()).unwrap();
        assert_eq!(
            c.pages().iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![page(P1), page(P2)]
        );
        assert_eq!(
            c.format_version(),
            2,
            "cPages without formatVersion is version 2"
        );
    }

    #[test]
    fn v1_pages_use_the_redirection_map() {
        let bytes = format!(
            r#"{{"fileType":"epub","formatVersion":1,"pages":["{P1}","bad","{P2}","{P3}"],"redirectionPageMap":[0,1,-1,2]}}"#
        );
        let c = Content::parse(bytes.as_bytes()).unwrap();
        let pages = summary(&c);
        assert_eq!(
            pages.iter().map(|p| (p.0, p.3)).collect::<Vec<_>>(),
            vec![(page(P1), Some(0)), (page(P2), None), (page(P3), Some(2))]
        );
        assert!(
            pages.windows(2).all(|w| w[0].1 < w[1].1),
            "synthetic keys keep array order: {pages:?}"
        );
        let pdf =
            Content::parse(format!(r#"{{"fileType":"pdf","pages":["{P1}","{P2}"]}}"#).as_bytes())
                .unwrap();
        assert_eq!(pdf.format_version(), 1);
        assert_eq!(
            pdf.pages().iter().map(|p| p.redir).collect::<Vec<_>>(),
            vec![Some(0), Some(1)],
            "no map: identity [I]"
        );
        let notebook =
            Content::parse(format!(r#"{{"fileType":"","pages":["{P1}"]}}"#).as_bytes()).unwrap();
        assert_eq!(notebook.file_type(), FileType::Notebook);
        assert_eq!(notebook.pages().first().map(|p| p.redir), Some(None));
    }

    #[test]
    fn many_v1_pages_still_sort_in_array_order() {
        let ids: Vec<String> = (0..700)
            .map(|i| format!("cccccccc-0000-4000-8000-{i:012}"))
            .collect();
        let list = ids
            .iter()
            .rev()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(",");
        let c = Content::parse(format!(r#"{{"fileType":"notebook","pages":[{list}]}}"#).as_bytes())
            .unwrap();
        let got: Vec<String> = c.pages().iter().map(|p| p.id.0.to_string()).collect();
        let want: Vec<String> = ids.iter().rev().cloned().collect();
        assert_eq!(got, want);
    }

    #[test]
    fn folders_and_minimal_contents() {
        let folder = Content::parse(b"{}").unwrap();
        assert_eq!(
            (
                folder.file_type(),
                folder.format_version(),
                folder.pages().len()
            ),
            (FileType::Unknown, 1, 0)
        );
        assert_eq!(
            (
                folder.orientation(),
                folder.cover_page(),
                folder.size_in_bytes()
            ),
            (Orientation::Portrait, CoverPage::LastOpened, None)
        );
        assert!(
            folder.tags().is_empty()
                && folder.page_tags().is_empty()
                && folder.document_authors().is_empty()
        );
        assert!(folder.document_title().is_none());
    }

    #[test]
    fn tags_in_both_encodings_and_page_tags() {
        let bytes = format!(
            r#"{{"tags":[{{"name":"Reading","timestamp":1767225600000}},"Legacy",{{"timestamp":5}},7],"pageTags":[{{"name":"Marked","pageId":"{P1}","timestamp":1767225600001}},{{"name":"Lost","pageId":"bad"}}]}}"#
        );
        let c = Content::parse(bytes.as_bytes()).unwrap();
        let tags: Vec<(String, Option<i64>)> = c
            .tags()
            .into_iter()
            .map(|t| (t.name, t.timestamp_ms))
            .collect();
        assert_eq!(
            tags,
            vec![
                ("Reading".to_owned(), Some(1_767_225_600_000)),
                ("Legacy".to_owned(), None)
            ]
        );
        let page_tags: Vec<(PageId, String, Option<i64>)> = c
            .page_tags()
            .into_iter()
            .map(|(p, t)| (p, t.name, t.timestamp_ms))
            .collect();
        assert_eq!(
            page_tags,
            vec![(page(P1), "Marked".to_owned(), Some(1_767_225_600_001))]
        );
    }

    #[test]
    fn document_fields() {
        let c = Content::parse(
            br#"{"coverPageNumber":0,"documentMetadata":{"title":"Placeholder Title","authors":["A. Writer","",3]},"orientation":"landscape","sizeInBytes":"123456"}"#,
        )
        .unwrap();
        assert_eq!(
            c.document_title().map(|t| t.as_str().to_owned()),
            Some("Placeholder Title".to_owned())
        );
        assert_eq!(
            c.document_authors()
                .iter()
                .map(|a| a.as_str())
                .collect::<Vec<_>>(),
            vec!["A. Writer"]
        );
        assert_eq!(
            (c.orientation(), c.cover_page(), c.size_in_bytes()),
            (Orientation::Landscape, CoverPage::First, Some(123_456))
        );
        let n = Content::parse(
            br#"{"coverPageNumber":-1,"sizeInBytes":7,"documentMetadata":{"title":""}}"#,
        )
        .unwrap();
        assert_eq!(
            (
                n.cover_page(),
                n.size_in_bytes(),
                n.document_title().is_none()
            ),
            (CoverPage::LastOpened, Some(7), true)
        );
        assert_eq!(
            Content::parse(br#"{"coverPageNumber":3}"#)
                .unwrap()
                .cover_page(),
            CoverPage::Page(3)
        );
    }

    #[test]
    fn new_flag_is_the_tablets_own_and_only_json_true_counts() {
        // The badge meaning belongs to the catalogue: this reader exposes the flag as parsed.
        let flag = |json: &[u8]| Metadata::parse(json).unwrap().is_new();
        assert!(flag(br#"{"new":true}"#));
        assert!(!flag(br#"{"new":false}"#));
        assert!(!flag(b"{}"), "missing reads as not new");
        assert!(!flag(br#"{"new":"true"}"#), "only JSON true counts");
        assert!(!flag(br#"{"new":1}"#), "only JSON true counts");
    }

    #[test]
    fn a_deleted_register_is_any_non_zero_number_or_true() {
        let deleted = ["1", "-1", "18446744073709551615", "0.5", "true"];
        let live = ["0", "0.0", "false", "\"1\"", "null"];
        for (value, want_live) in deleted
            .iter()
            .map(|v| (v, false))
            .chain(live.iter().map(|v| (v, true)))
        {
            let bytes = format!(
                r#"{{"cPages":{{"pages":[{{"id":"{P1}","idx":{{"value":"ba"}},"deleted":{{"timestamp":"1:4","value":{value}}}}}]}}}}"#
            );
            let c = Content::parse(bytes.as_bytes()).unwrap();
            assert_eq!(c.pages().len() == 1, want_live, "deleted.value = {value}");
        }
        let no_value = format!(
            r#"{{"cPages":{{"pages":[{{"id":"{P1}","deleted":{{"timestamp":"1:4"}}}}]}}}}"#
        );
        assert_eq!(
            Content::parse(no_value.as_bytes()).unwrap().pages().len(),
            1,
            "a register without a value is not a deletion"
        );
    }

    #[test]
    fn out_of_range_numbers_read_as_none() {
        let m = Metadata::parse(br#"{"createdTime":"99999999999999999999","lastModified":-5,"lastOpened":1.5,"lastOpenedPage":4294967296}"#).unwrap();
        assert_eq!(
            (
                m.created_ms(),
                m.last_modified_ms(),
                m.last_opened_ms(),
                m.last_opened_page()
            ),
            (None, None, None, None)
        );
        let neg = Metadata::parse(br#"{"createdTime":"-5","lastOpenedPage":2.5}"#).unwrap();
        assert_eq!(
            (neg.created_ms(), neg.last_opened_page()),
            (None, None),
            "only ASCII digits; only integral numbers"
        );
        let c = Content::parse(
            br#"{"sizeInBytes":-1,"coverPageNumber":4294967296,"formatVersion":-2}"#,
        )
        .unwrap();
        assert_eq!(
            (c.size_in_bytes(), c.cover_page(), c.format_version()),
            (None, CoverPage::LastOpened, 1)
        );
        assert_eq!(
            Content::parse(br#"{"sizeInBytes":"12a"}"#)
                .unwrap()
                .size_in_bytes(),
            None
        );
        let redir = format!(
            r#"{{"cPages":{{"pages":[{{"id":"{P1}","redir":{{"value":-1}}}},{{"id":"{P2}","redir":{{"value":4294967296}}}}]}}}}"#
        );
        assert_eq!(
            Content::parse(redir.as_bytes())
                .unwrap()
                .pages()
                .iter()
                .map(|p| p.redir)
                .collect::<Vec<_>>(),
            vec![None, None]
        );
    }

    #[test]
    fn integral_floats_count_as_integers() {
        let m = Metadata::parse(br#"{"lastOpenedPage":4.0}"#).unwrap();
        assert_eq!(m.last_opened_page(), Some(4));
        assert_eq!(
            Metadata::parse(br#"{"lastOpenedPage":-1.0}"#)
                .unwrap()
                .last_opened_page(),
            None
        );
        let cover = |json: &[u8]| Content::parse(json).unwrap().cover_page();
        assert_eq!(cover(br#"{"coverPageNumber":0.0}"#), CoverPage::First);
        assert_eq!(cover(br#"{"coverPageNumber":3.0}"#), CoverPage::Page(3));
        assert_eq!(cover(br#"{"coverPageNumber":-1.0}"#), CoverPage::LastOpened);
        assert_eq!(cover(br#"{"coverPageNumber":0.5}"#), CoverPage::LastOpened);
        assert_eq!(
            cover(br#"{"coverPageNumber":1e300}"#),
            CoverPage::LastOpened
        );
        let v2 = format!(
            r#"{{"cPages":{{"pages":[{{"id":"{P1}","idx":{{"value":"ba"}},"redir":{{"value":12.0}}}},{{"id":"{P2}","idx":{{"value":"bb"}},"redir":{{"value":12.5}}}}]}}}}"#
        );
        let redirs = |c: Content| c.pages().iter().map(|p| p.redir).collect::<Vec<_>>();
        assert_eq!(
            redirs(Content::parse(v2.as_bytes()).unwrap()),
            vec![Some(12), None]
        );
        let v1 = format!(
            r#"{{"fileType":"pdf","pages":["{P1}","{P2}","{P3}"],"redirectionPageMap":[0.0,-1.0,2.5]}}"#
        );
        assert_eq!(
            redirs(Content::parse(v1.as_bytes()).unwrap()),
            vec![Some(0), None, None]
        );
    }

    #[test]
    fn a_short_redirection_map_leaves_the_remaining_pages_unmapped() {
        let bytes = format!(
            r#"{{"fileType":"pdf","pages":["{P1}","{P2}","{P3}"],"redirectionPageMap":[0,1]}}"#
        );
        let c = Content::parse(bytes.as_bytes()).unwrap();
        assert_eq!(
            c.pages().iter().map(|p| p.redir).collect::<Vec<_>>(),
            vec![Some(0), Some(1), None],
            "a map entry that is missing is not an identity mapping [I]"
        );
    }

    #[test]
    fn a_repeated_key_reads_as_its_last_value() {
        // Pinned on purpose: a later typed parse that rejects duplicates must change this test.
        let bytes = br#"{"parent":"trash","visibleName":"A","parent":""}"#;
        let m = Metadata::parse(bytes).unwrap();
        assert_eq!(m.parent(), Parent::Root);
        assert_eq!(m.to_bytes(), bytes, "both copies stay in the bytes");
        let c = Content::parse(br#"{"fileType":"pdf","fileType":"epub"}"#).unwrap();
        assert_eq!(c.file_type(), FileType::Epub);
    }

    #[test]
    fn nesting_deeper_than_serde_json_allows_is_refused() {
        let deep = |depth: usize| format!(r#"{{"a":{}{}}}"#, "[".repeat(depth), "]".repeat(depth));
        assert!(Metadata::parse(deep(100).as_bytes()).is_ok());
        let objects = format!(r#"{{"a":{}0{}}}"#, r#"{"b":"#.repeat(200), "}".repeat(200));
        for bytes in [deep(200), objects] {
            assert!(matches!(
                Metadata::parse(bytes.as_bytes()),
                Err(FormatError::Json)
            ));
            assert!(matches!(
                Content::parse(bytes.as_bytes()),
                Err(FormatError::Json)
            ));
        }
    }

    /// RUSTSEC-2026-0650 (`raw_value_trigger`): the advisory's crashing input, well under
    /// `MAX_JSON_BYTES`, on a product thread's stack. The key is plain data here, so both files read it
    /// losslessly; with serde_json's `raw_value` feature on, 1.0.157 refuses it (1.0.154 aborted).
    #[test]
    #[cfg_attr(miri, ignore = "starts a child process")]
    fn rustsec_2026_0650_nested_raw_values_return_cleanly() {
        use crate::raw_value_trigger::{
            ADVISORY_LAYERS, by_feature, nest, on_parse_stack, ran_in_child,
        };
        if ran_in_child("json::tests::rustsec_2026_0650_nested_raw_values_return_cleanly") {
            return;
        }
        let input = nest(ADVISORY_LAYERS);
        assert!(input.len() <= MAX_JSON_BYTES, "the parse is reached");
        let read = on_parse_stack(move || {
            let bytes = input.as_bytes();
            (
                Metadata::parse(bytes).map(|m| m.to_bytes() == bytes),
                Content::parse(bytes).map(|c| c.to_bytes() == bytes),
            )
        });
        let refused = Err(FormatError::Json);
        assert_eq!(
            read,
            by_feature((Ok(true), Ok(true)), (refused.clone(), refused))
        );
    }

    #[test]
    fn a_number_beyond_f64_fails_the_whole_parse() {
        // Fails closed: one unrepresentable number anywhere refuses the file.
        let bytes = br#"{"cPages":{"pages":[]},"verticalScroll":1e400}"#;
        assert!(matches!(Content::parse(bytes), Err(FormatError::Json)));
        assert!(matches!(Metadata::parse(bytes), Err(FormatError::Json)));
    }
}
