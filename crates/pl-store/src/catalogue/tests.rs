// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests of the catalogue (`pl_store::catalogue`).

use super::*;
use crate::paths::{AccountKey, Paths};
use std::os::unix::fs::PermissionsExt;

/// The synthetic fixture authors of contract C0.
const AUTHOR_A: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000a);
const AUTHOR_B: uuid::Uuid = uuid::Uuid::from_u128(0x5a5a5a5a_0000_4000_8000_00000000000b);

fn account() -> (tempfile::TempDir, AccountPaths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::for_tests(dir.path()).account_dir(&AccountKey::derive(
        "https://cloud.example.test",
        "user-0001",
    ));
    (dir, paths)
}

fn id(n: u128) -> DocId {
    DocId(uuid::Uuid::from_u128(n))
}

fn page_id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

/// The rows B4 extracts from this synthetic `.metadata` (no `new` flag: tests that need it set `is_new`).
fn metadata(name: &str, parent: &str, kind: &str) -> MetadataRows {
    MetadataRows::from(
        &Metadata::parse(
            format!(
                r#"{{"visibleName":"{name}","type":"{kind}","parent":"{parent}","createdTime":"1690000000000","lastModified":"1700000000000","lastOpened":"1700000001000","lastOpenedPage":3,"pinned":true}}"#
            )
            .as_bytes(),
        )
        .unwrap(),
    )
}

/// The rows B4 extracts from this synthetic `.content`.
fn content(pages: u32, tags: &[&str], page_tags: &[(u32, &str)]) -> ContentRows {
    let pages: Vec<String> = (0..pages)
        .map(|i| {
            format!(
                r#"{{"id":"{}","idx":{{"timestamp":"1:2","value":"a{i:06}"}}}}"#,
                page_id(i)
            )
        })
        .collect();
    let tags: Vec<String> = tags
        .iter()
        .map(|t| format!(r#"{{"name":"{t}","timestamp":1}}"#))
        .collect();
    let page_tags: Vec<String> = page_tags
        .iter()
        .map(|(p, t)| {
            format!(
                r#"{{"name":"{t}","pageId":"{}","timestamp":1}}"#,
                page_id(*p)
            )
        })
        .collect();
    ContentRows::from(
        &Content::parse(
            format!(
                r#"{{"fileType":"notebook","formatVersion":2,"cPages":{{"pages":[{}]}},"tags":[{}],"pageTags":[{}]}}"#,
                pages.join(","),
                tags.join(","),
                page_tags.join(",")
            )
            .as_bytes(),
        )
        .unwrap(),
    )
}

/// `doc(n, name)` whose `.metadata` carries the tablet's `new` flag.
fn flagged_new(n: u128, name: &str) -> DocUpsert {
    let mut d = doc(n, name);
    if let Some(meta) = d.metadata.as_mut() {
        meta.is_new = true;
    }
    d
}

fn files(n: u128) -> Vec<FileRow> {
    vec![
        FileRow {
            name: format!("{}.metadata", id(n).0),
            hash: Hash::of(format!("m{n}").as_bytes()),
            size: 300,
            cached: false,
        },
        FileRow {
            name: format!("{}.content", id(n).0),
            hash: Hash::of(format!("c{n}").as_bytes()),
            size: 700,
            cached: false,
        },
    ]
}

fn doc(n: u128, name: &str) -> DocUpsert {
    DocUpsert {
        id: id(n),
        index_hash: Hash::of(name.as_bytes()),
        files: files(n),
        metadata: Some(metadata(name, "", "DocumentType")),
        content: Some(content(2, &["work"], &[(1, "star")])),
        state: DocState::MetadataOnly,
        retry: None,
    }
}

fn folder(n: u128, name: &str, parent: &str) -> DocUpsert {
    DocUpsert {
        id: id(n),
        index_hash: Hash::of(name.as_bytes()),
        files: files(n),
        metadata: Some(metadata(name, parent, "CollectionType")),
        content: None,
        state: DocState::Ready,
        retry: None,
    }
}

fn change(generation: i64, upserts: Vec<DocUpsert>, removed: Vec<DocId>) -> GenerationChange {
    GenerationChange {
        root: RootRow {
            hash: Some(Hash::of(&generation.to_le_bytes())),
            generation,
            schema: 4,
            fetched_ms: 1_700_000_000_000 + generation,
        },
        upserts,
        removed,
    }
}

fn row(snap: &CatalogueSnapshot, n: u128) -> &DocRow {
    snap.docs.iter().find(|d| d.id == id(n)).unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn raw(paths: &AccountPaths) -> rusqlite::Connection {
    rusqlite::Connection::open(&paths.catalogue).unwrap()
}

fn count_for(paths: &AccountPaths, table: &str, doc: u128) -> i64 {
    raw(paths)
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE doc_id = ?1"),
            [id(doc).0.as_bytes()],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn open_creates_a_private_wal_catalogue() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(!store.was_rebuilt());
    assert_eq!(mode(&paths.data_dir), 0o700);
    assert_eq!(mode(&paths.blobs), 0o700);
    assert_eq!(mode(&paths.catalogue), 0o600);
    assert_eq!(mode(&suffixed(&paths.catalogue, "-wal")), 0o600);
    assert_eq!(mode(&suffixed(&paths.catalogue, "-shm")), 0o600);
    assert_eq!(store.pragma("synchronous").unwrap(), 1, "NORMAL");
    assert_eq!(store.pragma("foreign_keys").unwrap(), 1);
    let journal: String = raw(&paths)
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
}

#[test]
fn schema_version_is_the_number_of_migrations() {
    assert_eq!(
        usize::try_from(SCHEMA_VERSION).unwrap(),
        writer::MIGRATIONS.len()
    );
    let (_dir, paths) = account();
    drop(StoreHandle::open(&paths).unwrap());
    let version: i64 = raw(&paths)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, i64::from(SCHEMA_VERSION));
}

#[test]
fn a_new_catalogue_is_empty() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let snap = store.snapshot();
    assert_eq!(snap.generation, 0);
    assert!(snap.root_hash.is_none());
    assert!(snap.docs.is_empty());
    assert!(snap.last_full_sync_ms.is_none());
    assert!(store.root().unwrap().is_none());
}

#[test]
fn apply_generation_publishes_every_field() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(7, vec![doc(1, "Notes")], vec![]))
        .unwrap();
    let snap = store.snapshot();
    assert_eq!(snap.generation, 7);
    assert_eq!(snap.root_hash, Some(Hash::of(&7i64.to_le_bytes())));
    assert_eq!(snap.last_full_sync_ms, Some(1_700_000_000_007));
    assert_eq!(snap.docs.len(), 1);
    let d = row(&snap, 1);
    assert_eq!(d.index_hash, Hash::of(b"Notes"));
    assert_eq!(d.name.as_str(), "Notes");
    assert_eq!(d.parent, Parent::Root);
    assert_eq!(d.kind, DocKind::Document);
    assert_eq!(d.file_type, FileType::Notebook);
    assert!(d.pinned);
    assert!(!d.deleted);
    assert_eq!(d.page_count, 2);
    assert_eq!(d.size_bytes, 1000);
    assert_eq!(d.created_ms, Some(1_690_000_000_000));
    assert_eq!(d.modified_ms, Some(1_700_000_000_000));
    assert_eq!(d.last_opened_ms, Some(1_700_000_001_000));
    assert_eq!(d.tags, vec!["work".to_owned()]);
    assert_eq!(
        d.page_tags,
        vec![(
            PageId(uuid::Uuid::parse_str(&page_id(1)).unwrap()),
            "star".to_owned()
        )]
    );
    assert_eq!(d.state, DocState::MetadataOnly);
    assert!(!d.is_new, "its .metadata has no `new` flag");
    assert_eq!(store.root().unwrap(), Some(change(7, vec![], vec![]).root));
}

