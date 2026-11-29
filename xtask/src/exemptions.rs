// SPDX-License-Identifier: AGPL-3.0-or-later
//! `bench-exempt.toml`: public functions excused from benchmarking, and item-position macro
//! invocations whose items the gate cannot read, each with a reason.
//!
//! ```toml
//! [[exempt]]
//! path = "pl_crate::module::function"   # a function id as `MISSING benchmark:` prints it
//! reason = "why a benchmark would measure nothing useful"
//!
//! [[exempt_macro]]
//! file = "crates/pl-crate/src/lib.rs"    # workspace-relative, as the gate's error prints it
//! macro = "include"                      # the macro path as written, without `!`
//! reason = "why the functions it defines need no benchmark"
//! ```

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExemptFile {
    #[serde(default)]
    exempt: Vec<Entry>,
    #[serde(default)]
    exempt_macro: Vec<MacroEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MacroEntry {
    file: String,
    #[serde(rename = "macro")]
    mac: String,
    reason: String,
}

/// The parsed exemption file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exemptions {
    /// Exempt function ids.
    pub paths: BTreeSet<String>,
    /// Exempt macro invocations: (workspace-relative file, macro path).
    pub macros: BTreeSet<(String, String)>,
}

/// Parses the exemption file. Every entry needs a non-blank reason; entries must be unique.
pub fn parse(source: &str) -> Result<Exemptions, String> {
    let file: ExemptFile = toml::from_str(source).map_err(|e| format!("bench-exempt.toml: {e}"))?;
    let mut exemptions = Exemptions::default();
    for entry in file.exempt {
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: `{}` has no reason", entry.path));
        }
        if !exemptions.paths.insert(entry.path.clone()) {
            return Err(format!(
                "bench-exempt.toml: `{}` is listed twice",
                entry.path
            ));
        }
    }
    for entry in file.exempt_macro {
        let shown = format!("macro `{}!` in {}", entry.mac, entry.file);
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: {shown} has no reason"));
        }
        if !exemptions.macros.insert((entry.file, entry.mac)) {
            return Err(format!("bench-exempt.toml: {shown} is listed twice"));
        }
    }
    Ok(exemptions)
}

/// Reads and parses the exemption file at `path`.
pub fn load(path: &Path) -> Result<Exemptions, String> {
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse(&source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_exempts_nothing() {
        assert_eq!(parse("# no exemptions\n").unwrap(), Exemptions::default());
    }

    #[test]
    fn entries_with_reasons_are_accepted() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"trivial getter\"\n";
        assert_eq!(
            parse(src).unwrap().paths,
            BTreeSet::from(["pl_x::a".to_owned()])
        );
    }

    #[test]
    fn blank_reason_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"  \"\n";
        assert_eq!(
            parse(src).unwrap_err(),
            "bench-exempt.toml: `pl_x::a` has no reason"
        );
    }

    #[test]
    fn duplicate_path_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\n[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\n";
        assert_eq!(
            parse(src).unwrap_err(),
            "bench-exempt.toml: `pl_x::a` is listed twice"
        );
    }

    #[test]
    fn unknown_field_is_rejected() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"r\"\nuntil = \"later\"\n";
        assert!(parse(src).unwrap_err().contains("unknown field"));
    }

    const MACRO: &str =
        "[[exempt_macro]]\nfile = \"crates/pl-x/src/lib.rs\"\nmacro = \"include\"\n";

    #[test]
    fn macro_invocations_are_exempted_by_file_and_macro() {
        let src = format!("{MACRO}reason = \"generated bindings\"\n");
        assert_eq!(
            parse(&src).unwrap().macros,
            BTreeSet::from([("crates/pl-x/src/lib.rs".to_owned(), "include".to_owned())])
        );
    }

    #[test]
    fn macro_exemption_needs_a_reason() {
        let src = format!("{MACRO}reason = \"\"\n");
        assert_eq!(
            parse(&src).unwrap_err(),
            "bench-exempt.toml: macro `include!` in crates/pl-x/src/lib.rs has no reason"
        );
    }

    #[test]
    fn duplicate_macro_exemption_is_rejected() {
        let src = format!("{MACRO}reason = \"r\"\n{MACRO}reason = \"r\"\n");
        assert_eq!(
            parse(&src).unwrap_err(),
            "bench-exempt.toml: macro `include!` in crates/pl-x/src/lib.rs is listed twice"
        );
    }

    #[test]
    fn macro_exemption_rejects_unknown_and_missing_fields() {
        let unknown = format!("{MACRO}reason = \"r\"\nline = 3\n");
        assert!(parse(&unknown).unwrap_err().contains("unknown field"));
        let missing = "[[exempt_macro]]\nfile = \"crates/pl-x/src/lib.rs\"\nreason = \"r\"\n";
        assert!(parse(missing).unwrap_err().contains("missing field"));
    }
}
