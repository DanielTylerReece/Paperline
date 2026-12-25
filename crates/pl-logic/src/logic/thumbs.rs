// SPDX-License-Identifier: AGPL-3.0-or-later
//! Thumbnail URL grammar, cover pages, the image assets a page places, and the bookkeeping that
//! re-requests a thumbnail once the input it waited for arrives (Task E5; spec §8.3, CA49, CA57).
//!
//! URL grammar: `image://thumb/<doc>/<page id or cover>/<width>[/<rev>]`. The width is one of
//! three buckets (128, 256, 512); the optional revision only makes a re-requested thumbnail a new
//! URL (QML caches images by URL) and is ignored for rendering.
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use pl_format::ids::{DocId, Hash, PageId};
use pl_format::json::{Content, CoverPage, Metadata};
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::ItemView;
use pl_store::catalogue::CatalogueSnapshot;

/// The scheme and provider name every thumbnail URL starts with.
const PREFIX: &str = "image://thumb/";
/// The page segment of a document's cover.
const COVER: &str = "cover";
/// Length of a hyphenated UUID.
const UUID_LEN: usize = 36;

/// One thumbnail request, as parsed from its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThumbId {
    /// The document.
    pub doc: DocId,
    /// The page; `None` for the document's cover.
    pub page: Option<PageId>,
    /// The width in pixels, one of the buckets of [`width_bucket`].
    pub width: u32,
}

/// The thumbnail width for a wanted width: the smallest of 128, 256 and 512 that is at least
/// `px`, and 512 above that.
pub fn width_bucket(px: u32) -> u32 {
    match px {
        0..=128 => 128,
        129..=256 => 256,
        _ => 512,
    }
}

/// `image://thumb/<doc>/<page|cover>/<bucket of width>`.
pub fn thumb_url(doc: &DocId, page: Option<&PageId>, width: u32) -> String {
    let mut url = String::with_capacity(PREFIX.len() + 2 * UUID_LEN + 8);
    url.push_str(PREFIX);
    // Writing to a String cannot fail.
    let _ = write!(url, "{}/", doc.0.hyphenated());
    match page {
        Some(p) => {
            let _ = write!(url, "{}", p.0.hyphenated());
        }
        None => url.push_str(COVER),
    }
    let _ = write!(url, "/{}", width_bucket(width));
    url
}

/// [`thumb_url`] followed by `/<rev>` when `rev > 0` (the same string when 0).
pub fn thumb_url_rev(doc: &DocId, page: Option<&PageId>, width: u32, rev: u32) -> String {
    let mut url = thumb_url(doc, page, width);
    if rev > 0 {
        let _ = write!(url, "/{rev}");
    }
    url
}

/// A hyphenated UUID segment.
fn uuid_segment(s: &str) -> Option<uuid::Uuid> {
    if s.len() != UUID_LEN {
        return None;
    }
    uuid::Uuid::parse_str(s).ok()
}

