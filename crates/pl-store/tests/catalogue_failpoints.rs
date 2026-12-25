// SPDX-License-Identifier: AGPL-3.0-or-later
//! Failpoint tests of the catalogue (`--features failpoints`). fail-rs keeps one process-wide
//! registry and the catalogue's failpoints fire on its writer threads, so these tests live in their
//! own test binary, away from the in-file tests of `catalogue.rs` that apply generations in
//! parallel; each one holds a `FailScenario`, which serialises them.
#![cfg(feature = "failpoints")]

use std::fs;

use pl_format::ids::{DocId, Hash};
use pl_format::json::Metadata;
use pl_store::catalogue::{
    DocState, DocUpsert, FileRow, GenerationChange, MetadataRows, RootRow, StoreHandle,
};
use pl_store::error::StoreError;
use pl_store::paths::{AccountKey, AccountPaths, Paths};
use pl_store::sqlite;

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

fn doc(n: u128, name: &str) -> DocUpsert {
    let meta = Metadata::parse(
        format!(r#"{{"visibleName":"{name}","type":"DocumentType","parent":""}}"#).as_bytes(),
    )
    .unwrap();
    DocUpsert {
        id: id(n),
        index_hash: Hash::of(name.as_bytes()),
        files: vec![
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
        ],
        metadata: Some(MetadataRows::from(&meta)),
        content: None,
        state: DocState::MetadataOnly,
        retry: None,
    }
}

fn change(generation: i64, upserts: Vec<DocUpsert>, removed: Vec<DocId>) -> GenerationChange {
    GenerationChange {
        root: RootRow {
            hash: Some(Hash::of(&generation.to_le_bytes())),
            generation,
            schema: 4,
            fetched_ms: generation,
        },
        upserts,
        removed,
    }
}

#[test]
fn a_failure_before_commit_rolls_the_whole_generation_back() {
    let scenario = fail::FailScenario::setup();
    let (_dir, paths) = account();
    let store = StoreHandle::open(&paths).unwrap();
    store
        .apply_generation(change(1, vec![doc(1, "A")], vec![]))
        .unwrap();
    fail::cfg("catalogue::before_commit", "return").unwrap();
    assert!(
        store
            .apply_generation(change(2, vec![doc(2, "B")], vec![id(1)]))
            .is_err()
    );
    fail::remove("catalogue::before_commit");
    assert_eq!(store.snapshot().generation, 1);
    assert_eq!(store.snapshot().docs.len(), 1);
    assert_eq!(store.root().unwrap().map(|r| r.generation), Some(1));
    assert!(store.files_of(id(2)).unwrap().is_empty());
    assert_eq!(store.files_of(id(1)).unwrap().len(), 2);
    store
        .apply_generation(change(2, vec![doc(2, "B")], vec![id(1)]))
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
    scenario.teardown();
}

#[test]
fn a_new_or_rebuilt_catalogue_is_made_durable_in_its_directory() {
    let scenario = fail::FailScenario::setup();
    let (_dir, paths) = account();
    fail::cfg("catalogue::sync_dir", "return").unwrap();
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(matches!(&err, StoreError::Io(_)), "{err:?}");
    assert!(
        !paths.catalogue.exists(),
        "taken away again, so the next open creates and syncs it once more"
    );
    fail::remove("catalogue::sync_dir");
    drop(StoreHandle::open(&paths).unwrap());

    fail::cfg("catalogue::sync_dir", "return").unwrap();
    drop(
        StoreHandle::open(&paths)
            .expect("reopening an existing catalogue creates no name, so it syncs nothing"),
    );

    fs::write(&paths.catalogue, b"not a database").unwrap();
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(
        matches!(&err, StoreError::Io(_)),
        "a rebuild renames and creates: {err:?}"
    );
    fail::remove("catalogue::sync_dir");
    let store = StoreHandle::open(&paths).unwrap();
    assert!(
        !store.was_rebuilt(),
        "the copy was already moved aside; the new file was created on this open"
    );
    assert_eq!(
        fs::read(paths.catalogue.with_extension("sqlite.corrupt")).unwrap(),
        b"not a database"
    );
    scenario.teardown();
}

#[test]
fn an_interrupted_move_aside_never_leaves_a_wal_beside_another_file() {
    // Review minor 3: the WAL moves before the catalogue, so a crash between the two renames
    // leaves the corrupt catalogue in place without its WAL, never its WAL beside a new file.
    let scenario = fail::FailScenario::setup();
    let (_dir, paths) = account();
    {
        let store = StoreHandle::open(&paths).unwrap();
        store
            .apply_generation(change(1, vec![doc(1, "A")], vec![]))
            .unwrap();
    }
    // Damage that only the WAL holds: the main file is the last checkpointed catalogue.
    {
        let conn = sqlite::open(&paths.catalogue, rusqlite::OpenFlags::default()).unwrap();
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .unwrap();
        conn.execute_batch("DROP TABLE local_open").unwrap();
    }
    let wal = paths.catalogue.with_extension("sqlite-wal");
    assert!(wal.exists());
    fail::cfg("catalogue::move_aside", "return").unwrap();
    let err = StoreHandle::open(&paths).unwrap_err();
    assert!(matches!(&err, StoreError::Io(_)), "{err:?}");
    assert!(
        paths.catalogue.exists() && !wal.exists(),
        "the WAL went first"
    );
    assert!(!paths.catalogue.with_extension("sqlite-shm").exists());
    assert!(
        paths
            .catalogue
            .with_extension("sqlite.corrupt-wal")
            .exists()
    );
    fail::remove("catalogue::move_aside");
    let store = StoreHandle::open(&paths).unwrap();
    assert!(
        !store.was_rebuilt(),
        "the main file alone is the sound, last checkpointed catalogue"
    );
    assert_eq!(
        store
            .snapshot()
            .docs
            .iter()
            .map(|d| d.id)
            .collect::<Vec<_>>(),
        vec![id(1)]
    );
    scenario.teardown();
}