#[test]
fn files_of_lists_the_index_and_reports_the_cache_live() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "Notes")], vec![]))
        .unwrap();
    let names: Vec<String> = store
        .files_of(id(1))
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(
        names,
        vec![
            format!("{}.content", id(1).0),
            format!("{}.metadata", id(1).0)
        ]
    );
    assert!(store.files_of(id(1)).unwrap().iter().all(|f| !f.cached));
    BlobCache::open(&paths.blobs)
        .unwrap()
        .put_verified(&Hash::of(b"c1"), b"c1")
        .unwrap();
    let files = store.files_of(id(1)).unwrap();
    assert!(
        files
            .iter()
            .find(|f| f.name.ends_with(".content"))
            .unwrap()
            .cached
    );
    assert!(
        !files
            .iter()
            .find(|f| f.name.ends_with(".metadata"))
            .unwrap()
            .cached
    );
    assert!(store.files_of(id(99)).unwrap().is_empty());
}

#[test]
fn a_failed_generation_changes_nothing() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "Kept")], vec![]))
        .unwrap();
    let pages = store.pragma("page_count").unwrap();
    store
        .exec(&format!("PRAGMA max_page_count = {pages}"))
        .unwrap();
    let big: Vec<DocUpsert> = (10..400)
        .map(|n| {
            let mut d = doc(n, "Filler");
            d.content = Some(content(200, &[], &[]));
            d
        })
        .collect();
    let err = store
        .apply_generation(change(2, big, vec![id(1)]))
        .unwrap_err();
    assert!(
        matches!(&err, StoreError::Sqlite(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)),
        "{err:?}"
    );
    let snap = store.snapshot();
    assert_eq!(snap.generation, 1);
    assert_eq!(snap.docs.len(), 1);
    assert_eq!(row(&snap, 1).name.as_str(), "Kept");
    assert_eq!(store.root().unwrap().map(|r| r.generation), Some(1));
    store.exec("PRAGMA max_page_count = 1073741823").unwrap();
    store
        .apply_generation(change(2, vec![doc(2, "Later")], vec![]))
        .unwrap();
    assert_eq!(store.snapshot().docs.len(), 2);
}

