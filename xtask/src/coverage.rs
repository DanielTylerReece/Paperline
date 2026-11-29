// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compares public functions with benchmark cases and exemptions.

use crate::{bench_cases, exemptions, public_fns, workspace};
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
    /// Bench paths that name no public function at its defining path.
    pub unknown_benches: Vec<String>,
    /// Exemptions for functions that do not exist.
    pub stale_exemptions: Vec<String>,
}

impl Report {
    /// True when nothing is missing, unknown or stale.
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty()
            && self.unknown_benches.is_empty()
            && self.stale_exemptions.is_empty()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for path in &self.missing {
            writeln!(f, "MISSING benchmark: {path}")?;
        }
        for path in &self.unknown_benches {
            writeln!(
                f,
                "UNKNOWN bench path (not a public fn at its defining path): {path}"
            )?;
        }
        for path in &self.stale_exemptions {
            writeln!(f, "STALE exemption (no such public fn): {path}")?;
        }
        let verdict = if self.is_clean() { "ok" } else { "FAILED" };
        writeln!(
            f,
            "bench-coverage {verdict}: {} public functions checked",
            self.public
        )
    }
}

/// A bench path covers `function` when it equals it or names one instantiation (`function::<..>`).
fn covers(bench: &str, function: &str) -> bool {
    bench == function
        || bench
            .strip_prefix(function)
            .is_some_and(|rest| rest.starts_with("::<"))
}

/// Pure comparison used by [`run`].
pub fn compare(
    public: &BTreeSet<String>,
    benches: &BTreeSet<String>,
    exempt: &BTreeSet<String>,
) -> Report {
    Report {
        public: public.len(),
        missing: public
            .iter()
            .filter(|f| !exempt.contains(*f) && !benches.iter().any(|b| covers(b, f)))
            .cloned()
            .collect(),
        unknown_benches: benches
            .iter()
            .filter(|b| !public.iter().any(|f| covers(b, f)))
            .cloned()
            .collect(),
        stale_exemptions: exempt.difference(public).cloned().collect(),
    }
}

/// Checks every library crate of the workspace at `root`.
pub fn run(root: &Path) -> Result<Report, String> {
    let crates = workspace::lib_crates(&workspace::cargo_metadata(root)?)?;
    let mut public = BTreeSet::new();
    let mut benches = BTreeSet::new();
    for krate in &crates {
        public.extend(public_fns::public_fns(&krate.ident, &krate.src_root)?);
        let cases = krate.manifest_dir.join("benches").join("cases.rs");
        if cases.is_file() {
            let source = std::fs::read_to_string(&cases)
                .map_err(|e| format!("reading {}: {e}", cases.display()))?;
            benches.extend(bench_cases::bench_paths(&source)?);
        }
    }
    let exempt = exemptions::load(&root.join("bench-exempt.toml"))?;
    Ok(compare(&public, &benches, &exempt))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn every_function_benched_is_clean() {
        let report = compare(
            &set(&["pl_x::a", "pl_x::T::b"]),
            &set(&["pl_x::a", "pl_x::T::b"]),
            &set(&[]),
        );
        assert!(report.is_clean());
        assert_eq!(report.public, 2);
    }

    #[test]
    fn unbenched_function_is_missing() {
        let report = compare(&set(&["pl_x::a", "pl_x::b"]), &set(&["pl_x::a"]), &set(&[]));
        assert_eq!(report.missing, vec!["pl_x::b"]);
        assert!(!report.is_clean());
    }

    #[test]
    fn exemption_covers_a_function() {
        let report = compare(&set(&["pl_x::a"]), &set(&[]), &set(&["pl_x::a"]));
        assert!(report.is_clean());
    }

    #[test]
    fn instantiation_covers_a_generic_function_but_a_prefix_does_not() {
        let report = compare(
            &set(&["pl_x::g", "pl_x::gg"]),
            &set(&["pl_x::g::<u8>"]),
            &set(&[]),
        );
        assert_eq!(report.missing, vec!["pl_x::gg"]);
        assert!(report.unknown_benches.is_empty());
    }

    #[test]
    fn bench_for_a_non_public_path_is_unknown() {
        let report = compare(
            &set(&["pl_x::m::a"]),
            &set(&["pl_x::m::a", "pl_x::a"]),
            &set(&[]),
        );
        assert_eq!(report.unknown_benches, vec!["pl_x::a"]);
    }

    #[test]
    fn exemption_for_a_missing_function_is_stale() {
        let report = compare(&set(&[]), &set(&[]), &set(&["pl_x::gone"]));
        assert_eq!(report.stale_exemptions, vec!["pl_x::gone"]);
    }

    #[test]
    fn report_lists_findings_then_a_verdict() {
        let report = compare(&set(&["pl_x::a"]), &set(&[]), &set(&[]));
        assert_eq!(
            report.to_string(),
            "MISSING benchmark: pl_x::a\nbench-coverage FAILED: 1 public functions checked\n"
        );
    }
}
