// SPDX-License-Identifier: AGPL-3.0-or-later
//! The root of the E10 bench fixtures (`benches/e10_root.rs.in`, Task G12 fix round 1), run against a
//! temporary directory instead of `/tmp`: the "setup" sweep removes stale roots and dead builds and
//! keeps live ones, "teardown" removes only the run's own root, and "case" does neither.
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The closure the benches use, with the base directory as an argument.
fn root_of() -> impl Fn(&Path, &str) -> PathBuf {
    include!("../benches/e10_root.rs.in")
}

/// A fixture root named like the benches' (`pl-logic-e10-<16 hex digits>`), recording `owner` when given.
fn other_root(base: &Path, hex: &str, owner: Option<&Path>) -> PathBuf {
    let root = base.join(format!("pl-logic-e10-{hex}"));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("fixture-file"), b"x").unwrap();
    if let Some(owner) = owner {
        std::fs::write(root.join("owner"), owner.as_os_str().as_encoded_bytes()).unwrap();
    }
    root
}

/// Sets a directory's modification time to `age` ago.
fn age(dir: &Path, age: Duration) {
    std::fs::File::open(dir)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

/// A process id that is no longer running: a child that has exited and been waited for.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    pid
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[test]
fn setup_records_its_owner_and_sweeps_only_stale_roots_and_dead_builds() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let live_target = tempfile::tempdir().unwrap();
    let stale = other_root(
        base,
        "0000000000000001",
        Some(Path::new("/nonexistent/target/tmp")),
    );
    let live = other_root(base, "0000000000000002", Some(live_target.path()));
    let fresh_unrecorded = other_root(base, "0000000000000003", None);
    let old_unrecorded = other_root(base, "0000000000000004", None);
    age(&old_unrecorded, DAY * 2);
    let old_recorded_live = other_root(base, "0000000000000005", Some(live_target.path()));
    age(&old_recorded_live, DAY * 2);
    let unrelated = base.join("unrelated");
    std::fs::create_dir(&unrelated).unwrap();
    age(&unrelated, DAY * 2);
    // A link named like a root, to a stale-looking directory: neither the link nor its target is touched.
    let victim = other_root(base, "victim-not-a-root", Some(Path::new("/nonexistent")));
    std::fs::rename(&victim, base.join("victim")).unwrap();
    let link = base.join("pl-logic-e10-0000000000000006");
    std::os::unix::fs::symlink(base.join("victim"), &link).unwrap();

    // The run's own root, with a build left by a dead process, one by this process, and an odd name.
    let root = root_of()(base, "case");
    let dead = root.join(format!("pl-logic-e10-building-catalogue-{}", dead_pid()));
    let own = root.join(format!("pl-logic-e10-building-big-{}", std::process::id()));
    let odd = root.join("pl-logic-e10-building-catalogue-notapid");
    for build in [&dead, &own, &odd] {
        std::fs::create_dir(build).unwrap();
    }

    assert_eq!(root_of()(base, "setup"), root);
    assert_eq!(
        std::fs::read_to_string(root.join("owner")).unwrap(),
        env!("CARGO_TARGET_TMPDIR"),
        "setup records the target directory the root belongs to"
    );
    assert!(
        !stale.exists(),
        "a root whose target directory is gone is removed"
    );
    assert!(
        !old_unrecorded.exists(),
        "an unrecorded root older than a day is removed"
    );
    assert!(
        live.exists(),
        "a root whose target directory exists is kept"
    );
    assert!(old_recorded_live.exists(), "however old it is");
    assert!(
        fresh_unrecorded.exists(),
        "an unrecorded root of the last day is kept (it may be starting)"
    );
    assert!(unrelated.exists(), "other names are not looked at");
    assert!(
        link.symlink_metadata().unwrap().is_symlink(),
        "a link is left alone"
    );
    assert!(
        base.join("victim/fixture-file").exists(),
        "and so is what it points to"
    );
    assert!(!dead.exists(), "a build whose process is gone is removed");
    assert!(own.exists(), "a running build is kept");
    assert!(odd.exists(), "a build name without a process id is kept");
    assert!(root.exists());
}

#[test]
fn case_mode_neither_records_nor_sweeps() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let stale = other_root(
        base,
        "0000000000000001",
        Some(Path::new("/nonexistent/target/tmp")),
    );
    let root = root_of()(base, "case");
    assert!(root.is_dir());
    let dead = root.join(format!("pl-logic-e10-building-catalogue-{}", dead_pid()));
    std::fs::create_dir(&dead).unwrap();
    assert_eq!(
        root_of()(base, "case"),
        root,
        "a root that exists is found again"
    );
    assert!(stale.exists(), "case mode sweeps nothing");
    assert!(dead.exists());
    assert!(!root.join("owner").exists(), "case mode records nothing");
}

#[test]
fn the_root_is_private_and_of_one_length_for_every_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = root_of()(dir.path(), "case");
    let name = root.file_name().unwrap().to_str().unwrap();
    assert_eq!(name.len(), "pl-logic-e10-".len() + 16);
    assert!(name.starts_with("pl-logic-e10-"));
    let mode = std::os::unix::fs::PermissionsExt::mode(&root.metadata().unwrap().permissions());
    assert_eq!(
        mode & 0o077,
        0,
        "only this user may enter the root: {mode:o}"
    );
}

#[test]
fn teardown_removes_the_runs_own_root_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let stale = other_root(
        base,
        "0000000000000001",
        Some(Path::new("/nonexistent/target/tmp")),
    );
    let root = root_of()(base, "setup");
    std::fs::write(root.join("fixture-file"), b"x").unwrap();
    assert_eq!(root_of()(base, "teardown"), root);
    assert!(!root.exists(), "teardown removes the root");
    assert!(!stale.exists(), "(setup had swept the stale one)");
    let other = other_root(
        base,
        "0000000000000002",
        Some(Path::new("/nonexistent/target/tmp")),
    );
    root_of()(base, "teardown");
    assert!(other.exists(), "teardown sweeps nothing");
}

#[test]
fn teardown_leaves_a_link_in_the_roots_place_alone() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let name = root_of()(base, "case");
    std::fs::remove_dir(&name).unwrap();
    let target = base.join("elsewhere");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep"), b"x").unwrap();
    std::os::unix::fs::symlink(&target, &name).unwrap();
    root_of()(base, "teardown");
    assert!(name.symlink_metadata().unwrap().is_symlink());
    assert!(target.join("keep").exists());
}

#[test]
#[should_panic(expected = "must be a directory of this user, not a link")]
fn a_link_in_the_roots_place_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let name = root_of()(base, "case");
    std::fs::remove_dir(&name).unwrap();
    std::fs::create_dir(base.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(base.join("elsewhere"), &name).unwrap();
    root_of()(base, "case");
}

#[test]
#[should_panic(expected = "unknown mode")]
fn an_unknown_mode_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    root_of()(dir.path(), "sweep");
}
