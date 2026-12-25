// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compares each library crate's public functions with its benchmark cases and the exemptions.
//!
//! A case covers a function when its declared path and at least one path its run body calls
//! both resolve to that function (the defining path or any re-export, see [`public_fns`]). Each
//! case covers at most one function, assigned by a maximum matching, and only functions of the
//! crate whose `benches/cases.rs` holds it. Every finding and error is collected before the check
//! ends.
//!
//! Limit (documented, not checked): a trait path such as `pl_x::Tr::m` names the default method
//! and every implementation of `m`, so it needs one case per implementation, but which
//! implementation a case exercises is decided by the type of the receiver expression in its run
//! body (`pl_x::Tr::m(&x)`), which a token scanner cannot infer. Matching the closure's argument
//! type against impl self types would be wrong whenever the receiver is derived from the argument
//! (`&v[0]`, `&pair.0`). Cases can name the implementation instead: `pl_x::Type::m` resolves to
//! the impl for that crate type.
//!
//! Every library crate must inherit the workspace lints, and the workspace must deny
//! `unnameable_types`, so no public function can return a type whose methods the scanner cannot
//! reach by name.

use crate::bench_cases::{self, Case};
use crate::exemptions;
use crate::public_fns::{self, CrateApi, OpaqueKind};
use crate::workspace::{self, LibCrate};
use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

/// The outcome of a coverage check.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Number of public functions found.
    pub public: usize,
    /// Public functions with neither a bench case nor an exemption.
    pub missing: Vec<String>,
    /// Bench paths that name no public function of their crate.
    pub unknown_benches: Vec<String>,
    /// Exemptions for functions that do not exist.
    pub stale_exemptions: Vec<String>,
    /// Macro exemptions (`file macro!`) matching no unreadable invocation.
    pub stale_macro_exemptions: Vec<String>,
    /// Problems that make the check exit 2: unreadable sources or macros, cases whose run body
    /// does not call the declared function, broken harness wiring.
    pub errors: Vec<String>,
}

impl Report {
    /// True when nothing is missing, unknown, stale or in error.
    pub fn is_clean(&self) -> bool {
        self.exit_code() == 0
    }

    /// 2 when there are errors, 1 when there are findings, else 0.
    pub fn exit_code(&self) -> u8 {
        if !self.errors.is_empty() {
            2
        } else if self.missing.is_empty()
            && self.unknown_benches.is_empty()
            && self.stale_exemptions.is_empty()
            && self.stale_macro_exemptions.is_empty()
        {
            0
        } else {
            1
        }
    }
}

/// The findings and the verdict; [`Report::errors`] are printed separately (to stderr).
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for path in &self.missing {
            writeln!(f, "MISSING benchmark: {path}")?;
        }
        for path in &self.unknown_benches {
            writeln!(
                f,
                "UNKNOWN bench path (names no public function of its crate, by defining path or re-export): {path}"
            )?;
        }
        for path in &self.stale_exemptions {
            writeln!(f, "STALE exemption (no such public fn): {path}")?;
        }
        for invocation in &self.stale_macro_exemptions {
            writeln!(
                f,
                "STALE exemption (no such macro invocation): {invocation}"
            )?;
        }
        let verdict = if self.is_clean() { "ok" } else { "FAILED" };
        writeln!(
            f,
            "bench-coverage {verdict}: {} public functions checked",
            self.public
        )
    }
}

