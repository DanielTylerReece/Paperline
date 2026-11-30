// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.metadata` and `.content` text for fixtures, in the shapes R3 §1.2-1.3 and R2 §4.3 record.

use super::AUTHOR_A;
use super::rng::Rng;
use crate::ids::PageId;
use crate::json::Parent;
use serde_json::{Map, Value, json};

/// 2026-01-01T00:00:00Z in ms (the R2 §3.4 vector time); every fixture time is at or after it.
pub(crate) const BASE_MS: i64 = 1_767_225_600_000;

const WORDS: [&str; 15] = [
    "Alder", "Birch", "Cedar", "Dogwood", "Elm", "Fir", "Hemlock", "Juniper", "Larch", "Maple",
    "Oak", "Pine", "Spruce", "Willow", "Yew",
];

pub(crate) fn name(rng: &mut Rng, kind: &str) -> String {
    let word = WORDS
        .get(rng.below(WORDS.len() as u64) as usize)
        .copied()
        .unwrap_or("Alder");
    format!("{word} {kind} {:04}", rng.below(10_000))
}

/// `(created, modified)`: whole seconds within 300 days after BASE_MS; modified ≥ created.
pub(crate) fn times(rng: &mut Rng) -> (i64, i64) {
    let created = BASE_MS + 1000 * rng.below(300 * 86_400) as i64;
    (created, created + 1000 * rng.below(30 * 86_400) as i64)
}

pub(crate) struct Meta<'a> {
    pub(crate) name: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) parent: Parent,
    pub(crate) times: (i64, i64),
    pub(crate) pinned: bool,
    /// Documents carry `lastOpened`, `lastOpenedPage`, `new`, `source`; folders do not.
    pub(crate) document: bool,
    /// Legacy generation: adds `deleted`, `metadatamodified`, `modified`, `synced`, `version`.
    pub(crate) legacy: bool,
}

/// Keys in alphabetical order, compact, as rmfakecloud writes them (the R2 vector shape).
pub(crate) fn metadata(m: &Meta<'_>) -> Vec<u8> {
    let parent = match m.parent {
        Parent::Root => String::new(),
        Parent::Trash => "trash".to_owned(),
        Parent::Folder(id) => id.0.to_string(),
    };
    let mut o = Map::new();
    o.insert("createdTime".into(), m.times.0.to_string().into());
    if m.legacy {
        o.insert("deleted".into(), false.into());
    }
    o.insert("lastModified".into(), m.times.1.to_string().into());
    if m.document {
        o.insert("lastOpened".into(), "".into());
        o.insert("lastOpenedPage".into(), 0.into());
    }
    if m.legacy {
        o.insert("metadatamodified".into(), false.into());
        o.insert("modified".into(), false.into());
    }
    if m.document {
        o.insert("new".into(), false.into());
    }
    o.insert("parent".into(), parent.into());
    o.insert("pinned".into(), m.pinned.into());
    if m.document {
        o.insert("source".into(), "".into());
    }
    if m.legacy {
        o.insert("synced".into(), false.into());
    }
    o.insert("type".into(), m.kind.into());
    if m.legacy {
        o.insert("version".into(), 0.into());
    }
    o.insert("visibleName".into(), m.name.into());
    serde_json::to_vec(&Value::Object(o)).unwrap_or_default()
}

/// Tag encoding of a document (TAG-07).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagForm {
    NoTags,
    Objects,
    Strings,
}

impl TagForm {
    pub(crate) fn from_seed(seed: u64) -> TagForm {
        match seed % 3 {
            0 => TagForm::NoTags,
            1 => TagForm::Objects,
            _ => TagForm::Strings,
        }
    }
}

fn tags(form: TagForm, at: i64) -> Value {
    match form {
        TagForm::NoTags => json!([]),
        TagForm::Objects => {
            json!([{"name": "Reading", "timestamp": at}, {"name": "Synthetic", "timestamp": at + 1}])
        }
        TagForm::Strings => json!(["Reading", "Synthetic"]),
    }
}

fn page_tags(form: TagForm, first: Option<PageId>, at: i64) -> Value {
    match (form, first) {
        (TagForm::Objects, Some(p)) => {
            json!([{"name": "Marked", "pageId": p.0.to_string(), "timestamp": at}])
        }
        _ => json!([]),
    }
}

/// Base-26 digits needed for `n` positions (at least 1).
pub(crate) fn key_digits(n: usize) -> usize {
    let (mut digits, mut cap) = (1usize, 26usize);
    while cap < n {
        cap = cap.saturating_mul(26);
        digits += 1;
    }
    digits
}

/// Tablet-style page key of position `i`: `b` then `digits` letters (R3 §1.3.4: keys start at `ba`).
pub(crate) fn idx_key(mut i: usize, digits: usize) -> String {
    let mut out = vec![b'a'; digits + 1];
    if let Some(first) = out.first_mut() {
        *first = b'b';
    }
    for slot in out.iter_mut().skip(1).rev() {
        *slot = b'a' + (i % 26) as u8;
        i /= 26;
    }
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) struct PageRec {
    pub(crate) id: PageId,
    pub(crate) idx: String,
    pub(crate) template: &'static str,
    pub(crate) redir: Option<u32>,
    pub(crate) deleted: bool,
}

