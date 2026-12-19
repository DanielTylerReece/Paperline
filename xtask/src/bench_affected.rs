// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask bench-affected <base-rev>`: the gungraun packages `scripts/bench-gate.sh` must
//! benchmark to compare `<base-rev>` with the working tree (Task G12b).
//!
//! A gungraun package (a workspace member with a `benches/gungraun.rs`, as the gate finds them)
//! is measured by its bench binary, built from the directories of the workspace members in its
//! closure: the package itself, its normal and build dependencies, its dev-dependencies (the
//! bench builds them: pl-bench, pl-testkit) and, transitively, their normal and build
//! dependencies (path dependencies in `cargo metadata --no-deps`). Cargo never builds another
//! member's dev-dependencies for it. Every other input lies outside the members' directories:
//! `Cargo.lock`, the root `Cargo.toml` (profiles, workspace dependencies), `rust-toolchain.toml`,
//! `.cargo/`, the gate and its `bench-*.toml` files, a file a crate reads outside its own
//! directory (`assets/`).
//!
//! So each changed path (`git diff <base-rev>` against the working tree, staged or not, plus the
//! untracked files git does not ignore) belongs to the member whose directory holds it (the
//! deepest one), and a package runs when a member of its closure changed. A path no member holds
//! runs EVERY package, and so does a path in `xtask/`, the gate's own tool (`bench-cases`,
//! `worker-calls`, this command): what the model cannot attribute fails safe. A member whose
//! directory is the checkout's top level holds no path.
//!
//! Prints one line per gungraun package, sorted by name: `run\t<package>\t<why>` or
//! `skip\t<package>\t<why>`. Exit codes: 0, or 2 on an error (stderr): a base that is not a
//! commit, git or cargo failing, a member outside the git checkout.
//!
//! Outside the model (CONTRIBUTING): files git ignores (only a local working tree has any; CI's
//! checkout holds none), and a crate that reads a file in another member's directory without
//! depending on that member. A push to main never uses this: the gate benchmarks every package
//! there, the backstop.

use crate::workspace;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Members whose directory holds the gate's own tool: a change there runs every package.
const GATE_TOOL_MEMBERS: [&str; 1] = ["xtask"];

/// How a member depends on another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind {
    Normal,
    Build,
    Dev,
}

/// A workspace member, as far as the selection needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    /// Its directory, relative to the git checkout's top level (empty at the top level).
    pub dir: PathBuf,
    /// It has a `benches/gungraun.rs`: the gate benchmarks it.
    pub gungraun: bool,
    /// Its path dependencies on other members, by package name.
    pub deps: Vec<(String, DepKind)>,
}

/// Whether the gate benchmarks a package, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Run(String),
    Skip(String),
}

/// The decision for every gungraun member, sorted by package name, given the changed paths
/// (relative to the checkout's top level).
pub fn select(members: &[Member], changed: &[PathBuf]) -> Vec<(String, Decision)> {
    // Each changed path belongs to one member, or makes every package run.
    let mut global: Vec<(&Path, Option<&str>)> = Vec::new(); // the path, and the gate tool holding it
    let mut owned: BTreeMap<usize, Vec<&Path>> = BTreeMap::new();
    for path in changed {
        match owner(members, path) {
            Some(i) if GATE_TOOL_MEMBERS.contains(&members[i].name.as_str()) => {
                global.push((path, Some(members[i].name.as_str())));
            }
            Some(i) => owned.entry(i).or_default().push(path),
            None => global.push((path, None)),
        }
    }
    global.sort(); // the first in path order is shown
    let mut decisions: Vec<(String, Decision)> = members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.gungraun)
        .map(|(i, m)| (m.name.clone(), decide(members, i, &global, &owned)))
        .collect();
    decisions.sort_by(|a, b| a.0.cmp(&b.0));
    decisions
}