/// A segment of 1 to `max_len` ASCII digits.
fn digits(s: &str, max_len: usize) -> Option<u64> {
    if s.is_empty() || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// The request in a thumbnail id (the part of the URL after `image://thumb/`):
/// `<doc>/<page|cover>/<width>[/<rev>]`, ids as hyphenated UUIDs, the width as ASCII digits
/// (clamped by [`width_bucket`]) and the optional revision as ASCII digits that fit a `u32`
/// (ignored). Anything else, including empty or extra segments, is `None`.
pub fn parse_thumb_id(id: &str) -> Option<ThumbId> {
    let mut parts = id.split('/');
    let (doc, page, width) = (parts.next()?, parts.next()?, parts.next()?);
    if let Some(rev) = parts.next() {
        u32::try_from(digits(rev, 10)?).ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    let doc = DocId(uuid_segment(doc)?);
    let page = match page {
        COVER => None,
        other => Some(PageId(uuid_segment(other)?)),
    };
    let width = u32::try_from(digits(width, 10)?).unwrap_or(u32::MAX);
    Some(ThumbId {
        doc,
        page,
        width: width_bucket(width),
    })
}

/// The page a document's cover shows: the first page (`coverPageNumber` 0), the 0-based page
/// `n` (`coverPageNumber` n), or the last opened page (`-1` or missing: the metadata's
/// `lastOpenedPage`, the first page without metadata), each held to the last page. `None` for a
/// document without pages.
pub fn cover_page(content: &Content, metadata: Option<&Metadata>) -> Option<PageId> {
    let pages = content.pages();
    let last = pages.len().checked_sub(1)?;
    let wanted = match content.cover_page() {
        CoverPage::First => 0,
        CoverPage::Page(n) => usize::try_from(n).unwrap_or(usize::MAX),
        CoverPage::LastOpened => metadata
            .and_then(Metadata::last_opened_page)
            .map_or(0, |p| usize::try_from(p).unwrap_or(usize::MAX)),
    };
    pages.get(wanted.min(last)).map(|p| p.id)
}

/// The image assets a page's `.rm` places, in any layer or group, each once, in the order they
/// first appear; empty when it does not parse (the render reports that). The walk of C9's private
/// `pl_render::thumbs::placed_assets`, de-duplicated.
pub fn placed_assets(rm: &[u8]) -> Vec<[u8; 16]> {
    let Ok(file) = RmFile::parse(rm) else {
        return Vec::new();
    };
    let Ok(scene) = file.scene() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for layer in scene.layers() {
        let mut stack = vec![layer.items.iter()];
        while let Some(top) = stack.last_mut() {
            match top.next() {
                None => {
                    stack.pop();
                }
                Some(ItemView::Group(group)) => stack.push(group.items.iter()),
                Some(ItemView::Image(item)) => {
                    if let Some(image) = &item.image
                        && seen.insert(image.asset)
                    {
                        out.push(image.asset);
                    }
                }
                Some(ItemView::Line(_) | ItemView::Glyph(_)) => {}
            }
        }
    }
    out
}

/// The image asset a file of `doc` holds: the asset id (the UUID's bytes) of a file named
/// `<doc>/…/<asset uuid>.png` or `.jpg` (E11's `image_bytes` rule); `None` for any other name or
/// another document's file.
pub fn image_asset_id(doc: &DocId, file_name: &str) -> Option<[u8; 16]> {
    let (head, rest) = file_name.split_at_checked(UUID_LEN)?;
    if uuid_segment(head)? != doc.0 {
        return None;
    }
    let rest = rest.strip_prefix('/')?;
    let leaf = rest.rsplit('/').next()?;
    let stem = leaf
        .strip_suffix(".png")
        .or_else(|| leaf.strip_suffix(".jpg"))?;
    Some(*uuid_segment(stem)?.as_bytes())
}

/// What a thumbnail that could not be drawn yet waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbWait {
    /// The document's payload (its `.rm`, PDF or image files are not cached).
    Payload,
    /// The page boxes (Info) of the PDF with this hash.
    Info(Hash),
}

/// How long an Info request may stay unanswered before a thumbnail that waits for it is
/// requested again (CA57).
pub const INFO_RETRY_MS: u64 = 30_000;
/// How many times [`ThumbRetry::refresh`] re-requests a document that waits for Info, until one of
/// its thumbnails is delivered.
const MAX_INFO_RETRIES: u8 = 3;
/// The most documents [`ThumbRetry`] remembers; past it the least recently touched is dropped.
const MAX_DOCS: usize = 4096;

/// One document's thumbnail bookkeeping.
struct Entry {
    /// Bumped whenever its thumbnails should be requested again (0: never).
    revision: u32,
    /// What its last failed thumbnail waits for, and since when.
    wait: Option<(ThumbWait, u64)>,
    /// Re-requests by `refresh` since its last delivered thumbnail.
    info_retries: u8,
    /// The document index its thumbnails delivered since the stamp was last cleared were drawn
    /// from (`stamp`): one for all of them, as `stamp` bumps the document when two differ.
    stamp: Option<Hash>,
    /// When it was last touched (a counter), for dropping the oldest.
    touched: u64,
}

/// Per-document revisions of thumbnails that wait for an input (CA57): a document's revision goes
/// up when what it waited for arrives (its payload, a PDF's Info, a retry time) or when the
/// document it was drawn from changed, so its thumbnail URL changes and QML requests it again.
/// Holds at most 4,096 documents; the least recently touched is dropped first. A dropped
/// document never gets back a revision it had (QML may still cache that URL): every document the
/// list does not hold is at a floor above every revision dropped so far, and starts from it when it
/// comes back.
#[derive(Default)]
pub struct ThumbRetry {
    /// By id: ordered, so every walk (and its cost) is the same in every run, and the lists it
    /// returns come out sorted.
    docs: BTreeMap<DocId, Entry>,
    clock: u64,
    /// The revision of a document the list does not hold: above every revision dropped so far.
    floor: u32,
}

impl ThumbRetry {
    /// The entry of `doc`, created if needed (dropping the least recently touched entry when full).
    fn entry(&mut self, doc: DocId) -> &mut Entry {
        self.clock += 1;
        let now = self.clock;
        if !self.docs.contains_key(&doc)
            && self.docs.len() >= MAX_DOCS
            && let Some(oldest) = self
                .docs
                .iter()
                .min_by_key(|(_, e)| e.touched)
                .map(|(d, _)| *d)
            && let Some(dropped) = self.docs.remove(&oldest)
            && dropped.revision >= self.floor
            && dropped.revision > 0
        {
            // Every document the list does not hold now sits above the dropped revision.
            self.floor = dropped.revision.saturating_add(1);
        }
        let floor = self.floor;
        let entry = self.docs.entry(doc).or_insert(Entry {
            revision: floor,
            wait: None,
            info_retries: 0,
            stamp: None,
            touched: now,
        });
        entry.touched = now;
        entry
    }

    /// Records that a thumbnail of `doc` failed for want of `wait` at `now_ms`.
    pub fn wait(&mut self, doc: DocId, wait: ThumbWait, now_ms: u64) {
        self.entry(doc).wait = Some((wait, now_ms));
    }

    /// Records that a thumbnail of `doc` was delivered: it waits for nothing, and `refresh` may
    /// retry it again later. Its revision is kept.
    pub fn delivered(&mut self, doc: &DocId) {
        if let Some(entry) = self.docs.get_mut(doc) {
            entry.wait = None;
            entry.info_retries = 0;
        }
    }

    /// `doc`'s payload arrived: `true` (and its revision goes up) when it waited for it.
    pub fn payload_ready(&mut self, doc: &DocId) -> bool {
        match self.docs.get_mut(doc) {
            Some(entry) if matches!(entry.wait, Some((ThumbWait::Payload, _))) => {
                entry.wait = None;
                bump(entry);
                true
            }
            _ => false,
        }
    }

    /// The Info of the PDF `pdf` arrived: the documents that waited for it, whose revisions go
    /// up (sorted by id).
    pub fn info_ready(&mut self, pdf: &Hash) -> Vec<DocId> {
        let mut out = Vec::new();
        for (doc, entry) in &mut self.docs {
            if matches!(entry.wait, Some((ThumbWait::Info(h), _)) if h == *pdf) {
                entry.wait = None;
                bump(entry);
                out.push(*doc);
            }
        }
        out
    }

    /// The documents whose Info wait is [`INFO_RETRY_MS`] old at `now_ms`, retried at most three
    /// times until one of their thumbnails is delivered: their revisions go up and the wait starts
    /// again (sorted by id).
    pub fn refresh(&mut self, now_ms: u64) -> Vec<DocId> {
        let mut out = Vec::new();
        for (doc, entry) in &mut self.docs {
            let Some((ThumbWait::Info(pdf), since)) = entry.wait else {
                continue;
            };
            if entry.info_retries < MAX_INFO_RETRIES
                && now_ms.saturating_sub(since) >= INFO_RETRY_MS
            {
                entry.info_retries += 1;
                entry.wait = Some((ThumbWait::Info(pdf), now_ms));
                bump(entry);
                out.push(*doc);
            }
        }
        out
    }

    /// Records the document index (`DocRow::index_hash`) a delivered thumbnail of `doc` was drawn
    /// from, read before its files were, against `current`, the document's index in the catalogue
    /// now (`None`: no longer there, and its stamp is dropped). The stamp is kept per document, for
    /// all of its thumbnails (a cover and a page, or two widths): when the new one or the one it
    /// replaces is not `current`, one of them is out of date, so the revision goes up and the stamp
    /// is cleared until the next delivery, as in [`content_changed`]. Checking the replaced stamp
    /// matters when the document changed between two of its thumbnails: the second, drawn from the
    /// new index, would otherwise leave nothing for a tick to notice. `true` when the revision went
    /// up.
    ///
    /// [`content_changed`]: ThumbRetry::content_changed
    pub fn stamp(&mut self, doc: DocId, index_hash: Hash, current: Option<Hash>) -> bool {
        let Some(current) = current else {
            if let Some(entry) = self.docs.get_mut(&doc) {
                entry.stamp = None;
            }
            return false;
        };
        let entry = self.entry(doc);
        let replaced = entry.stamp.replace(index_hash);
        if index_hash == current && replaced.is_none_or(|r| r == current) {
            return false;
        }
        entry.stamp = None;
        bump(entry);
        true
    }

    /// The documents whose index changed since a thumbnail was drawn from it (by [`stamp`]): their
    /// revisions go up and the stamp is cleared until the next delivery (sorted by id). A document
    /// no longer in `snapshot` loses its stamp. O(stamped × log documents).
    ///
    /// [`stamp`]: ThumbRetry::stamp
    pub fn content_changed(&mut self, snapshot: &CatalogueSnapshot) -> Vec<DocId> {
        let mut out = Vec::new();
        for (doc, entry) in &mut self.docs {
            let Some(stamp) = entry.stamp else {
                continue;
            };
            match snapshot.docs.binary_search_by(|d| d.id.cmp(doc)) {
                Ok(i) => {
                    if snapshot.docs.get(i).is_some_and(|d| d.index_hash != stamp) {
                        entry.stamp = None;
                        bump(entry);
                        out.push(*doc);
                    }
                }
                Err(_) => entry.stamp = None,
            }
        }
        out
    }

    /// `doc`'s revision: 0 when it never had to be requested again (or the floor above every
    /// revision dropped so far, for a document the list does not hold).
    pub fn revision(&self, doc: &DocId) -> u32 {
        self.docs.get(doc).map_or(self.floor, |e| e.revision)
    }
}

/// The next revision (never 0 again, so a bumped URL never falls back to the plain one).
fn bump(entry: &mut Entry) {
    entry.revision = entry.revision.checked_add(1).unwrap_or(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contract C0's vector document id.
    const DOC_TEST: DocId = DocId(uuid::Uuid::from_u128(
        0x1111_1111_2222_4333_8444_5555_5555_5555,
    ));
    const DOC: &str = "11111111-2222-4333-8444-555555555555";
    const P1: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const P2: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    const P3: &str = "aaaaaaaa-0000-4000-8000-000000000003";

    fn page(s: &str) -> PageId {
        PageId(uuid::Uuid::parse_str(s).unwrap())
    }

    /// A format-2 notebook `.content` with three pages and `coverPageNumber` = `cover` (absent for
    /// `None`).
    fn content(cover: Option<i64>) -> Content {
        let cover = cover.map_or(String::new(), |c| format!(r#""coverPageNumber":{c},"#));
        let entry = |id: &str, idx: &str| {
            format!(r#"{{"id":"{id}","idx":{{"timestamp":"1:2","value":"{idx}"}}}}"#)
        };
        let json = format!(
            r#"{{{cover}"fileType":"notebook","cPages":{{"pages":[{},{},{}]}}}}"#,
            entry(P2, "bb"),
            entry(P1, "ba"),
            entry(P3, "bc")
        );
        Content::parse(json.as_bytes()).unwrap()
    }

    fn metadata(last_opened_page: i64) -> Metadata {
        Metadata::parse(format!(r#"{{"lastOpenedPage":{last_opened_page},"type":"DocumentType","visibleName":"Synthetic"}}"#).as_bytes()).unwrap()
    }

    #[test]
    fn thumbnail_urls_follow_the_grammar() {
        assert_eq!(
            thumb_url(&DOC_TEST, None, 200),
            "image://thumb/11111111-2222-4333-8444-555555555555/cover/256"
        );
        assert_eq!(
            thumb_url(&DOC_TEST, Some(&page(P1)), 100),
            format!("image://thumb/{DOC}/{P1}/128")
        );
        assert_eq!(
            thumb_url_rev(&DOC_TEST, None, 200, 0),
            thumb_url(&DOC_TEST, None, 200)
        );
        assert_eq!(
            thumb_url_rev(&DOC_TEST, None, 200, 3),
            format!("{}/3", thumb_url(&DOC_TEST, None, 200))
        );
    }

    #[test]
    fn a_thumbnail_id_round_trips_and_anything_else_is_refused() {
        let paged = parse_thumb_id(&format!("{DOC}/{P1}/256")).unwrap();
        assert_eq!(
            paged,
            ThumbId {
                doc: DOC_TEST,
                page: Some(page(P1)),
                width: 256
            }
        );
        let cover = parse_thumb_id(&format!("{DOC}/cover/256")).unwrap();
        assert_eq!(
            cover,
            ThumbId {
                doc: DOC_TEST,
                page: None,
                width: 256
            }
        );
        let url = thumb_url(&cover.doc, cover.page.as_ref(), cover.width);
        assert_eq!(
            parse_thumb_id(url.strip_prefix("image://thumb/").unwrap()),
            Some(cover),
            "round trip"
        );
        assert_eq!(
            parse_thumb_id(&format!("{DOC}/cover/1000")).unwrap().width,
            512
        );
        assert_eq!(
            parse_thumb_id(&format!("{DOC}/cover/0")).unwrap().width,
            128
        );
        assert_eq!(
            parse_thumb_id(&format!("{DOC}/cover/256/3")),
            Some(cover),
            "the revision is ignored"
        );
        for bad in [
            "../x/cover/128".to_owned(),
            format!("{DOC}/cover"),
            format!("{DOC}/cover/abc"),
            format!("{DOC}/cover/256/x"),
            format!("{DOC}/cover/256/3/4"),
            format!("{DOC}/cover/256/"),
            format!("{DOC}//256"),
            format!("{DOC}/cover/-1"),
            format!("{DOC}/cover/256/99999999999"),
            format!("{DOC}/cover/256/4294967296"),
            format!("{DOC}/{}/256", &P1[..35]),
            format!("{{{DOC}}}/cover/256"),
            String::new(),
        ] {
            assert_eq!(parse_thumb_id(&bad), None, "{bad}");
        }
    }

    #[test]
    fn widths_fall_into_three_buckets() {
        for (px, bucket) in [
            (0, 128),
            (1, 128),
            (128, 128),
            (129, 256),
            (256, 256),
            (257, 512),
            (300, 512),
            (9999, 512),
            (u32::MAX, 512),
        ] {
            assert_eq!(width_bucket(px), bucket, "{px}");
        }
    }

    #[test]
    fn the_cover_is_the_first_the_numbered_or_the_last_opened_page() {
        assert_eq!(
            cover_page(&content(Some(0)), Some(&metadata(2))),
            Some(page(P1)),
            "reading order, not JSON order"
        );
        assert_eq!(cover_page(&content(Some(1)), None), Some(page(P2)));
        assert_eq!(
            cover_page(&content(Some(9)), None),
            Some(page(P3)),
            "held to the last page"
        );
        assert_eq!(
            cover_page(&content(Some(-1)), Some(&metadata(2))),
            Some(page(P3))
        );
        assert_eq!(
            cover_page(&content(None), Some(&metadata(1))),
            Some(page(P2))
        );
        assert_eq!(
            cover_page(&content(None), Some(&metadata(40))),
            Some(page(P3)),
            "held to the last page"
        );
        assert_eq!(
            cover_page(&content(None), Some(&metadata(-1))),
            Some(page(P1)),
            "never opened"
        );
        assert_eq!(
            cover_page(&content(None), None),
            Some(page(P1)),
            "no metadata"
        );
        let empty = Content::parse(br#"{"fileType":"epub","cPages":{"pages":[]}}"#).unwrap();
        assert_eq!(cover_page(&empty, Some(&metadata(0))), None);
    }

    #[test]
    fn image_assets_of_a_page() {
        let assets = placed_assets(&pl_format::fixtures::image_page(5));
        assert_eq!(assets.len(), 1);
        assert!(placed_assets(b"junk").is_empty());
        let asset = uuid::Uuid::from_bytes(assets[0]);
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{DOC}/{P1}/{asset}.png")),
            Some(assets[0])
        );
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{DOC}/{asset}.jpg")),
            Some(assets[0])
        );
        assert_eq!(image_asset_id(&DOC_TEST, &format!("{DOC}/{P1}.rm")), None);
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{P1}/{asset}.png")),
            None,
            "another document's image"
        );
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{DOC}/{P1}/not-a-uuid.png")),
            None
        );
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{DOC}/{asset}.gif")),
            None
        );
        assert_eq!(
            image_asset_id(&DOC_TEST, &format!("{DOC}{asset}.png")),
            None
        );
        assert_eq!(
            image_asset_id(&DOC_TEST, "é"),
            None,
            "short or non-ASCII names do not panic"
        );
    }

    #[test]
    fn a_thumbnail_waits_for_what_is_missing() {
        let (a, b, c) = (
            DocId(uuid::Uuid::from_u128(1)),
            DocId(uuid::Uuid::from_u128(2)),
            DocId(uuid::Uuid::from_u128(3)),
        );
        let (pdf, other) = (Hash::of(b"pdf one"), Hash::of(b"pdf two"));
        let mut retry = ThumbRetry::default();
        assert!(!retry.payload_ready(&a), "not waiting");
        assert_eq!(retry.revision(&a), 0);
        retry.wait(a, ThumbWait::Payload, 0);
        assert!(retry.payload_ready(&a));
        assert_eq!(retry.revision(&a), 1);
        assert!(!retry.payload_ready(&a), "the wait is over");
        assert_eq!(retry.revision(&a), 1);

        retry.wait(b, ThumbWait::Info(pdf), 0);
        retry.wait(c, ThumbWait::Info(other), 0);
        assert_eq!(retry.info_ready(&pdf), vec![b]);
        assert_eq!((retry.revision(&b), retry.revision(&c)), (1, 0));
        assert!(retry.info_ready(&pdf).is_empty());

        assert!(retry.refresh(INFO_RETRY_MS - 1).is_empty(), "too early");
        let mut now = INFO_RETRY_MS;
        for round in 1..=3 {
            assert_eq!(retry.refresh(now), vec![c], "round {round}");
            assert_eq!(retry.revision(&c), round);
            assert!(retry.refresh(now + 1).is_empty(), "the wait starts again");
            now += INFO_RETRY_MS;
        }
        assert!(retry.refresh(now).is_empty(), "at most three times");
        retry.delivered(&c);
        assert_eq!(retry.revision(&c), 3, "delivered keeps the revision");
        assert!(
            retry.refresh(now + INFO_RETRY_MS).is_empty(),
            "no longer waiting"
        );
        retry.wait(c, ThumbWait::Info(other), now);
        assert_eq!(
            retry.refresh(now + INFO_RETRY_MS),
            vec![c],
            "retries start over after a delivery"
        );
        assert_eq!(retry.revision(&c), 4);
    }

    #[test]
    fn a_document_whose_index_changed_since_its_thumbnail_is_requested_again() {
        use pl_format::ids::DocName;
        use pl_format::json::{DocKind, FileType, Parent};
        use pl_store::catalogue::{CatalogueSnapshot, DocRow, DocState};
        let row = |n: u128, index: &[u8]| DocRow {
            id: DocId(uuid::Uuid::from_u128(n)),
            index_hash: Hash::of(index),
            name: DocName::new("Synthetic"),
            parent: Parent::Root,
            kind: DocKind::Document,
            file_type: FileType::Notebook,
            pinned: false,
            deleted: false,
            page_count: 1,
            size_bytes: 1,
            created_ms: None,
            modified_ms: None,
            last_opened_ms: None,
            tags: vec![],
            page_tags: vec![],
            state: DocState::Ready,
            is_new: false,
            retry: None,
        };
        let snapshot = |docs: Vec<DocRow>| CatalogueSnapshot {
            generation: 1,
            root_hash: None,
            docs,
            last_full_sync_ms: Some(1),
        };
        let (a, b, gone) = (
            DocId(uuid::Uuid::from_u128(1)),
            DocId(uuid::Uuid::from_u128(2)),
            DocId(uuid::Uuid::from_u128(3)),
        );
        let mut retry = ThumbRetry::default();
        let current = |index: &[u8]| (Hash::of(index), Some(Hash::of(index)));
        for (doc, index) in [(a, b"a1"), (b, b"b1"), (gone, b"c1")] {
            let (drawn, now) = current(index);
            assert!(
                !retry.stamp(doc, drawn, now),
                "drawn from the current index"
            );
        }
        let first = snapshot(vec![row(1, b"a1"), row(2, b"b1")]);
        assert!(retry.content_changed(&first).is_empty(), "unchanged");
        let second = snapshot(vec![row(1, b"a2"), row(2, b"b1")]);
        assert_eq!(retry.content_changed(&second), vec![a]);
        assert_eq!((retry.revision(&a), retry.revision(&b)), (1, 0));
        assert!(
            retry.content_changed(&second).is_empty(),
            "once per change, until drawn again"
        );
        let (drawn, now) = current(b"a2");
        assert!(!retry.stamp(a, drawn, now));
        assert!(
            retry
                .content_changed(&snapshot(vec![row(1, b"a2"), row(2, b"b1"), row(3, b"c2")]))
                .is_empty(),
            "a document that left the snapshot lost its stamp"
        );
    }

    /// G80: one stamp serves every thumbnail of a document, so a stamp that replaces one no longer
    /// current bumps the document, as does one drawn from an index that changed meanwhile.
    #[test]
    fn a_stamp_bumps_its_document_when_it_or_the_one_it_replaces_is_out_of_date() {
        let (doc, other) = (
            DocId(uuid::Uuid::from_u128(1)),
            DocId(uuid::Uuid::from_u128(2)),
        );
        let (old, new) = (Hash::of(b"old"), Hash::of(b"new"));
        let mut retry = ThumbRetry::default();
        assert!(!retry.stamp(doc, old, Some(old)), "the first thumbnail");
        assert!(
            !retry.stamp(doc, old, Some(old)),
            "a second from the same index"
        );
        assert!(
            retry.stamp(doc, new, Some(new)),
            "the document changed before another thumbnail: the first is out of date"
        );
        assert_eq!(retry.revision(&doc), 1);
        assert_eq!(
            retry.docs[&doc].stamp, None,
            "cleared until the next delivery"
        );
        assert!(
            !retry.stamp(doc, new, Some(new)),
            "drawn again from the new index"
        );
        assert!(
            retry.stamp(doc, old, Some(new)),
            "drawn from an index that changed meanwhile"
        );
        assert_eq!(retry.revision(&doc), 2);
        assert!(!retry.stamp(doc, new, Some(new)));
        assert!(
            !retry.stamp(doc, new, None),
            "a document no longer in the catalogue"
        );
        assert_eq!(retry.docs[&doc].stamp, None, "loses its stamp");
        assert_eq!(retry.revision(&doc), 2, "and keeps its revision");
        assert!(!retry.stamp(other, new, None));
        assert!(!retry.docs.contains_key(&other), "nothing kept for it");
    }

    #[test]
    fn the_retry_list_is_bounded_and_drops_the_least_recently_touched() {
        let doc = |n: u128| DocId(uuid::Uuid::from_u128(n));
        let mut retry = ThumbRetry::default();
        retry.wait(doc(0), ThumbWait::Payload, 0);
        assert!(retry.payload_ready(&doc(0)));
        for n in 1..=5_000u128 {
            retry.wait(doc(n), ThumbWait::Payload, 0);
            if n % 1_000 == 0 {
                assert!(!retry.stamp(doc(0), Hash::of(b"kept"), Some(Hash::of(b"kept"))));
            }
            assert!(retry.docs.len() <= MAX_DOCS, "{n}");
        }
        assert_eq!(retry.docs.len(), MAX_DOCS);
        assert_eq!(retry.revision(&doc(0)), 1, "touched recently: kept");
        assert!(!retry.docs.contains_key(&doc(1)), "the oldest went first");
        assert!(retry.docs.contains_key(&doc(5_000)));
    }

    #[test]
    fn a_dropped_document_never_gets_back_a_revision_it_had() {
        let doc = |n: u128| DocId(uuid::Uuid::from_u128(n));
        let mut retry = ThumbRetry::default();
        retry.wait(doc(0), ThumbWait::Payload, 0);
        assert!(retry.payload_ready(&doc(0)));
        retry.wait(doc(0), ThumbWait::Payload, 0);
        assert!(retry.payload_ready(&doc(0)));
        assert_eq!(retry.revision(&doc(0)), 2);
        assert_eq!(
            retry.revision(&doc(99_999)),
            0,
            "nothing dropped yet: an unknown document is at 0"
        );
        // Push doc(0) out with 4,096 newer documents.
        for n in 1..=MAX_DOCS as u128 {
            retry.wait(doc(n), ThumbWait::Payload, 0);
        }
        assert!(!retry.docs.contains_key(&doc(0)), "dropped");
        let after = retry.revision(&doc(0));
        assert!(
            after > 2,
            "its URL never falls back to one QML may still cache: {after}"
        );
        // It comes back, waits, and moves on from there.
        retry.wait(doc(0), ThumbWait::Payload, 0);
        assert_eq!(
            retry.revision(&doc(0)),
            after,
            "coming back changes nothing"
        );
        assert!(retry.payload_ready(&doc(0)));
        assert_eq!(retry.revision(&doc(0)), after + 1);
    }
}