#[test]
fn removed_documents_lose_every_row() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "A"), doc(2, "B")], vec![]))
        .unwrap();
    store
        .record_local_open(id(1), 0, 1_800_000_000_000)
        .unwrap();
    store
        .apply_generation(change(2, vec![], vec![id(1)]))
        .unwrap();
    assert_eq!(
        store
            .snapshot()
            .docs
            .iter()
            .map(|d| d.id)
            .collect::<Vec<_>>(),
        vec![id(2)]
    );
    assert!(store.files_of(id(1)).unwrap().is_empty());
    for table in ["files", "pages", "doc_tags", "page_tags", "local_open"] {
        assert_eq!(count_for(&paths, table, 1), 0, "{table}");
    }
    assert_eq!(count_for(&paths, "pages", 2), 2);
}

#[test]
fn an_upsert_without_metadata_or_content_keeps_the_previous_values() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "Notes")], vec![]))
        .unwrap();
    let mut bare = doc(1, "ignored");
    bare.metadata = None;
    bare.content = None;
    bare.index_hash = Hash::of(b"new index");
    bare.state = DocState::DownloadFailed;
    store
        .apply_generation(change(2, vec![bare], vec![]))
        .unwrap();
    let snap = store.snapshot();
    let d = row(&snap, 1);
    assert_eq!(d.name.as_str(), "Notes");
    assert_eq!(d.page_count, 2);
    assert_eq!(d.tags, vec!["work".to_owned()]);
    assert_eq!(d.index_hash, Hash::of(b"new index"));
    assert_eq!(d.state, DocState::DownloadFailed);
}

#[test]
fn a_first_upsert_without_metadata_gets_neutral_values() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let mut bare = doc(1, "x");
    bare.metadata = None;
    bare.content = None;
    bare.state = DocState::Quarantined;
    store
        .apply_generation(change(1, vec![bare], vec![]))
        .unwrap();
    let snap = store.snapshot();
    let d = row(&snap, 1);
    assert_eq!(
        d.state,
        DocState::Quarantined,
        "the placeholder row carries the badge state (CA21)"
    );
    assert_eq!(d.name.as_str(), "");
    assert_eq!(d.parent, Parent::Root);
    assert_eq!(d.kind, DocKind::Document);
    assert_eq!(d.file_type, FileType::Unknown);
    assert_eq!(d.page_count, 0);
    assert!(!d.pinned);
    assert!(d.tags.is_empty());
    assert_eq!(d.last_opened_ms, None);
}

#[test]
fn every_doc_state_round_trips_and_downloading_resets_on_open() {
    let (_dir, paths) = account();
    let states = [
        DocState::MetadataOnly,
        DocState::Downloading { done: 3, total: 7 },
        DocState::Ready,
        DocState::DownloadFailed,
        DocState::Quarantined,
        DocState::NewerFormat,
        DocState::Incomplete,
        DocState::Archived,
    ];
    {
        let store = StoreHandle::open(&paths).unwrap();
        let docs = (1..=states.len() as u128).map(|n| doc(n, "D")).collect();
        store.apply_generation(change(1, docs, vec![])).unwrap();
        for (n, s) in (1u128..).zip(states) {
            store.set_doc_state(id(n), s).unwrap();
        }
        let snap = store.snapshot();
        for (n, s) in (1u128..).zip(states) {
            assert_eq!(row(&snap, n).state, s);
        }
    }
    let snap = StoreHandle::open(&paths).unwrap().snapshot();
    for (n, s) in (1u128..).zip(states) {
        let expected = if matches!(s, DocState::Downloading { .. }) {
            DocState::MetadataOnly
        } else {
            s
        };
        assert_eq!(row(&snap, n).state, expected);
    }
}

#[test]
fn state_and_open_records_for_unknown_documents_are_ignored() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let ticks = store.subscribe();
    store.set_doc_state(id(5), DocState::Ready).unwrap();
    store.record_local_open(id(5), 1, 1).unwrap();
    assert!(store.snapshot().docs.is_empty());
    assert!(
        ticks.try_recv().is_err(),
        "nothing changed, nothing published"
    );
}