/// The decision for gungraun member `package`.
fn decide(
    members: &[Member],
    package: usize,
    global: &[(&Path, Option<&str>)],
    owned: &BTreeMap<usize, Vec<&Path>>,
) -> Decision {
    if let Some((path, tool)) = global.first() {
        let more = more(
            global.len() - 1,
            "path that runs every package",
            "paths that run every package",
        );
        return Decision::Run(match tool {
            Some(tool) => format!(
                "{} is in {tool}, the gate's own tool, so it may change any verdict{more}",
                shown(path)
            ),
            None => format!(
                "{} is in no workspace member, so it may change any benchmark{more}",
                shown(path)
            ),
        });
    }
    let inputs = closure(members, package);
    let mut hits: Vec<(usize, &Path)> = inputs
        .iter()
        .flat_map(|&i| owned.get(&i).into_iter().flatten().map(move |p| (i, *p)))
        .collect();
    hits.sort_by_key(|&(_, path)| path); // the first changed input in path order is shown
    match hits.first() {
        Some(&(i, path)) => {
            let more = more(hits.len() - 1, "changed input", "changed inputs");
            if i == package {
                Decision::Run(format!("{} changed in its own crate{more}", shown(path)))
            } else {
                Decision::Run(format!(
                    "{} changed in {}, one of its inputs{more}",
                    shown(path),
                    members[i].name
                ))
            }
        }
        None => {
            let mut dirs: Vec<String> = inputs.iter().map(|&i| shown(&members[i].dir)).collect();
            dirs.sort();
            Decision::Skip(format!("no input changed; its inputs: {}", dirs.join(", ")))
        }
    }
}

/// ` (and N more <what>)`, or nothing when N is 0.
fn more(n: usize, one: &str, many: &str) -> String {
    match n {
        0 => String::new(),
        1 => format!(" (and 1 more {one})"),
        n => format!(" (and {n} more {many})"),
    }
}

/// A path for a decision line: control characters (a tab or a newline would break the line)
/// become `?`.
fn shown(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// The member whose directory holds `path`: the deepest one, compared by whole path components.
/// A member at the top level holds nothing.
fn owner(members: &[Member], path: &Path) -> Option<usize> {
    members
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.dir.as_os_str().is_empty() && path.starts_with(&m.dir))
        .max_by_key(|(_, m)| m.dir.components().count())
        .map(|(i, _)| i)
}

/// The members built into `package`'s bench binary: the package, its dev-dependencies, and the
/// normal and build dependencies of all of them, transitively. A dependency that names no member
/// is not followed (its files lie in no member, so a change there runs every package anyway).
fn closure(members: &[Member], package: usize) -> BTreeSet<usize> {
    let index: HashMap<&str, usize> = members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.name.as_str(), i))
        .collect();
    let mut seen = BTreeSet::from([package]);
    let mut stack = vec![package];
    for (name, kind) in &members[package].deps {
        if let (DepKind::Dev, Some(&i)) = (kind, index.get(name.as_str()))
            && seen.insert(i)
        {
            stack.push(i);
        }
    }
    while let Some(m) = stack.pop() {
        for (name, kind) in &members[m].deps {
            if *kind != DepKind::Dev
                && let Some(&i) = index.get(name.as_str())
                && seen.insert(i)
            {
                stack.push(i);
            }
        }
    }
    seen
}

/// git in `top`; its standard output, or an error naming the command.
fn git(top: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .current_dir(top)
        .args(args)
        .output()
        .map_err(|e| format!("running git: {e}"))?;
    if !output.status.success() {
        let shown: Vec<_> = args.iter().map(|a| a.to_string_lossy()).collect();
        return Err(format!(
            "git {} failed: {}",
            shown.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// The NUL-separated paths of `git ... -z` output.
fn nul_paths(bytes: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    bytes
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(OsStr::from_bytes(p)))
}

/// The paths that differ between commit `base` and the working tree of the checkout at `top`:
/// tracked files changed, staged or not, added or deleted (a rename is both paths), and untracked
/// files git does not ignore, sorted.
pub fn changed_paths(top: &Path, base: &str) -> Result<Vec<PathBuf>, String> {
    // --end-of-options: a base that starts with `-` is a revision, never an option.
    let commit = format!("{base}^{{commit}}");
    let sha = git(
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ]
        .map(OsStr::new),
    )
    .map_err(|_| format!("{base} is not a commit"))?;
    let sha = String::from_utf8_lossy(&sha).trim().to_owned();
    let diff = git(
        top,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-z",
            &sha,
            "--",
        ]
        .map(OsStr::new),
    )?;
    let untracked = git(
        top,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
        ]
        .map(OsStr::new),
    )?;
    let paths: BTreeSet<PathBuf> = nul_paths(&diff).chain(nul_paths(&untracked)).collect();
    Ok(paths.into_iter().collect())
}

