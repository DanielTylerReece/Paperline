// SPDX-License-Identifier: AGPL-3.0-or-later
//! `bench-exempt.toml`: public functions excused from benchmarking, each with a reason.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExemptFile {
    #[serde(default)]
    exempt: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    reason: String,
}

/// Parses the exemption file. Every entry needs a non-blank reason; paths must be unique.
pub fn parse(source: &str) -> Result<BTreeSet<String>, String> {
    let file: ExemptFile = toml::from_str(source).map_err(|e| format!("bench-exempt.toml: {e}"))?;
    let mut paths = BTreeSet::new();
    for entry in file.exempt {
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: `{}` has no reason", entry.path));
        }
        if !paths.insert(entry.path.clone()) {
            return Err(format!(
                "bench-exempt.toml: `{}` is listed twice",
                entry.path
            ));
        }
    }
    Ok(paths)
}

/// Reads and parses the exemption file at `path`.
pub fn load(path: &Path) -> Result<BTreeSet<String>, String> {
    let source =
        std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse(&source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_exempts_nothing() {
        assert!(parse("# no exemptions\n").unwrap().is_empty());
    }

    #[test]
    fn entries_with_reasons_are_accepted() {
        let src = "[[exempt]]\npath = \"pl_x::a\"\nreason = \"trivial getter\"\n";
        assert_eq!(parse(src).unwrap(), BTreeSet::from(["pl_x::a".to_owned()]));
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
}