#[test]
fn record_local_open_is_local_only() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "A")], vec![]))
        .unwrap();
    store
        .record_local_open(id(1), 4, 1_800_000_000_000)
        .unwrap();
    assert_eq!(
        row(&store.snapshot(), 1).last_opened_ms,
        Some(1_800_000_000_000)
    );
    store
        .record_local_open(id(1), 5, 1_600_000_000_000)
        .unwrap();
    assert_eq!(
        row(&store.snapshot(), 1).last_opened_ms,
        Some(1_800_000_000_000),
        "an older local record never wins"
    );
    let conn = raw(&paths);
    let server: Option<i64> = conn
        .query_row(
            "SELECT server_opened_ms FROM documents WHERE id = ?1",
            [id(1).0.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        server,
        Some(1_700_000_001_000),
        "the server value is untouched (LIB-16)"
    );
    let local: (i64, i64) = conn
        .query_row(
            "SELECT page, opened_ms FROM local_open WHERE doc_id = ?1",
            [id(1).0.as_bytes()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(local, (4, 1_800_000_000_000));
}

#[test]
fn the_tablets_new_flag_shows_until_the_document_is_opened_here() {
    let (_dir, paths) = account();
    {
        let store = StoreHandle::open(&paths).unwrap();
        store
            .apply_generation(change(
                1,
                vec![doc(1, "Written on the tablet"), flagged_new(2, "Arrived")],
                vec![],
            ))
            .unwrap();
        let snap = store.snapshot();
        assert!(!row(&snap, 1).is_new, "no `new` flag in its .metadata");
        assert!(
            row(&snap, 2).is_new,
            "the tablet's own flag, from the first sync on (#16)"
        );
        store
            .record_local_open(id(2), 0, 1_800_000_000_000)
            .unwrap();
        assert!(
            !row(&store.snapshot(), 2).is_new,
            "opening it here clears the badge locally"
        );
        store
            .apply_generation(change(
                2,
                vec![
                    flagged_new(3, "Also new"),
                    flagged_new(2, "Arrived, renamed"),
                ],
                vec![],
            ))
            .unwrap();
        assert!(
            !row(&store.snapshot(), 2).is_new,
            "still flagged on the server, but opened here"
        );
    }
    let snap = StoreHandle::open(&paths).unwrap().snapshot();
    assert!(!row(&snap, 2).is_new);
    assert!(row(&snap, 3).is_new, "persists across restarts");
    let server: i64 = raw(&paths)
        .query_row(
            "SELECT server_new FROM documents WHERE id = ?1",
            [id(2).0.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        server, 1,
        "the server's flag is stored as read; opening here writes nothing back (LIB-16)"
    );
}

#[test]
fn a_retry_time_is_kept_with_its_failure_and_cleared_by_any_other_state() {
    let (_dir, paths) = account();
    let retry = DocRetry {
        after_ms: 1_800_000_060_000,
        delay_ms: 60_000,
    };
    let failed = |n: u128| {
        let mut d = doc(n, "Failed");
        d.state = DocState::DownloadFailed;
        d.retry = Some(retry);
        d
    };
    {
        let store = StoreHandle::open(&paths).unwrap();
        store
            .apply_generation(change(1, vec![failed(1), failed(2)], vec![]))
            .unwrap();
        assert_eq!(row(&store.snapshot(), 1).retry, Some(retry));
    }
    let store = StoreHandle::open(&paths).unwrap();
    assert_eq!(
        row(&store.snapshot(), 1).retry,
        Some(retry),
        "persists across restarts"
    );
    store.set_doc_state(id(1), DocState::Ready).unwrap();
    assert_eq!(
        row(&store.snapshot(), 1).retry,
        None,
        "any state but DownloadFailed clears it"
    );
    store
        .set_doc_state(id(1), DocState::DownloadFailed)
        .unwrap();
    assert_eq!(
        row(&store.snapshot(), 1).retry,
        None,
        "set_doc_state never schedules a retry"
    );
    store
        .apply_generation(change(2, vec![doc(2, "Fixed")], vec![]))
        .unwrap();
    assert_eq!(
        row(&store.snapshot(), 2).retry,
        None,
        "an upsert without a retry clears it (reset on success)"
    );
    let raw_retry: (Option<i64>, Option<i64>) = raw(&paths)
        .query_row(
            "SELECT retry_after_ms, retry_delay_ms FROM documents WHERE id = ?1",
            [id(2).0.as_bytes()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(raw_retry, (None, None));
}

#[test]
fn the_new_flag_follows_the_latest_metadata() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![flagged_new(1, "Fresh")], vec![]))
        .unwrap();
    assert!(row(&store.snapshot(), 1).is_new);
    let mut bare = doc(1, "ignored");
    bare.metadata = None;
    store
        .apply_generation(change(2, vec![bare], vec![]))
        .unwrap();
    assert!(
        row(&store.snapshot(), 1).is_new,
        "an upsert without metadata keeps the stored flag"
    );
    store
        .apply_generation(change(3, vec![doc(1, "Opened on the tablet")], vec![]))
        .unwrap();
    assert!(
        !row(&store.snapshot(), 1).is_new,
        "the tablet cleared its flag"
    );
}

#[test]
fn orphans_and_folder_cycles_are_shown_at_root() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let f = |n: u128| id(n).0.to_string();
    let with_parent = |n: u128, name: &str, parent: &str| {
        let mut d = doc(n, name);
        d.metadata = Some(metadata(name, parent, "DocumentType"));
        d
    };
    store
        .apply_generation(change(
            1,
            vec![
                doc(1, "A document"),
                folder(2, "Folder", ""),
                folder(3, "X", &f(4)),
                folder(4, "Y", &f(3)),
                with_parent(5, "Under a document", &f(1)),
                with_parent(6, "In folder", &f(2)),
                with_parent(7, "Orphan", &f(99)),
                with_parent(8, "Trashed", "trash"),
            ],
            vec![],
        ))
        .unwrap();
    let snap = store.snapshot();
    assert_eq!(row(&snap, 6).parent, Parent::Folder(id(2)));
    assert_eq!(
        row(&snap, 5).parent,
        Parent::Root,
        "a document is not a folder"
    );
    assert_eq!(row(&snap, 7).parent, Parent::Root, "missing folder");
    assert_eq!(row(&snap, 3).parent, Parent::Root, "cycle X -> Y -> X");
    assert_eq!(row(&snap, 4).parent, Parent::Root, "cycle Y -> X -> Y");
    assert_eq!(row(&snap, 8).parent, Parent::Trash);
    store
        .apply_generation(change(2, vec![folder(99, "Late folder", "")], vec![]))
        .unwrap();
    assert_eq!(
        row(&store.snapshot(), 7).parent,
        Parent::Folder(id(99)),
        "the stored parent is kept"
    );
}

#[test]
fn subscribers_get_one_pending_tick_and_the_latest_snapshot() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let ticks = store.subscribe();
    store
        .apply_generation(change(1, vec![doc(1, "A")], vec![]))
        .unwrap();
    store
        .apply_generation(change(2, vec![doc(2, "B")], vec![]))
        .unwrap();
    assert!(ticks.try_recv().is_ok());
    assert!(
        ticks.try_recv().is_err(),
        "bounded 1: one tick for both publishes"
    );
    assert_eq!(
        store.snapshot().generation,
        2,
        "the reader loads the newest snapshot"
    );
    drop(ticks);
    store.apply_generation(change(3, vec![], vec![])).unwrap();
    assert_eq!(
        store.snapshot().generation,
        3,
        "a dropped subscriber is pruned, not an error"
    );
}