/// Checks one crate's functions against the cases from its `benches/cases.rs`.
pub fn check(api: &CrateApi, cases: &[Case], exempt: &BTreeSet<String>, report: &mut Report) {
    report.public += api.count();
    let mut edges = Vec::new();
    for case in cases {
        let declared = api.resolve(&case.path);
        if declared.is_empty() {
            report.unknown_benches.push(case.path_text.clone());
            continue;
        }
        let called: BTreeSet<usize> = case.calls.iter().flat_map(|c| api.resolve(c)).collect();
        let covered: Vec<usize> = declared.intersection(&called).copied().collect();
        if covered.is_empty() {
            report.errors.push(format!(
                "case {} declares {} but its run body does not call it; call it by its full path, e.g. `{}(..)`",
                case.id, case.path_text, case.path_text
            ));
            continue;
        }
        edges.push(
            covered
                .into_iter()
                .filter(|&f| !exempt.contains(api.id(f)))
                .collect::<Vec<_>>(),
        );
    }
    let matched = max_matching(&edges, api.count());
    for (f, &is_matched) in matched.iter().enumerate() {
        if !is_matched && !exempt.contains(api.id(f)) {
            report.missing.push(api.id(f).to_owned());
        }
    }
}

/// Which functions a maximum matching of cases to functions covers (each case covers one).
fn max_matching(edges: &[Vec<usize>], functions: usize) -> Vec<bool> {
    fn augment(
        case: usize,
        edges: &[Vec<usize>],
        owner: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for &f in &edges[case] {
            if seen[f] {
                continue;
            }
            seen[f] = true;
            if owner[f].is_none_or(|other| augment(other, edges, owner, seen)) {
                owner[f] = Some(case);
                return true;
            }
        }
        false
    }
    let mut owner = vec![None; functions];
    for case in 0..edges.len() {
        augment(case, edges, &mut owner, &mut vec![false; functions]);
    }
    owner.iter().map(Option::is_some).collect()
}

/// Checks every library crate of the workspace at `root`.
pub fn run(root: &Path) -> Result<Report, String> {
    let crates = workspace::lib_crates(&workspace::cargo_metadata(root)?)?;
    let exempt = exemptions::load(&root.join("bench-exempt.toml"))?;
    let mut report = Report::default();
    check_workspace_lints(root, &mut report.errors);
    let mut ids = BTreeSet::new();
    let mut used_macros = BTreeSet::new();
    for krate in &crates {
        check_crate_lints(krate, &mut report.errors);
        let api = public_fns::scan(&krate.ident, &krate.src_root);
        report.errors.extend(api.errors.iter().cloned());
        for opaque in &api.opaque {
            let key = (
                relative(root, &opaque.file),
                opaque.mac.clone(),
                opaque.ordinal,
            );
            if exempt.macros.contains(&key) {
                used_macros.insert(key);
            } else {
                let (file, mac, n) = key;
                let what = match opaque.kind {
                    OpaqueKind::Macro => {
                        format!("invocation {n} of macro `{mac}!` has no items the gate can read")
                    }
                    OpaqueKind::Attribute => format!(
                        "invocation {n} of attribute macro `#[{mac}]` hides what the item expands to"
                    ),
                    OpaqueKind::Derive => format!(
                        "invocation {n} of `#[{mac}]` is not a trait-only derive and may generate functions the gate cannot see"
                    ),
                    OpaqueKind::Lint => format!(
                        "invocation {n} of `#[{mac}]` lets a public fn return a type whose methods the gate cannot name"
                    ),
                };
                report.errors.push(format!(
                    "{file}: {what}; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"{file}\", macro = \"{mac}\", invocation = {n}, reason = \"..\")"
                ));
            }
        }
        ids.extend(api.ids().map(str::to_owned));
        let cases = load_cases(krate, &mut report.errors);
        check(&api, &cases, &exempt.paths, &mut report);
    }
    report.stale_exemptions = exempt.paths.difference(&ids).cloned().collect();
    report.stale_macro_exemptions = exempt
        .macros
        .difference(&used_macros)
        .map(|(file, mac, n)| format!("{file} {mac}! #{n}"))
        .collect();
    Ok(report)
}