/// The `cargo metadata --no-deps` fields the selection reads.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetaPackage>,
}

#[derive(Deserialize)]
struct MetaPackage {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<MetaDep>,
}

#[derive(Deserialize)]
struct MetaDep {
    /// `null` for a normal dependency, else `dev` or `build`.
    kind: Option<String>,
    /// Set for a path dependency: the directory of its manifest.
    #[serde(default)]
    path: Option<PathBuf>,
}

/// The workspace members of `cargo metadata --no-deps` output, their directories relative to the
/// checkout's top level `top` (canonical). Each path dependency on a member is kept by that
/// member's package name; a gungraun member is one with a `benches/gungraun.rs` file.
fn members(metadata_json: &str, top: &Path) -> Result<Vec<Member>, String> {
    let metadata: Metadata =
        serde_json::from_str(metadata_json).map_err(|e| format!("cargo metadata output: {e}"))?;
    let canonical = |dir: &Path| {
        dir.canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))
    };
    let mut dirs: HashMap<PathBuf, String> = HashMap::new();
    let mut found = Vec::new();
    for package in &metadata.packages {
        let manifest_dir = package
            .manifest_path
            .parent()
            .ok_or_else(|| format!("{} has no parent", package.manifest_path.display()))?;
        let dir = canonical(manifest_dir)?;
        dirs.insert(dir.clone(), package.name.clone());
        found.push(dir);
    }
    let mut members = Vec::new();
    for (package, dir) in metadata.packages.iter().zip(found) {
        let relative = dir.strip_prefix(top).map_err(|_| {
            format!(
                "member {} ({}) is outside the git checkout {}",
                package.name,
                dir.display(),
                top.display()
            )
        })?;
        let mut deps = Vec::new();
        for dep in &package.dependencies {
            let kind = match dep.kind.as_deref() {
                None => DepKind::Normal,
                Some("build") => DepKind::Build,
                Some("dev") => DepKind::Dev,
                Some(other) => {
                    return Err(format!(
                        "{}: unknown dependency kind `{other}`",
                        package.name
                    ));
                }
            };
            if let Some(path) = &dep.path
                && let Some(name) = dirs.get(&canonical(path)?)
            {
                deps.push((name.clone(), kind));
            }
        }
        members.push(Member {
            name: package.name.clone(),
            dir: relative.to_path_buf(),
            gungraun: dir.join("benches").join("gungraun.rs").is_file(),
            deps,
        });
    }
    Ok(members)
}

/// `bench-affected <base>` for the workspace containing `cwd`: the decision lines.
pub fn run(cwd: &Path, base: &str) -> Result<String, String> {
    let root = workspace::workspace_root(cwd)?;
    let top = git(&root, &["rev-parse", "--show-toplevel"].map(OsStr::new))?;
    let top = PathBuf::from(OsStr::from_bytes(top.trim_ascii_end()));
    let top = top
        .canonicalize()
        .map_err(|e| format!("{}: {e}", top.display()))?;
    let members = members(&workspace::cargo_metadata(&root)?, &top)?;
    let changed = changed_paths(&top, base)?;
    Ok(format(&select(&members, &changed)))
}