#[test]
fn snapshots_stay_consistent_while_another_thread_writes() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let writer = {
        let store = store.clone();
        std::thread::spawn(move || {
            for g in 1..=50i64 {
                store
                    .apply_generation(change(g, vec![doc(g as u128, "D")], vec![]))
                    .unwrap();
            }
        })
    };
    let mut last = 0;
    loop {
        let snap = store.snapshot();
        assert!(snap.generation >= last, "generations never go back");
        assert_eq!(
            i64::try_from(snap.docs.len()).unwrap(),
            snap.generation,
            "never a half-applied generation"
        );
        last = snap.generation;
        if last == 50 || writer.is_finished() {
            break;
        }
    }
    writer.join().unwrap();
    assert_eq!(store.snapshot().generation, 50);
}

#[test]
fn root_history_records_each_new_root_once() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "A")], vec![]))
        .unwrap();
    store.apply_generation(change(1, vec![], vec![])).unwrap();
    store
        .apply_generation(change(2, vec![], vec![id(1)]))
        .unwrap();
    let conn = raw(&paths);
    let mut stmt = conn
        .prepare("SELECT generation, docs_changed, docs_removed FROM root_history ORDER BY seq")
        .unwrap();
    let history: Vec<(i64, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(history, vec![(1, 1, 0), (2, 0, 1)]);
}

#[test]
fn the_install_author_is_a_stable_v5_uuid_and_never_a_fixture_id() {
    assert_eq!(
        rows::AUTHOR_NAMESPACE,
        uuid::Uuid::new_v5(
            &uuid::Uuid::NAMESPACE_URL,
            b"https://github.com/DanielTylerReece/Paperline#author-namespace"
        )
    );
    let (_dir, paths) = account();
    let first = {
        let store = StoreHandle::open(&paths).unwrap();
        let author = store.install_author().unwrap();
        assert_eq!(store.install_author().unwrap(), author);
        author
    };
    assert_eq!(first.get_version_num(), 5);
    assert_ne!(first, AUTHOR_A);
    assert_ne!(first, AUTHOR_B);
    assert_eq!(
        StoreHandle::open(&paths).unwrap().install_author().unwrap(),
        first,
        "persisted"
    );
    let (_dir2, other) = account();
    assert_ne!(
        StoreHandle::open(&other).unwrap().install_author().unwrap(),
        first,
        "random install id"
    );
}