/// The crate's cases, after checking that both harness files are bench targets that build by
/// default and include and expand `cases.rs`. A crate without `benches/cases.rs` has no cases.
fn load_cases(krate: &LibCrate, errors: &mut Vec<String>) -> Vec<Case> {
    let dir = krate.manifest_dir.join("benches");
    let cases_rs = dir.join("cases.rs");
    if !cases_rs.is_file() {
        return Vec::new();
    }
    let cases = match read(&cases_rs).and_then(|source| bench_cases::cases_in(&source, Some(&dir)))
    {
        Ok(cases) => cases,
        Err(e) => {
            errors.push(format!("{}: {e}", cases_rs.display()));
            Vec::new()
        }
    };
    for harness in ["divan", "gungraun"] {
        let file = dir.join(format!("{harness}.rs"));
        if !krate.bench_targets.contains(&file) {
            errors.push(format!(
                "{}: not a bench target of {} that builds by default (a [[bench]] without required-features)",
                file.display(),
                krate.ident
            ));
        }
        if let Err(e) = read(&file).and_then(|source| bench_cases::check_harness(&source, harness))
        {
            errors.push(format!("{}: {e}", file.display()));
        }
    }
    cases
}

/// The workspace must deny `unnameable_types` (see the module documentation).
fn check_workspace_lints(root: &Path, errors: &mut Vec<String>) {
    let manifest = root.join("Cargo.toml");
    let level = read_toml(&manifest).ok().and_then(|toml| {
        let lint = toml
            .get("workspace")?
            .get("lints")?
            .get("rust")?
            .get("unnameable_types")?;
        let level = lint.as_str().or_else(|| lint.get("level")?.as_str())?;
        Some(level.to_owned())
    });
    if !matches!(level.as_deref(), Some("deny" | "forbid")) {
        errors.push(format!(
            "{}: `[workspace.lints.rust] unnameable_types` must be \"deny\" or \"forbid\" (a `pub` type in a private module returned by a public fn would hide its methods)",
            manifest.display()
        ));
    }
}

/// A library crate must inherit the workspace lints, or `unnameable_types` does not apply to it.
fn check_crate_lints(krate: &LibCrate, errors: &mut Vec<String>) {
    let manifest = krate.manifest_dir.join("Cargo.toml");
    let inherits = read_toml(&manifest).ok().is_some_and(|toml| {
        toml.get("lints")
            .and_then(|lints| lints.get("workspace"))
            .and_then(toml::Value::as_bool)
            == Some(true)
    });
    if !inherits {
        errors.push(format!(
            "{}: library crates must inherit the workspace lints (`[lints] workspace = true`), which deny unnameable_types",
            manifest.display()
        ));
    }
}

fn read_toml(path: &Path) -> Result<toml::Table, String> {
    read(path).and_then(|source| toml::from_str(&source).map_err(|e| e.to_string()))
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("reading: {e}"))
}

