// SPDX-License-Identifier: AGPL-3.0-or-later
//! Failpoint tests of the blob cache (`--features failpoints`). fail-rs keeps one process-wide
//! registry, so a configured failpoint fires in every thread of the process: these tests live in
//! their own test binary, away from every other test that writes blobs, and each one holds a
//! `FailScenario`, which serialises them.
#![cfg(feature = "failpoints")]

use std::fs;
use std::io;
use std::path::Path;

use pl_format::ids::Hash;
use pl_store::blobs::BlobCache;
use pl_store::error::StoreError;

fn tmp_entries(root: &Path) -> usize {
    fs::read_dir(root.join("tmp")).unwrap().count()
}

fn storage_full(error: &StoreError) -> bool {
    matches!(error, StoreError::Io(e) if e.kind() == io::ErrorKind::StorageFull)
}

#[test]
fn a_full_disk_surfaces_as_storage_full_and_leaves_nothing() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("blobs");
    let cache = BlobCache::open(&root).unwrap();
    fail::cfg("blobs::write", "return").unwrap();
    let hash = Hash::of(b"x");
    let err = cache.put_verified(&hash, b"x").unwrap_err();
    assert!(storage_full(&err), "{err:?}");
    let err = cache.put_index(&Hash::EMPTY_SHA256, b"3\n").unwrap_err();
    assert!(storage_full(&err), "{err:?}");
    let mut writer = cache.put_stream(&hash).unwrap();
    let err = writer.write(b"x").unwrap_err();
    assert!(storage_full(&err), "{err:?}");
    drop(writer);
    assert!(!cache.contains(&hash));
    assert!(cache.get_index(&Hash::EMPTY_SHA256).unwrap().is_none());
    assert_eq!(tmp_entries(&root), 0);
    scenario.teardown();
}

#[test]
fn a_new_prefix_directory_is_made_durable_in_its_parent() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("blobs");
    let cache = BlobCache::open(&root).unwrap();
    let first = Hash::of(b"first");
    let prefix = cache.path_of(&first).parent().unwrap().to_path_buf();

    // The prefix directory is new, so its parent is fsynced: the injected failure surfaces, and
    // the prefix is taken away again so that the next install syncs its parent once more.
    fail::cfg("blobs::sync_parent", "return").unwrap();
    let err = cache.put_verified(&first, b"first").unwrap_err();
    assert!(matches!(&err, StoreError::Io(_)), "{err:?}");
    assert!(!cache.contains(&first));
    assert!(!prefix.exists());
    assert_eq!(tmp_entries(&root), 0);

    fail::remove("blobs::sync_parent");
    cache.put_verified(&first, b"first").unwrap();

    // The prefix exists now: installing a sibling into it never reaches the parent sync.
    fail::cfg("blobs::sync_parent", "return").unwrap();
    let sibling = (0u32..)
        .map(u32::to_le_bytes)
        .find(|bytes| Hash::of(bytes).0[0] == first.0[0])
        .unwrap();
    cache.put_verified(&Hash::of(&sibling), &sibling).unwrap();
    // A stream into a new prefix of the file namespace, and a put into the index namespace,
    // both go through the same install.
    let other = (0u32..)
        .map(|i| (i + 1_000_000).to_le_bytes())
        .find(|bytes| Hash::of(bytes).0[0] != first.0[0])
        .unwrap();
    let mut writer = cache.put_stream(&Hash::of(&other)).unwrap();
    writer.write(&other).unwrap();
    assert!(matches!(writer.commit(), Err(StoreError::Io(_))));
    assert!(matches!(
        cache.put_index(&Hash::EMPTY_SHA256, b"3\n"),
        Err(StoreError::Io(_))
    ));
    assert_eq!(tmp_entries(&root), 0);
    scenario.teardown();
}

#[test]
fn a_failed_write_poisons_the_writer_so_commit_cannot_install_partial_bytes() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("blobs");
    let cache = BlobCache::open(&root).unwrap();
    let bytes = b"one chunk";
    let hash = Hash::of(bytes);
    let mut writer = cache.put_stream(&hash).unwrap();
    // One failure only: a retry of the same chunk would reach the disk.
    fail::cfg("blobs::write", "1*return").unwrap();
    let err = writer.write(bytes).unwrap_err();
    assert!(storage_full(&err), "{err:?}");
    // After a failed write the file holds an unknown prefix of the stream, so nothing more is
    // accepted and nothing is installed.
    assert!(writer.write(bytes).is_err());
    assert!(writer.commit().is_err());
    assert!(!cache.contains(&hash));
    assert_eq!(tmp_entries(&root), 0);
    scenario.teardown();
}

#[test]
fn new_cache_and_quarantine_directories_are_made_durable_in_their_parents() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("account").join("blobs");

    fail::cfg("blobs::sync_parent", "return").unwrap();
    let err = BlobCache::open(&root).unwrap_err();
    assert!(matches!(&err, StoreError::Io(_)), "{err:?}");
    assert!(
        !dir.path().join("account").exists(),
        "directories whose parent sync failed are taken away again"
    );
    fail::remove("blobs::sync_parent");
    let cache = BlobCache::open(&root).unwrap();
    let hash = Hash::of(b"q");
    cache.put_verified(&hash, b"q").unwrap();

    // Nothing new to create: opening again and quarantining into an existing directory never
    // reach the parent sync. A new quarantine directory does.
    fail::cfg("blobs::sync_parent", "return").unwrap();
    let cache = BlobCache::open(&root).unwrap();
    let q = dir.path().join("quarantine");
    let err = cache.quarantine(&hash, "r", &q).unwrap_err();
    assert!(matches!(&err, StoreError::Io(_)), "{err:?}");
    assert!(!q.exists());
    assert!(cache.contains(&hash), "a failed quarantine keeps the blob");
    fail::remove("blobs::sync_parent");
    fs::create_dir(&q).unwrap();
    fail::cfg("blobs::sync_parent", "return").unwrap();
    cache.quarantine(&hash, "r", &q).unwrap();
    assert!(!cache.contains(&hash));
    scenario.teardown();
}

#[test]
fn a_put_that_races_an_eviction_of_its_name_installs_the_blob() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("blobs");
    let cache = BlobCache::open(&root).unwrap();
    let hash = Hash::of(b"raced");
    cache.put_verified(&hash, b"raced").unwrap();
    // Evicted between the existence check and the compare.
    let dest = cache.path_of(&hash);
    fail::cfg_callback("blobs::compare", move || {
        let _ = fs::remove_file(&dest);
    })
    .unwrap();
    cache.put_verified(&hash, b"raced").unwrap();
    assert_eq!(&cache.get(&hash).unwrap().unwrap()[..], b"raced");
    assert_eq!(tmp_entries(&root), 0);
    scenario.teardown();
}

#[test]
fn a_commit_that_races_an_eviction_of_its_name_installs_the_blob() {
    let scenario = fail::FailScenario::setup();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("blobs");
    let cache = BlobCache::open(&root).unwrap();
    let hash = Hash::of(b"raced");
    cache.put_verified(&hash, b"raced").unwrap();
    let mut writer = cache.put_stream(&hash).unwrap();
    writer.write(b"raced").unwrap();
    // The link finds the name taken, and the blob is evicted before the compare opens it.
    let dest = cache.path_of(&hash);
    fail::cfg_callback("blobs::compare", move || {
        let _ = fs::remove_file(&dest);
    })
    .unwrap();
    writer.commit().unwrap();
    assert_eq!(&cache.get(&hash).unwrap().unwrap()[..], b"raced");
    assert_eq!(tmp_entries(&root), 0);
    scenario.teardown();
}