#[test]
fn a_corrupt_catalogue_is_moved_aside_and_rebuilt() {
    let (_dir, paths) = account();
    {
        let store = StoreHandle::open(&paths).unwrap();
        store
            .apply_generation(change(1, vec![doc(1, "A")], vec![]))
            .unwrap();
    }
    let mut bytes = fs::read(&paths.catalogue).unwrap();
    assert!(
        bytes.len() > 8192,
        "the WAL was checkpointed into the file on close"
    );
    bytes[4096..4196].fill(0xff);
    fs::write(&paths.catalogue, &bytes).unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    assert!(store.snapshot().docs.is_empty());
    assert_eq!(
        fs::read(suffixed(&paths.catalogue, ".corrupt")).unwrap(),
        bytes
    );
    assert_eq!(mode(&paths.catalogue), 0o600);
    store
        .apply_generation(change(2, vec![doc(2, "B")], vec![]))
        .unwrap();
    assert_eq!(store.snapshot().docs.len(), 1);
}

#[test]
fn a_file_that_is_not_sqlite_is_moved_aside_and_rebuilt() {
    let (_dir, paths) = account();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(
        &paths.catalogue,
        b"this is not a database, it is a file of text",
    )
    .unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    assert_eq!(
        fs::read(suffixed(&paths.catalogue, ".corrupt")).unwrap(),
        b"this is not a database, it is a file of text"
    );
}

#[test]
fn a_foreign_sqlite_file_is_moved_aside_not_reused() {
    let (_dir, paths) = account();
    fs::create_dir_all(&paths.data_dir).unwrap();
    rusqlite::Connection::open(&paths.catalogue)
        .unwrap()
        .execute_batch("CREATE TABLE notes (body TEXT)")
        .unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    assert!(suffixed(&paths.catalogue, ".corrupt").exists());
}

#[test]
fn a_catalogue_from_a_newer_paperline_is_refused_and_left_untouched() {
    let (_dir, paths) = account();
    drop(StoreHandle::open(&paths).unwrap());
    raw(&paths).pragma_update(None, "user_version", 99).unwrap();
    let before = fs::read(&paths.catalogue).unwrap();
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::NewerSchema {
                found: 99,
                supported: 1
            }
        ),
        "{err:?}"
    );
    assert_eq!(fs::read(&paths.catalogue).unwrap(), before);
    assert!(!suffixed(&paths.catalogue, ".corrupt").exists());
}

#[test]
fn a_2400_page_document_is_stored_with_every_page() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let mut big = doc(1, "Big");
    big.content = Some(content(2400, &[], &[(2399, "last")]));
    store
        .apply_generation(change(1, vec![big], vec![]))
        .unwrap();
    let d = row(&store.snapshot(), 1).clone();
    assert_eq!(d.page_count, 2400);
    assert_eq!(d.page_tags.len(), 1);
    assert_eq!(count_for(&paths, "pages", 1), 2400);
}

#[test]
fn large_and_small_generations_publish_the_same_rows() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(
            1,
            (1..=100).map(|n| doc(n, &format!("Doc {n}"))).collect(),
            vec![],
        ))
        .unwrap();
    store
        .apply_generation(change(2, vec![doc(5, "Renamed")], vec![id(6)]))
        .unwrap();
    let patched = store.snapshot();
    drop(store);
    let reloaded = StoreHandle::open(&paths).unwrap().snapshot();
    assert_eq!(patched.docs.len(), 99);
    assert_eq!(reloaded.docs.len(), 99);
    assert_eq!(row(&patched, 5).name.as_str(), "Renamed");
    for (a, b) in patched.docs.iter().zip(reloaded.docs.iter()) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.name.as_str(), b.name.as_str());
        assert_eq!(a.index_hash, b.index_hash);
        assert_eq!(a.page_count, b.page_count);
        assert_eq!(a.state, b.state);
        assert_eq!(a.is_new, b.is_new);
        assert_eq!(a.tags, b.tags);
        assert_eq!(a.page_tags, b.page_tags);
    }
    assert!(
        patched.docs.windows(2).all(|w| w[0].id < w[1].id),
        "sorted by id"
    );
}