/// `path` relative to the workspace root, with `/` separators, as exemptions name files.
fn relative(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Temporary workspaces for tests that run the whole check (`run`, and the CLI in `main`).
#[cfg(test)]
pub(crate) mod fixture {
    use std::fs;
    use std::path::Path;

    /// The manifest of member `x`: package `pl-x` (crate `pl_x`) with both bench targets.
    pub const MEMBER_TOML: &str = "[package]\nname = \"pl-x\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobenches = false\n\n[[bench]]\nname = \"divan\"\nharness = false\n\n[[bench]]\nname = \"gungraun\"\nharness = false\n\n[lints]\nworkspace = true\n";
    /// The workspace manifest for `members` (a TOML array body such as `"x", "y"`).
    pub fn root_toml(members: &str) -> String {
        format!(
            "[workspace]\nresolver = \"3\"\nmembers = [{members}]\n\n[workspace.lints.rust]\nunnameable_types = \"deny\"\n"
        )
    }
    pub const DIVAN: &str = "include!(\"cases.rs\");\ncases!(divan);\nfn main() {}\n";
    pub const GUNGRAUN: &str = "include!(\"cases.rs\");\ncases!(gungraun);\n";

    /// A `cases.rs` holding the cases in `body`.
    pub fn cases_rs(body: &str) -> String {
        format!(
            "macro_rules! cases {{\n    ($harness:ident) => {{\n        pl_bench::benches! {{ $harness;\n {body}\n }}\n    }};\n}}\n"
        )
    }

    pub fn write(root: &Path, rel: &str, body: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// A workspace with one member `x` whose library is `lib`, with the cases `cases` and the
    /// exemption file `exempt`.
    pub fn workspace(lib: &str, cases: &str, exempt: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", &root_toml("\"x\""));
        write(root, "bench-exempt.toml", exempt);
        write(root, "x/Cargo.toml", MEMBER_TOML);
        write(root, "x/src/lib.rs", lib);
        write(root, "x/benches/cases.rs", &cases_rs(cases));
        write(root, "x/benches/divan.rs", DIVAN);
        write(root, "x/benches/gungraun.rs", GUNGRAUN);
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{self, write};
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn api(ident: &str, lib: &str) -> (tempfile::TempDir, public_fns::CrateApi) {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "src/lib.rs", lib);
        let api = public_fns::scan(ident, &dir.path().join("src/lib.rs"));
        assert!(
            api.errors.is_empty() && api.opaque.is_empty(),
            "{:?}",
            api.errors
        );
        (dir, api)
    }

    /// Checks the crate `pl_x` with library `lib` against `cases` and the exempt ids `exempt`.
    fn check_src(lib: &str, cases: &str, exempt: &[&str]) -> Report {
        let (_dir, api) = api("pl_x", lib);
        let cases = bench_cases::cases(&fixture::cases_rs(cases)).unwrap();
        let mut report = Report::default();
        check(&api, &cases, &set(exempt), &mut report);
        report
    }

    const AB: &str = "pub fn a() {}\npub struct T;\nimpl T { pub fn b(&self) {} }\n";
    const CASE_A: &str = "a => pl_x::a { setup: (), run: |u: ()| pl_x::a() }";
    const CASE_B: &str = "b => pl_x::T::b { setup: pl_x::T, run: |t: pl_x::T| pl_x::T::b(&t) }";

    #[test]
    fn every_function_benched_is_clean() {
        let report = check_src(AB, &format!("{CASE_A}\n{CASE_B}"), &[]);
        assert!(report.is_clean(), "{report}");
        assert_eq!(report.public, 2);
    }

    #[test]
    fn a_case_that_borrows_its_input_covers_its_function() {
        for case_b in [
            "b => pl_x::T::b { setup: pl_x::T, run: |t: &pl_x::T| pl_x::T::b(t) }",
            "b => pl_x::T::b { setup: pl_x::T, run: |t: &mut pl_x::T| pl_x::T::b(t) }",
        ] {
            let report = check_src(AB, &format!("{CASE_A}\n{case_b}"), &[]);
            assert!(report.is_clean(), "{case_b}\n{report}");
            assert_eq!(report.public, 2);
        }
        let report = check_src(
            AB,
            &format!(
                "{CASE_A}\nb => pl_x::T::b {{ setup: pl_x::T, run: |t: &pl_x::T| pl_x::a() }}"
            ),
            &[],
        );
        assert_eq!(report.missing, vec!["pl_x::T::b"]);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("case b declares pl_x::T::b")),
            "{report}"
        );
    }

    #[test]
    fn unbenched_function_is_missing() {
        let report = check_src(AB, CASE_A, &[]);
        assert_eq!(report.missing, vec!["pl_x::T::b"]);
        assert!(!report.is_clean());
    }

    #[test]
    fn exemption_covers_a_function() {
        let report = check_src(AB, CASE_A, &["pl_x::T::b"]);
        assert!(report.is_clean(), "{report}");
    }

    #[test]
    fn instantiation_covers_a_generic_function_but_a_prefix_does_not() {
        let report = check_src(
            "pub fn g<T>() {}\npub fn gg() {}\n",
            "g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g::<u8>() }",
            &[],
        );
        assert_eq!(report.missing, vec!["pl_x::gg"]);
        assert!(report.unknown_benches.is_empty());
    }

    #[test]
    fn bench_for_a_non_public_path_is_unknown() {
        let report = check_src(
            "pub mod m { pub fn a() {} }\nmod hidden { pub fn h() {} }\n",
            "a => pl_x::m::a { setup: (), run: |u: ()| pl_x::m::a() }\n\
             top => pl_x::a { setup: (), run: |u: ()| pl_x::a() }\n\
             h => pl_x::hidden::h { setup: (), run: |u: ()| pl_x::hidden::h() }",
            &[],
        );
        assert_eq!(report.unknown_benches, vec!["pl_x::a", "pl_x::hidden::h"]);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn case_may_name_a_reexport_and_call_any_path_to_the_function() {
        let report = check_src(
            "mod b { pub fn f() {} pub struct S; impl S { pub fn m(&self) {} } }\n\
             pub use b::f;\npub use b::S as Renamed;\n",
            "f => pl_x::f { setup: (), run: |u: ()| pl_x::b::f() }\n\
             m => pl_x::Renamed::m { setup: pl_x::Renamed, run: |s: pl_x::Renamed| pl_x::Renamed::m(&s) }",
            &[],
        );
        assert!(report.is_clean(), "{report}{:?}", report.errors);
        assert_eq!(report.public, 2);
    }

    #[test]
    fn run_body_that_does_not_call_the_declared_fn_is_an_error() {
        let lib = "pub mod m { pub fn a() {} pub fn other() {} }\n";
        let bodies = [
            "pl_x::m::other()",
            "{ let _ = \"pl_x::m::a()\"; pl_x::m::other() }",
            "{ let _ = stringify!(pl_x::m::a()); pl_x::m::other() }",
            "{ let f = pl_x::m::a; pl_x::m::other() }",
            "pl_x::m::ab()",
            "pl_x::n::m::a()",
        ];
        for body in bodies {
            let report = check_src(
                lib,
                &format!(
                    "a => pl_x::m::a {{ setup: (), run: |u: ()| {body} }}\n\
                     o => pl_x::m::other {{ setup: (), run: |u: ()| pl_x::m::other() }}"
                ),
                &[],
            );
            assert_eq!(
                report.errors,
                vec![
                    "case a declares pl_x::m::a but its run body does not call it; call it by its full path, e.g. `pl_x::m::a(..)`"
                ],
                "{body}"
            );
            assert_eq!(report.missing, vec!["pl_x::m::a"], "{body}");
            assert_eq!(report.exit_code(), 2);
        }
    }

    #[test]
    fn run_body_may_call_a_generic_fn_with_or_without_turbofish() {
        let report = check_src(
            "pub fn g<T>(_: T) {}\npub fn h<T>(_: T) {}\n",
            "g => pl_x::g::<u8> { setup: (), run: |u: ()| pl_x::g(1u8) }\n\
             h => pl_x::h { setup: (), run: |u: ()| pl_x::h::<u8>(1) }",
            &[],
        );
        assert!(report.is_clean(), "{report}{:?}", report.errors);
    }

    #[test]
    fn a_path_only_in_setup_does_not_count() {
        let report = check_src(
            "pub fn a() {}\n",
            "a => pl_x::a { setup: pl_x::a(), run: |u: ()| () }",
            &[],
        );
        assert!(report.errors[0].starts_with("case a declares pl_x::a"));
    }

    #[test]
    fn trait_methods_need_one_case_per_implementation() {
        let lib = "pub trait Tr { fn m(&self) -> u8 { 0 } }\n\
                   impl Tr for u8 { fn m(&self) -> u8 { 1 } }\n\
                   impl Tr for u16 {}\n\
                   pub struct S;\nimpl Tr for S { fn m(&self) -> u8 { 2 } }\n";
        let via_trait = "m8 => pl_x::Tr::m { setup: 1u8, run: |v: u8| pl_x::Tr::m(&v) }";
        let via_type = "ms => pl_x::S::m { setup: pl_x::S, run: |s: pl_x::S| pl_x::S::m(&s) }";
        let report = check_src(lib, &format!("{via_trait}\n{via_type}"), &[]);
        assert_eq!(report.public, 3);
        assert_eq!(report.missing, vec!["pl_x::Tr::m"], "{report}");
        let second = "m16 => pl_x::Tr::m { setup: 1u16, run: |v: u16| pl_x::Tr::m(&v) }";
        let report = check_src(lib, &format!("{via_trait}\n{via_type}\n{second}"), &[]);
        assert!(report.is_clean(), "{report}");
    }

    #[test]
    fn a_case_covers_functions_of_its_own_crate_only() {
        let (_x_dir, x) = api("pl_x", "pub fn f() {}\n");
        let (_y_dir, y) = api("pl_y", "pub fn f() {}\n");
        let cases = bench_cases::cases(&fixture::cases_rs(
            "fx => pl_x::f { setup: (), run: |u: ()| pl_x::f() }\n\
             fy => pl_y::f { setup: (), run: |u: ()| pl_y::f() }",
        ))
        .unwrap();
        let mut report = Report::default();
        check(&x, &cases, &BTreeSet::new(), &mut report);
        check(&y, &[], &BTreeSet::new(), &mut report);
        assert_eq!(report.unknown_benches, vec!["pl_y::f"]);
        assert_eq!(report.missing, vec!["pl_y::f"]);
        assert_eq!(report.public, 2);
    }

    #[test]
    fn report_lists_findings_then_a_verdict() {
        let report = Report {
            public: 1,
            missing: vec!["pl_x::a".into()],
            ..Report::default()
        };
        assert_eq!(
            report.to_string(),
            "MISSING benchmark: pl_x::a\nbench-coverage FAILED: 1 public functions checked\n"
        );
        let every = Report {
            public: 1,
            missing: vec!["pl_x::a".into()],
            unknown_benches: vec!["pl_x::b".into()],
            stale_exemptions: vec!["pl_x::c".into()],
            stale_macro_exemptions: vec!["x/src/lib.rs include! #1".into()],
            errors: vec!["not printed by Display".into()],
        };
        assert_eq!(
            every.to_string(),
            "MISSING benchmark: pl_x::a\n\
             UNKNOWN bench path (names no public function of its crate, by defining path or re-export): pl_x::b\n\
             STALE exemption (no such public fn): pl_x::c\n\
             STALE exemption (no such macro invocation): x/src/lib.rs include! #1\n\
             bench-coverage FAILED: 1 public functions checked\n"
        );
    }

    #[test]
    fn exit_code_is_two_for_errors_one_for_findings_zero_when_clean() {
        let clean = Report::default();
        assert_eq!(clean.exit_code(), 0);
        let findings = Report {
            missing: vec!["pl_x::a".into()],
            ..Report::default()
        };
        assert_eq!(findings.exit_code(), 1);
        let errors = Report {
            missing: vec!["pl_x::a".into()],
            errors: vec!["e".into()],
            ..Report::default()
        };
        assert_eq!(errors.exit_code(), 2);
    }

    #[test]
    fn run_collects_every_finding_and_error_before_failing() {
        let dir = fixture::workspace(
            "pub fn a() {}\npub fn b() {}\npub fn other() {}\ninclude!(\"gen.rs\");\n",
            "a => pl_x::a { setup: (), run: |u: ()| pl_x::other() }\n\
             o => pl_x::other { setup: (), run: |u: ()| pl_x::other() }\n\
             n => pl_x::nope { setup: (), run: |u: ()| pl_x::nope() }",
            "[[exempt]]\npath = \"pl_x::gone\"\nreason = \"r\"\n\
             [[exempt_macro]]\nfile = \"x/src/lib.rs\"\nmacro = \"never\"\ninvocation = 1\nreason = \"r\"\n",
        );
        let root = dir.path();
        // A second member without a gungraun harness.
        write(root, "Cargo.toml", &fixture::root_toml("\"x\", \"y\""));
        write(
            root,
            "y/Cargo.toml",
            &fixture::MEMBER_TOML
                .replace("pl-x", "pl-y")
                .replace("\n[[bench]]\nname = \"gungraun\"\nharness = false\n", ""),
        );
        write(root, "y/src/lib.rs", "pub fn y() {}\n");
        write(
            root,
            "y/benches/cases.rs",
            &fixture::cases_rs("y => pl_y::y { setup: (), run: |u: ()| pl_y::y() }"),
        );
        write(root, "y/benches/divan.rs", fixture::DIVAN);
        let report = run(root).unwrap();
        let y_gungraun = root.join("y/benches/gungraun.rs");
        assert_eq!(
            report.errors,
            vec![
                "x/src/lib.rs: invocation 1 of macro `include!` has no items the gate can read; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"x/src/lib.rs\", macro = \"include\", invocation = 1, reason = \"..\")".to_owned(),
                "case a declares pl_x::a but its run body does not call it; call it by its full path, e.g. `pl_x::a(..)`".to_owned(),
                format!(
                    "{}: not a bench target of pl_y that builds by default (a [[bench]] without required-features)",
                    y_gungraun.display()
                ),
                format!("{}: reading: No such file or directory (os error 2)", y_gungraun.display()),
            ]
        );
        assert_eq!(report.missing, vec!["pl_x::a", "pl_x::b"]);
        assert_eq!(report.unknown_benches, vec!["pl_x::nope"]);
        assert_eq!(report.stale_exemptions, vec!["pl_x::gone"]);
        assert_eq!(
            report.stale_macro_exemptions,
            vec!["x/src/lib.rs never! #1"]
        );
        assert_eq!(report.public, 4);
        assert_eq!(report.exit_code(), 2);
    }

    #[test]
    fn run_accepts_an_exempted_macro_invocation() {
        let dir = fixture::workspace(
            "include!(\"gen.rs\");\npub fn a() {}\n#[tracing::instrument]\npub fn b() {}\ninclude!(\"other.rs\");\n",
            &format!("{CASE_A}\nb => pl_x::b {{ setup: (), run: |u: ()| pl_x::b() }}"),
            "[[exempt_macro]]\nfile = \"x/src/lib.rs\"\nmacro = \"include\"\ninvocation = 1\nreason = \"generated\"\n\
             [[exempt_macro]]\nfile = \"x/src/lib.rs\"\nmacro = \"tracing::instrument\"\ninvocation = 1\nreason = \"spans only\"\n",
        );
        let report = run(dir.path()).unwrap();
        // The exemption names invocation 1 only: the second `include!` still fails.
        assert_eq!(
            report.errors,
            vec![
                "x/src/lib.rs: invocation 2 of macro `include!` has no items the gate can read; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"x/src/lib.rs\", macro = \"include\", invocation = 2, reason = \"..\")"
            ]
        );
        assert!(report.missing.is_empty() && report.stale_macro_exemptions.is_empty());
    }

    #[test]
    fn attribute_macro_error_names_the_attribute() {
        let dir = fixture::workspace("#[tracing::instrument]\npub fn a() {}\n", CASE_A, "");
        assert_eq!(
            run(dir.path()).unwrap().errors,
            vec![
                "x/src/lib.rs: invocation 1 of attribute macro `#[tracing::instrument]` hides what the item expands to; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"x/src/lib.rs\", macro = \"tracing::instrument\", invocation = 1, reason = \"..\")"
            ]
        );
    }

    #[test]
    fn run_reports_derives_and_lint_allowances_and_accepts_their_exemptions() {
        let lib = "#[derive(new)]\npub struct S;\n\
                   mod imp { #[allow(unnameable_types)] pub struct H; }\n\
                   pub fn a() -> imp::H { imp::H }\n";
        let dir = fixture::workspace(lib, CASE_A, "");
        assert_eq!(
            run(dir.path()).unwrap().errors,
            vec![
                "x/src/lib.rs: invocation 1 of `#[derive(new)]` is not a trait-only derive and may generate functions the gate cannot see; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"x/src/lib.rs\", macro = \"derive(new)\", invocation = 1, reason = \"..\")",
                "x/src/lib.rs: invocation 1 of `#[allow(unnameable_types)]` lets a public fn return a type whose methods the gate cannot name; exempt it in bench-exempt.toml ([[exempt_macro]] file = \"x/src/lib.rs\", macro = \"allow(unnameable_types)\", invocation = 1, reason = \"..\")",
            ]
        );
        let dir = fixture::workspace(
            lib,
            CASE_A,
            "[[exempt_macro]]\nfile = \"x/src/lib.rs\"\nmacro = \"derive(new)\"\ninvocation = 1\nreason = \"constructor only\"\n\
             [[exempt_macro]]\nfile = \"x/src/lib.rs\"\nmacro = \"allow(unnameable_types)\"\ninvocation = 1\nreason = \"no methods\"\n",
        );
        let report = run(dir.path()).unwrap();
        assert!(report.is_clean(), "{report}{:?}", report.errors);
    }

    #[test]
    fn run_requires_library_crates_to_inherit_the_workspace_lints() {
        let dir = fixture::workspace("pub fn a() {}\n", CASE_A, "");
        let root = dir.path();
        write(
            root,
            "x/Cargo.toml",
            &fixture::MEMBER_TOML.replace("\n[lints]\nworkspace = true\n", ""),
        );
        assert_eq!(
            run(root).unwrap().errors,
            vec![format!(
                "{}: library crates must inherit the workspace lints (`[lints] workspace = true`), which deny unnameable_types",
                root.join("x/Cargo.toml").display()
            )]
        );
        write(root, "x/Cargo.toml", fixture::MEMBER_TOML);
        write(
            root,
            "Cargo.toml",
            &fixture::root_toml("\"x\"")
                .replace("unnameable_types = \"deny\"", "unnameable_types = \"warn\""),
        );
        assert_eq!(
            run(root).unwrap().errors,
            vec![format!(
                "{}: `[workspace.lints.rust] unnameable_types` must be \"deny\" or \"forbid\" (a `pub` type in a private module returned by a public fn would hide its methods)",
                root.join("Cargo.toml").display()
            )]
        );
    }

    #[test]
    fn run_requires_both_harnesses_as_default_bench_targets() {
        let dir = fixture::workspace("pub fn a() {}\n", CASE_A, "");
        let root = dir.path();
        write(
            root,
            "x/Cargo.toml",
            &fixture::MEMBER_TOML.replace(
                "name = \"gungraun\"\nharness = false\n",
                "name = \"gungraun\"\nharness = false\nrequired-features = [\"off\"]\n\n[features]\noff = []\n",
            ),
        );
        write(
            root,
            "x/benches/divan.rs",
            "include!(\"cases.rs\");\nfn main() {}\n",
        );
        let report = run(root).unwrap();
        assert_eq!(
            report.errors,
            vec![
                format!(
                    "{}: must contain `include!(\"cases.rs\");` and `cases!(divan);` once each at the top level, without `cfg`",
                    root.join("x/benches/divan.rs").display()
                ),
                format!(
                    "{}: not a bench target of pl_x that builds by default (a [[bench]] without required-features)",
                    root.join("x/benches/gungraun.rs").display()
                ),
            ]
        );
    }
}