/// The decision lines, `run|skip\t<package>\t<why>`.
pub fn format(decisions: &[(String, Decision)]) -> String {
    decisions
        .iter()
        .map(|(name, decision)| match decision {
            Decision::Run(why) => format!("run\t{name}\t{why}\n"),
            Decision::Skip(why) => format!("skip\t{name}\t{why}\n"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::fixture::write;

    use DepKind::{Build, Dev, Normal};

    fn member(name: &str, gungraun: bool, deps: &[(&str, DepKind)]) -> Member {
        Member {
            name: name.to_owned(),
            dir: PathBuf::from("crates").join(name),
            gungraun,
            deps: deps.iter().map(|(n, k)| ((*n).to_owned(), *k)).collect(),
        }
    }

    /// A workspace shaped like Paperline's: pl-bench and pl-testkit are dev-dependencies, pl-format
    /// the core crate, pl-logic the leaf that depends on almost everything, pl_bridge (no gungraun
    /// bench) on top of it, and xtask beside them.
    fn paperline() -> Vec<Member> {
        let mut members = vec![
            member("pl-bench", false, &[]),
            member("pl-testkit", false, &[("pl-format", Normal)]),
            member("pl-format", true, &[("pl-bench", Dev), ("pl-testkit", Dev)]),
            member(
                "pl-store",
                true,
                &[
                    ("pl-format", Normal),
                    ("pl-bench", Dev),
                    ("pl-testkit", Dev),
                ],
            ),
            member("pl-secrets", true, &[("pl-bench", Dev)]),
            member(
                "pl-sync",
                true,
                &[
                    ("pl-format", Normal),
                    ("pl-store", Normal),
                    ("pl-secrets", Normal),
                    ("pl-bench", Dev),
                    ("pl-testkit", Dev),
                ],
            ),
            member(
                "pl-render",
                true,
                &[("pl-format", Normal), ("pl-bench", Dev)],
            ),
            member(
                "pl-device",
                true,
                &[("pl-format", Normal), ("pl-bench", Dev)],
            ),
            member(
                "pl-logic",
                true,
                &[
                    ("pl-device", Normal),
                    ("pl-format", Normal),
                    ("pl-render", Normal),
                    ("pl-secrets", Normal),
                    ("pl-store", Normal),
                    ("pl-sync", Normal),
                    ("pl-bench", Dev),
                    ("pl-testkit", Dev),
                ],
            ),
            member("pl_bridge", false, &[("pl-logic", Normal)]),
        ];
        members.push(Member {
            name: "xtask".to_owned(),
            dir: PathBuf::from("xtask"),
            gungraun: false,
            deps: vec![],
        });
        members
    }

    const GUNGRAUN: [&str; 7] = [
        "pl-device",
        "pl-format",
        "pl-logic",
        "pl-render",
        "pl-secrets",
        "pl-store",
        "pl-sync",
    ];

    fn paths(paths: &[&str]) -> Vec<PathBuf> {
        paths.iter().map(PathBuf::from).collect()
    }

    /// The packages that run and those that are skipped.
    fn split(decisions: &[(String, Decision)]) -> (Vec<&str>, Vec<&str>) {
        let mut run = Vec::new();
        let mut skip = Vec::new();
        for (name, decision) in decisions {
            match decision {
                Decision::Run(_) => run.push(name.as_str()),
                Decision::Skip(_) => skip.push(name.as_str()),
            }
        }
        (run, skip)
    }

    fn reason<'a>(decisions: &'a [(String, Decision)], package: &str) -> &'a str {
        match &decisions.iter().find(|(n, _)| n == package).unwrap().1 {
            Decision::Run(why) | Decision::Skip(why) => why,
        }
    }

    #[test]
    fn every_gungraun_package_gets_one_decision_sorted_by_name() {
        let decisions = select(&paperline(), &[]);
        let names: Vec<&str> = decisions.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, GUNGRAUN);
    }

    #[test]
    fn a_changed_leaf_crate_runs_only_its_own_package() {
        let decisions = select(
            &paperline(),
            &paths(&["crates/pl-logic/src/logic/session.rs"]),
        );
        let (run, skip) = split(&decisions);
        assert_eq!(run, ["pl-logic"]);
        assert_eq!(
            skip,
            [
                "pl-device",
                "pl-format",
                "pl-render",
                "pl-secrets",
                "pl-store",
                "pl-sync"
            ]
        );
        assert_eq!(
            reason(&decisions, "pl-logic"),
            "crates/pl-logic/src/logic/session.rs changed in its own crate"
        );
        assert_eq!(
            reason(&decisions, "pl-format"),
            "no input changed; its inputs: crates/pl-bench, crates/pl-format, crates/pl-testkit"
        );
    }

    #[test]
    fn a_changed_core_crate_runs_every_package_that_depends_on_it() {
        let decisions = select(&paperline(), &paths(&["crates/pl-format/src/rm.rs"]));
        let (run, skip) = split(&decisions);
        assert_eq!(
            run,
            [
                "pl-device",
                "pl-format",
                "pl-logic",
                "pl-render",
                "pl-store",
                "pl-sync"
            ]
        );
        assert_eq!(skip, ["pl-secrets"]);
        assert_eq!(
            reason(&decisions, "pl-store"),
            "crates/pl-format/src/rm.rs changed in pl-format, one of its inputs"
        );
    }

    #[test]
    fn cargo_lock_runs_every_package() {
        let decisions = select(&paperline(), &paths(&["Cargo.lock"]));
        let (run, skip) = split(&decisions);
        assert_eq!(run, GUNGRAUN);
        assert!(skip.is_empty());
        assert_eq!(
            reason(&decisions, "pl-secrets"),
            "Cargo.lock is in no workspace member, so it may change any benchmark"
        );
    }

    #[test]
    fn an_unknown_path_runs_every_package() {
        for path in [
            "notes/new.txt",
            "app/qml/Main.qml",
            "assets/fonts/x.ttf",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "scripts/bench-gate.sh",
            "bench-noise.toml",
            // A vendored crate (workspace `exclude`, patched in through [patch.crates-io], so no
            // member's path dependency) and the excluded fuzz workspace: in no member.
            "vendor/lyon_tessellation/src/monotone.rs",
            "fuzz/Cargo.toml",
            "crates/README.md",
        ] {
            let decisions = select(&paperline(), &paths(&[path]));
            assert_eq!(split(&decisions).0, GUNGRAUN, "{path}");
        }
    }

    #[test]
    fn one_unknown_path_among_others_runs_every_package_and_says_how_many() {
        let decisions = select(
            &paperline(),
            &paths(&["crates/pl-logic/src/lib.rs", "docs/a.md", "docs/b.md"]),
        );
        assert_eq!(split(&decisions).0, GUNGRAUN);
        assert_eq!(
            reason(&decisions, "pl-format"),
            "docs/a.md is in no workspace member, so it may change any benchmark (and 1 more path that runs every package)"
        );
    }

    #[test]
    fn the_gates_own_tool_runs_every_package() {
        let decisions = select(&paperline(), &paths(&["xtask/src/bench_cases.rs"]));
        assert_eq!(split(&decisions).0, GUNGRAUN);
        assert_eq!(
            reason(&decisions, "pl-render"),
            "xtask/src/bench_cases.rs is in xtask, the gate's own tool, so it may change any verdict"
        );
    }

    #[test]
    fn a_dev_dependency_of_every_package_runs_every_package() {
        let decisions = select(&paperline(), &paths(&["crates/pl-bench/src/lib.rs"]));
        assert_eq!(split(&decisions).0, GUNGRAUN);
    }

    #[test]
    fn a_member_no_package_depends_on_runs_none() {
        let decisions = select(&paperline(), &paths(&["crates/pl_bridge/src/lib.rs"]));
        assert_eq!(split(&decisions).1, GUNGRAUN);
    }

    #[test]
    fn dev_dependencies_of_a_dependency_are_not_inputs() {
        // pl-render depends on pl-format, which dev-depends on pl-testkit: cargo never builds
        // pl-testkit into pl-render's bench. A direct dev-dependency is an input.
        let decisions = select(&paperline(), &paths(&["crates/pl-testkit/src/lib.rs"]));
        let (run, skip) = split(&decisions);
        assert_eq!(run, ["pl-format", "pl-logic", "pl-store", "pl-sync"]);
        assert_eq!(skip, ["pl-device", "pl-render", "pl-secrets"]);
    }

    #[test]
    fn the_normal_dependencies_of_a_dev_dependency_are_inputs() {
        // pl-secrets dev-depends on pl-bench; were pl-bench to depend on pl-device, pl-device would
        // be built into pl-secrets' bench.
        let mut members = paperline();
        members[0].deps.push(("pl-device".to_owned(), Normal));
        let decisions = select(&members, &paths(&["crates/pl-device/build.rs"]));
        assert_eq!(split(&decisions).0, GUNGRAUN);
    }

    #[test]
    fn build_dependencies_count_transitively() {
        let mut members = paperline();
        members.push(member("pl-gen", false, &[]));
        let device = members.iter_mut().find(|m| m.name == "pl-device").unwrap();
        device.deps.push(("pl-gen".to_owned(), Build));
        let decisions = select(&members, &paths(&["crates/pl-gen/src/lib.rs"]));
        let (run, _) = split(&decisions);
        assert_eq!(run, ["pl-device", "pl-logic"]);
        assert_eq!(
            reason(&decisions, "pl-logic"),
            "crates/pl-gen/src/lib.rs changed in pl-gen, one of its inputs"
        );
    }

    #[test]
    fn nothing_changed_skips_every_package() {
        let decisions = select(&paperline(), &[]);
        assert_eq!(split(&decisions).1, GUNGRAUN);
        assert_eq!(
            reason(&decisions, "pl-secrets"),
            "no input changed; its inputs: crates/pl-bench, crates/pl-secrets"
        );
    }

    #[test]
    fn several_changed_inputs_are_counted() {
        let decisions = select(
            &paperline(),
            &paths(&[
                "crates/pl-store/src/a.rs",
                "crates/pl-format/src/b.rs",
                "crates/pl-logic/src/c.rs",
            ]),
        );
        assert_eq!(
            reason(&decisions, "pl-sync"),
            "crates/pl-format/src/b.rs changed in pl-format, one of its inputs (and 1 more changed input)"
        );
    }

    #[test]
    fn the_deepest_member_holds_a_path() {
        let mut members = paperline();
        members.push(Member {
            name: "pl-inner".to_owned(),
            dir: PathBuf::from("crates/pl-logic/inner"),
            gungraun: true,
            deps: vec![],
        });
        let decisions = select(&members, &paths(&["crates/pl-logic/inner/src/lib.rs"]));
        assert_eq!(split(&decisions).0, ["pl-inner"]);
    }

    #[test]
    fn a_member_directory_is_matched_by_whole_components() {
        // crates/pl-format-old is not inside crates/pl-format: it is in no member.
        let decisions = select(&paperline(), &paths(&["crates/pl-format-old/src/lib.rs"]));
        assert_eq!(split(&decisions).0, GUNGRAUN);
    }

    #[test]
    fn a_member_at_the_top_level_holds_no_path() {
        let mut members = paperline();
        members.push(Member {
            name: "root".to_owned(),
            dir: PathBuf::new(),
            gungraun: false,
            deps: vec![],
        });
        let decisions = select(&members, &paths(&["README.md"]));
        assert_eq!(split(&decisions).0, GUNGRAUN);
    }

    #[test]
    fn a_path_with_control_characters_is_shown_without_them() {
        let decisions = select(&paperline(), &paths(&["docs/a\tb\nc.md"]));
        assert_eq!(
            reason(&decisions, "pl-logic"),
            "docs/a?b?c.md is in no workspace member, so it may change any benchmark"
        );
    }

    #[test]
    fn format_prints_one_tab_separated_line_per_decision() {
        let decisions = vec![
            ("a".to_owned(), Decision::Run("why a".to_owned())),
            ("b".to_owned(), Decision::Skip("why b".to_owned())),
        ];
        assert_eq!(format(&decisions), "run\ta\twhy a\nskip\tb\twhy b\n");
    }

    // --- cargo metadata --------------------------------------------------------------------------

    /// One package in `cargo metadata --no-deps` shape, its manifest in `dir`.
    fn meta_package(name: &str, dir: &Path, deps: &str) -> String {
        format!(
            r#"{{"name": "{name}", "manifest_path": "{}", "dependencies": [{deps}]}}"#,
            dir.join("Cargo.toml").display()
        )
    }

    fn meta(packages: &[String]) -> String {
        format!(r#"{{"packages": [{}]}}"#, packages.join(","))
    }

    /// A checkout `top` holding crates/a and crates/b, and a directory `outside` beside it.
    fn checkout() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("top");
        let (a, b) = (top.join("crates/a"), top.join("crates/b"));
        let outside = dir.path().join("outside");
        for d in [&a, &b, &outside] {
            std::fs::create_dir_all(d).unwrap();
        }
        let top = top.canonicalize().unwrap();
        (dir, top, a, b, outside)
    }

    #[test]
    fn metadata_members_keep_their_path_dependencies_by_kind() {
        let (_dir, top, a, b, _) = checkout();
        let deps = format!(
            r#"{{"name": "b", "kind": null, "path": "{0}"}}, {{"name": "b", "kind": "build", "path": "{0}"}},
               {{"name": "b", "kind": "dev", "path": "{0}"}}, {{"name": "serde", "kind": null}}"#,
            b.display()
        );
        let found = members(
            &meta(&[meta_package("a", &a, &deps), meta_package("b", &b, "")]),
            &top,
        )
        .unwrap();
        assert_eq!(found[0].dir, Path::new("crates/a"));
        assert_eq!(
            found[0].deps,
            [
                ("b".to_owned(), Normal),
                ("b".to_owned(), Build),
                ("b".to_owned(), Dev)
            ],
            "a registry dependency (no path) names no member"
        );
    }

    #[test]
    fn an_unknown_dependency_kind_is_an_error() {
        let (_dir, top, a, _, _) = checkout();
        let deps = r#"{"name": "x", "kind": "weird"}"#;
        let error = members(&meta(&[meta_package("a", &a, deps)]), &top).unwrap_err();
        assert_eq!(error, "a: unknown dependency kind `weird`");
    }

    #[test]
    fn a_member_outside_the_checkout_is_an_error() {
        let (_dir, top, a, _, outside) = checkout();
        let error = members(
            &meta(&[meta_package("a", &a, ""), meta_package("o", &outside, "")]),
            &top,
        )
        .unwrap_err();
        assert!(
            error.starts_with("member o (")
                && error.ends_with(&format!("is outside the git checkout {}", top.display())),
            "{error}"
        );
    }

    // --- git -------------------------------------------------------------------------------------

    /// git in `dir`, isolated from the user's and the system's configuration.
    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=0+t@users.noreply.github.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        dir
    }

    #[test]
    fn changed_paths_lists_every_kind_of_change_against_the_base() {
        let dir = repo();
        let top = dir.path();
        for (file, body) in [
            ("a.txt", "a"),
            ("b.txt", "b"),
            ("c.txt", "c"),
            ("d.txt", "d"),
            ("same.txt", "same"),
            (".gitignore", "*.log\n"),
        ] {
            write(top, file, body);
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-q", "-m", "base"]);
        git(top, &["tag", "base"]);
        write(top, "sub dir/h.txt", "committed after the base");
        git(top, &["add", "-A"]);
        git(top, &["commit", "-q", "-m", "later"]);
        write(top, "a.txt", "changed, not staged");
        write(top, "b.txt", "changed and staged");
        git(top, &["add", "b.txt"]);
        std::fs::remove_file(top.join("c.txt")).unwrap();
        git(top, &["mv", "d.txt", "e.txt"]);
        write(top, "f.txt", "untracked");
        write(top, "g.log", "ignored");
        assert_eq!(
            changed_paths(top, "base").unwrap(),
            paths(&[
                "a.txt",
                "b.txt",
                "c.txt",
                "d.txt",
                "e.txt",
                "f.txt",
                "sub dir/h.txt"
            ])
        );
        assert_eq!(changed_paths(top, "HEAD~0").unwrap().len(), 6);
    }

    #[test]
    fn changed_paths_is_empty_for_an_unchanged_tree() {
        let dir = repo();
        write(dir.path(), "a.txt", "a");
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "base"]);
        assert_eq!(
            changed_paths(dir.path(), "HEAD").unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn a_base_that_is_not_a_commit_is_an_error() {
        let dir = repo();
        write(dir.path(), "a.txt", "a");
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-q", "-m", "base"]);
        let error = changed_paths(dir.path(), "no-such-rev").unwrap_err();
        assert!(error.contains("no-such-rev is not a commit"), "{error}");
        // Taken as a revision, never as an option.
        let error = changed_paths(dir.path(), "--output=x").unwrap_err();
        assert!(error.contains("--output=x is not a commit"), "{error}");
        assert!(!dir.path().join("x").exists());
    }

    // --- the command, end to end -----------------------------------------------------------------

    /// A git checkout holding a workspace: a (gungraun), b (gungraun, depends on a), c (no
    /// gungraun bench, dev-depends on b).
    fn workspace() -> tempfile::TempDir {
        let dir = repo();
        let top = dir.path();
        write(
            top,
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\", \"crates/b\", \"crates/c\"]\n",
        );
        let package = |name: &str, deps: &str| {
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobenches = false\n{deps}"
            )
        };
        write(top, "crates/a/Cargo.toml", &package("a", ""));
        write(
            top,
            "crates/b/Cargo.toml",
            &package("b", "\n[dependencies]\na = { path = \"../a\" }\n"),
        );
        write(
            top,
            "crates/c/Cargo.toml",
            &package("c", "\n[dev-dependencies]\nb = { path = \"../b\" }\n"),
        );
        for name in ["a", "b", "c"] {
            write(top, &format!("crates/{name}/src/lib.rs"), "\n");
        }
        for name in ["a", "b"] {
            write(top, &format!("crates/{name}/benches/gungraun.rs"), "\n");
        }
        git(top, &["add", "-A"]);
        git(top, &["commit", "-q", "-m", "base"]);
        dir
    }

    #[test]
    fn the_command_reads_the_workspace_and_the_checkout() {
        let dir = workspace();
        let top = dir.path();
        assert_eq!(
            run(&top.join("crates/b"), "HEAD").unwrap(),
            "skip\ta\tno input changed; its inputs: crates/a\nskip\tb\tno input changed; its inputs: crates/a, crates/b\n"
        );
        write(top, "crates/a/src/lib.rs", "pub fn f() {}\n");
        assert_eq!(
            run(top, "HEAD").unwrap(),
            "run\ta\tcrates/a/src/lib.rs changed in its own crate\nrun\tb\tcrates/a/src/lib.rs changed in a, one of its inputs\n"
        );
        write(top, "crates/a/src/lib.rs", "\n");
        write(top, "crates/c/src/lib.rs", "pub fn g() {}\n");
        assert_eq!(
            run(top, "HEAD").unwrap(),
            "skip\ta\tno input changed; its inputs: crates/a\nskip\tb\tno input changed; its inputs: crates/a, crates/b\n"
        );
        write(
            top,
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\", \"crates/b\", \"crates/c\"]\n# edited\n",
        );
        assert!(
            run(top, "HEAD")
                .unwrap()
                .starts_with("run\ta\tCargo.toml is in no workspace member")
        );
        let error = run(top, "nope").unwrap_err();
        assert!(error.contains("nope is not a commit"), "{error}");
    }
}