#[test]
fn wipe_deletes_the_account_and_refuses_while_another_handle_lives() {
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "A")], vec![]))
        .unwrap();
    BlobCache::open(&paths.blobs)
        .unwrap()
        .put_verified(&Hash::of(b"c1"), b"c1")
        .unwrap();
    fs::create_dir_all(&paths.thumbs).unwrap();
    let other = store.clone();
    let err = store.wipe(&paths).unwrap_err();
    assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::ResourceBusy));
    assert_eq!(
        other.snapshot().docs.len(),
        1,
        "the surviving handle still works"
    );
    other.wipe(&paths).unwrap();
    for p in [
        &paths.catalogue,
        &paths.blobs,
        &paths.thumbs,
        &paths.data_dir,
    ] {
        assert!(!p.exists(), "{}", p.display());
    }
    assert!(
        !paths.blobs.parent().unwrap().exists(),
        "the account's cache directory is gone"
    );
}

#[test]
fn the_handle_is_send_sync_and_clone() {
    fn check<T: Send + Sync + Clone>() {}
    check::<StoreHandle>();
}

// The failpoint test (`catalogue::before_commit`) lives in tests/catalogue_failpoints.rs:
// fail-rs keeps one process-wide registry, so a failpoint configured here would also fail the
// generations the other tests of this binary apply in parallel.

#[test]
fn duplicate_and_differently_spelled_page_ids_are_kept_and_matched_by_value() {
    // A .content may list one page twice and spell its id in any form `Uuid::parse_str`
    // accepts (pre-flight A12): every entry is kept, and ids are stored as UUID values.
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let lower = page_id(7);
    let braced_upper = format!("{{{}}}", lower.to_uppercase());
    let rows = ContentRows::from(
        &Content::parse(
            format!(
                r#"{{"fileType":"notebook","formatVersion":2,"cPages":{{"pages":[{{"id":"{lower}","idx":{{"timestamp":"1:2","value":"a1"}}}},{{"id":"{braced_upper}","idx":{{"timestamp":"1:2","value":"a2"}}}}]}},"pageTags":[{{"name":"star","pageId":"{braced_upper}","timestamp":1}}]}}"#
            )
            .as_bytes(),
        )
        .unwrap(),
    );
    let mut twice = doc(1, "Twice");
    twice.content = Some(rows);
    store
        .apply_generation(change(1, vec![twice], vec![]))
        .unwrap();
    let expected = PageId(uuid::Uuid::parse_str(&lower).unwrap());
    let snap = store.snapshot();
    assert_eq!(row(&snap, 1).page_count, 2, "both entries are live pages");
    assert_eq!(row(&snap, 1).page_tags, vec![(expected, "star".to_owned())]);
    let conn = raw(&paths);
    let mut stmt = conn
        .prepare("SELECT page_id FROM pages WHERE doc_id = ?1 ORDER BY ord")
        .unwrap();
    let stored: Vec<Vec<u8>> = stmt
        .query_map([id(1).0.as_bytes()], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        stored,
        vec![expected.0.as_bytes().to_vec(); 2],
        "the UUID value, however it was spelled"
    );
    let tagged: Vec<u8> = conn
        .query_row(
            "SELECT page_id FROM page_tags WHERE doc_id = ?1",
            [id(1).0.as_bytes()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tagged, expected.0.as_bytes().to_vec());
}

#[test]
fn a_negative_schema_version_is_foreign_and_moved_aside() {
    // Paperline only ever writes versions 1..=SCHEMA_VERSION: a negative one is not a newer
    // Paperline's file, so it is not refused (which would block the account for good).
    let (_dir, paths) = account();
    fs::create_dir_all(&paths.data_dir).unwrap();
    raw(&paths).pragma_update(None, "user_version", -5).unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    assert!(suffixed(&paths.catalogue, ".corrupt").exists());
    let version: i64 = raw(&paths)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, i64::from(SCHEMA_VERSION));
}

#[test]
fn a_row_this_build_cannot_decode_is_moved_aside_and_rebuilt() {
    // integrity_check passes these files; only decoding the rows finds the damage (§13.1).
    for damage in [
        "UPDATE documents SET kind = 9",
        "UPDATE documents SET name = x'00ff'",
        "UPDATE documents SET parent_kind = 2, parent_id = NULL",
        "UPDATE documents SET page_count = -1",
    ] {
        let (_dir, paths) = account();
        {
            let store = StoreHandle::open(&paths).unwrap();
            store
                .apply_generation(change(1, vec![doc(1, "A")], vec![]))
                .unwrap();
        }
        raw(&paths).execute_batch(damage).unwrap();
        let store = StoreHandle::open(&paths).unwrap();
        assert!(store.was_rebuilt(), "{damage}");
        assert!(store.snapshot().docs.is_empty(), "{damage}");
        assert!(suffixed(&paths.catalogue, ".corrupt").exists(), "{damage}");
        drop(store);
        assert!(
            !StoreHandle::open(&paths).unwrap().was_rebuilt(),
            "{damage}: the new file is used"
        );
    }
}