pub(crate) struct ContentSpec<'a> {
    pub(crate) file_type: &'a str,
    /// `cPages.original` / `originalPageCount`; -1 for notebooks.
    pub(crate) original: i64,
    pub(crate) tags: TagForm,
    pub(crate) title: Option<&'a str>,
    pub(crate) size: u64,
    /// Timestamp of the tags.
    pub(crate) at: i64,
}

fn document_metadata(title: Option<&str>) -> Value {
    title.map_or(
        json!({}),
        |t| json!({"authors": ["Placeholder Author"], "title": t}),
    )
}

/// formatVersion 2 (R3 §1.3.2-1.3.3).
pub(crate) fn content_v2(c: &ContentSpec<'_>, pages: &[PageRec]) -> Vec<u8> {
    let entries: Vec<Value> = pages
        .iter()
        .map(|p| {
            let mut e = Map::new();
            e.insert("id".into(), p.id.0.to_string().into());
            e.insert("idx".into(), json!({"timestamp": "1:2", "value": p.idx}));
            if let Some(r) = p.redir {
                e.insert("redir".into(), json!({"timestamp": "1:2", "value": r}));
            }
            e.insert(
                "template".into(),
                json!({"timestamp": "1:2", "value": p.template}),
            );
            if p.deleted {
                e.insert("deleted".into(), json!({"timestamp": "1:3", "value": 1}));
            }
            Value::Object(e)
        })
        .collect();
    let first = pages.iter().find(|p| !p.deleted).map(|p| p.id);
    let live = pages.iter().filter(|p| !p.deleted).count();
    let last_opened = first.map(|p| p.0.to_string()).unwrap_or_default();
    let original_ts = if c.original < 0 { "0:0" } else { "1:1" };
    let cover = if c.file_type == "notebook" { 0 } else { -1 };
    let value = json!({
        "cPages": {
            "lastOpened": {"timestamp": "1:1", "value": last_opened},
            "original": {"timestamp": original_ts, "value": c.original},
            "pages": entries,
            "uuids": [{"first": AUTHOR_A.to_string(), "second": 1}]
        },
        "coverPageNumber": cover,
        "customZoomCenterX": 0,
        "customZoomCenterY": 936,
        "customZoomOrientation": "portrait",
        "customZoomPageHeight": 1872,
        "customZoomPageWidth": 1404,
        "customZoomScale": 1,
        "documentMetadata": document_metadata(c.title),
        "extraMetadata": {"LastPen": "Ballpointv2", "LastTool": "Ballpointv2"},
        "fileType": c.file_type,
        "fontName": "",
        "formatVersion": 2,
        "lineHeight": -1,
        "margins": 125,
        "orientation": "portrait",
        "pageCount": live,
        "pageTags": page_tags(c.tags, first, c.at),
        "sizeInBytes": c.size.to_string(),
        "tags": tags(c.tags, c.at),
        "textAlignment": "justify",
        "textScale": 1,
        "zoomMode": "bestFit"
    });
    serde_json::to_vec(&value).unwrap_or_default()
}

/// formatVersion 1: `pages[]` and `redirectionPageMap` (R3 §1.3.1).
pub(crate) fn content_v1(c: &ContentSpec<'_>, pages: &[PageId]) -> Vec<u8> {
    let ids: Vec<String> = pages.iter().map(|p| p.0.to_string()).collect();
    let map: Vec<usize> = (0..pages.len()).collect();
    let value = json!({
        "coverPageNumber": -1,
        "documentMetadata": document_metadata(c.title),
        "extraMetadata": {},
        "fileType": c.file_type,
        "fontName": "",
        "formatVersion": 1,
        "lineHeight": -1,
        "margins": 125,
        "orientation": "portrait",
        "originalPageCount": c.original,
        "pageCount": pages.len(),
        "pages": ids,
        "redirectionPageMap": map,
        "sizeInBytes": c.size.to_string(),
        "tags": tags(c.tags, c.at),
        "textScale": 1
    });
    serde_json::to_vec(&value).unwrap_or_default()
}

/// The minimal content rmfakecloud writes for a new upload (R2 §4.3).
pub(crate) fn content_upload(file_type: &str) -> Vec<u8> {
    let value = json!({
        "dummyDocument": false,
        "extraMetadata": {"LastPen": "Finelinerv2", "LastTool": "Finelinerv2", "ThicknessScale": "", "LastFinelinerv2Size": "1"},
        "fileType": file_type, "fontName": "", "lastOpenedPage": 0, "lineHeight": -1, "margins": 180,
        "orientation": "portrait", "pageCount": 0, "pages": [], "textScale": 1,
        "transform": {"m11": 1, "m12": 0, "m13": 0, "m21": 0, "m22": 1, "m23": 0, "m31": 0, "m32": 0, "m33": 1}
    });
    serde_json::to_vec(&value).unwrap_or_default()
}