#[test]
fn a_newer_catalogues_unapplied_wal_is_left_unapplied() {
    // ACC-09: refusing a newer catalogue writes nothing to it, not even a checkpoint of the
    // WAL that newer Paperline left behind.
    let (_dir, paths) = account();
    drop(StoreHandle::open(&paths).unwrap());
    let newer = || {
        let conn = raw(&paths);
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    };
    newer();
    let wal = suffixed(&paths.catalogue, "-wal");
    let (before, before_wal) = (fs::read(&paths.catalogue).unwrap(), fs::read(&wal).unwrap());
    assert!(
        !before_wal.is_empty(),
        "the newer version is only in the WAL"
    );
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::NewerSchema {
                found: 99,
                supported: 1
            }
        ),
        "{err:?}"
    );
    assert_eq!(fs::read(&paths.catalogue).unwrap(), before);
    assert_eq!(fs::read(&wal).unwrap(), before_wal);
    // Positive control: an ordinary connection that only reads does checkpoint on close.
    let version: i64 = raw(&paths)
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 99);
    assert_ne!(
        fs::read(&paths.catalogue).unwrap(),
        before,
        "this test can see a checkpoint"
    );
}

#[test]
fn a_stale_corrupt_wal_never_pairs_with_a_newer_corrupt_copy() {
    // SQLite opens `<db>-wal` with `<db>`, so a WAL kept from an older rebuild would be
    // replayed over the newer `.corrupt` copy by anyone who inspects it.
    let (_dir, paths) = account();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(
        suffixed(&paths.catalogue, ".corrupt-wal"),
        b"from an older rebuild",
    )
    .unwrap();
    fs::write(
        suffixed(&paths.catalogue, ".corrupt-shm"),
        b"from an older inspection",
    )
    .unwrap();
    fs::write(&paths.catalogue, b"not a database").unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    assert_eq!(
        fs::read(suffixed(&paths.catalogue, ".corrupt")).unwrap(),
        b"not a database"
    );
    assert!(!suffixed(&paths.catalogue, ".corrupt-wal").exists());
    assert!(!suffixed(&paths.catalogue, ".corrupt-shm").exists());
}

#[test]
fn wipe_also_removes_the_copies_moved_aside() {
    let (_dir, paths) = account();
    fs::create_dir_all(&paths.data_dir).unwrap();
    fs::write(&paths.catalogue, b"not a database").unwrap();
    let store = StoreHandle::open(&paths).unwrap();
    assert!(store.was_rebuilt());
    // As if the copy had been opened with the sqlite3 shell to look at it.
    fs::write(suffixed(&paths.catalogue, ".corrupt-wal"), b"").unwrap();
    fs::write(suffixed(&paths.catalogue, ".corrupt-shm"), b"").unwrap();
    store.wipe(&paths).unwrap();
    assert!(!paths.data_dir.exists());
}

#[test]
fn a_catalogue_already_open_in_this_process_is_refused() {
    // One writer per catalogue (spec §5.5): the handle is shared by cloning it.
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(
        matches!(&err, StoreError::Io(e) if e.kind() == io::ErrorKind::ResourceBusy),
        "{err:?}"
    );
    let clone = store.clone();
    drop(store);
    assert!(StoreHandle::open(&paths).is_err(), "a clone keeps it open");
    drop(clone);
    drop(StoreHandle::open(&paths).unwrap());
    let (_dir2, newer) = account();
    fs::create_dir_all(&newer.data_dir).unwrap();
    raw(&newer).pragma_update(None, "user_version", 99).unwrap();
    for _ in 0..2 {
        let err = StoreHandle::open(&newer).unwrap_err();
        assert!(
            matches!(err, StoreError::NewerSchema { .. }),
            "a failed open leaves nothing registered: {err:?}"
        );
    }
}

#[test]
fn a_catalogue_that_cannot_be_opened_for_writing_is_an_error_not_a_rebuild() {
    let (_dir, paths) = account();
    drop(StoreHandle::open(&paths).unwrap());
    fs::set_permissions(&paths.catalogue, fs::Permissions::from_mode(0o400)).unwrap();
    if fs::OpenOptions::new()
        .write(true)
        .open(&paths.catalogue)
        .is_ok()
    {
        return; // running as root: permissions do not apply
    }
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(
        matches!(&err, StoreError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied),
        "{err:?}"
    );
    assert!(
        !suffixed(&paths.catalogue, ".corrupt").exists(),
        "never rebuilt over an error that is not corruption"
    );
    assert_eq!(mode(&paths.catalogue), 0o400, "left as it was");
}
