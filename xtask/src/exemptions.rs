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
//! macro = "include"                      # the macro path as written, without `!` or `#[]`
//! invocation = 1                         # which invocation of it in that file, from 1
//! reason = "why the functions it defines need no benchmark"
//!
//! [[exempt_cpp]]
//! class = "paperline::SingleInstance"   # qualified, as `MISSING cpp benchmark:` prints it
//! method = "listen"                      # or "*" for every member of the class
//! reason = "why a QBENCHMARK slot would measure nothing useful"
//!
//! [[exempt_qml]]
//! file = "app/qml/Main.qml"              # repository-relative, as `MISSING qml benchmark:` prints it
//! reason = "why a benchmark_* function would measure nothing useful"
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
    #[serde(default)]
    exempt_cpp: Vec<CppEntry>,
    #[serde(default)]
    exempt_qml: Vec<QmlEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CppEntry {
    class: String,
    method: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QmlEntry {
    file: String,
    reason: String,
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
    invocation: usize,
    reason: String,
}

/// The parsed exemption file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exemptions {
    /// Exempt function ids.
    pub paths: BTreeSet<String>,
    /// Exempt macro invocations: (workspace-relative file, macro path, invocation number).
    pub macros: BTreeSet<(String, String, usize)>,
    /// Exempt C++ members: (qualified class, method or `*` for the whole class).
    pub cpp: BTreeSet<(String, String)>,
    /// Exempt QML component files, repository-relative.
    pub qml: BTreeSet<String>,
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
        if entry.invocation == 0 {
            return Err(format!(
                "bench-exempt.toml: invocation numbers start at 1 (macro `{}` in {})",
                entry.mac, entry.file
            ));
        }
        let shown = format!(
            "invocation {} of macro `{}` in {}",
            entry.invocation, entry.mac, entry.file
        );
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: {shown} has no reason"));
        }
        if !exemptions
            .macros
            .insert((entry.file, entry.mac, entry.invocation))
        {
            return Err(format!("bench-exempt.toml: {shown} is listed twice"));
        }
    }
    for entry in file.exempt_cpp {
        let shown = format!("C++ `{}::{}`", entry.class, entry.method);
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: {shown} has no reason"));
        }
        if !exemptions.cpp.insert((entry.class, entry.method)) {
            return Err(format!("bench-exempt.toml: {shown} is listed twice"));
        }
    }
    for entry in file.exempt_qml {
        let shown = format!("QML `{}`", entry.file);
        if entry.reason.trim().is_empty() {
            return Err(format!("bench-exempt.toml: {shown} has no reason"));
        }
        if !exemptions.qml.insert(entry.file) {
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

    const MACRO: &str = "[[exempt_macro]]\nfile = \"crates/pl-x/src/lib.rs\"\nmacro = \"include\"\ninvocation = 2\n";

    #[test]
    fn macro_invocations_are_exempted_one_by_one() {
        let src = format!("{MACRO}reason = \"generated bindings\"\n");
        assert_eq!(
            parse(&src).unwrap().macros,
            BTreeSet::from([("crates/pl-x/src/lib.rs".to_owned(), "include".to_owned(), 2)])
        );
    }

    #[test]
    fn macro_exemption_needs_a_reason() {
        let src = format!("{MACRO}reason = \"\"\n");
        assert_eq!(
            parse(&src).unwrap_err(),
            "bench-exempt.toml: invocation 2 of macro `include` in crates/pl-x/src/lib.rs has no reason"
        );
    }

    #[test]
    fn duplicate_macro_exemption_is_rejected() {
        let src = format!("{MACRO}reason = \"r\"\n{MACRO}reason = \"r\"\n");
        assert_eq!(
            parse(&src).unwrap_err(),
            "bench-exempt.toml: invocation 2 of macro `include` in crates/pl-x/src/lib.rs is listed twice"
        );
        let other = format!(
            "{MACRO}reason = \"r\"\n{}reason = \"r\"\n",
            MACRO.replace("= 2", "= 1")
        );
        assert_eq!(parse(&other).unwrap().macros.len(), 2);
    }

    #[test]
    fn macro_exemption_rejects_unknown_missing_and_zero_fields() {
        let unknown = format!("{MACRO}reason = \"r\"\nline = 3\n");
        assert!(parse(&unknown).unwrap_err().contains("unknown field"));
        let no_invocation = "[[exempt_macro]]\nfile = \"crates/pl-x/src/lib.rs\"\nmacro = \"include\"\nreason = \"r\"\n";
        assert!(parse(no_invocation).unwrap_err().contains("missing field"));
        let zero = format!("{}reason = \"r\"\n", MACRO.replace("= 2", "= 0"));
        assert_eq!(
            parse(&zero).unwrap_err(),
            "bench-exempt.toml: invocation numbers start at 1 (macro `include` in crates/pl-x/src/lib.rs)"
        );
    }

    const CPP: &str = "[[exempt_cpp]]\nclass = \"paperline::InstanceSingleton\"\nmethod = \"*\"\n";
    const QML: &str = "[[exempt_qml]]\nfile = \"app/qml/Main.qml\"\n";

    #[test]
    fn cpp_and_qml_entries_with_reasons_are_accepted() {
        let src = format!("{CPP}reason = \"pointer accessors\"\n{QML}reason = \"the window\"\n");
        let parsed = parse(&src).unwrap();
        assert_eq!(
            parsed.cpp,
            BTreeSet::from([("paperline::InstanceSingleton".to_owned(), "*".to_owned())])
        );
        assert_eq!(parsed.qml, BTreeSet::from(["app/qml/Main.qml".to_owned()]));
    }

    #[test]
    fn cpp_and_qml_entries_need_a_reason() {
        assert_eq!(
            parse(&format!("{CPP}reason = \" \"\n")).unwrap_err(),
            "bench-exempt.toml: C++ `paperline::InstanceSingleton::*` has no reason"
        );
        assert_eq!(
            parse(&format!("{QML}reason = \"\"\n")).unwrap_err(),
            "bench-exempt.toml: QML `app/qml/Main.qml` has no reason"
        );
        assert!(
            parse(&format!("{CPP}\n"))
                .unwrap_err()
                .contains("missing field `reason`")
        );
    }

    #[test]
    fn duplicate_cpp_and_qml_entries_are_rejected() {
        assert_eq!(
            parse(&format!("{CPP}reason = \"r\"\n{CPP}reason = \"r\"\n")).unwrap_err(),
            "bench-exempt.toml: C++ `paperline::InstanceSingleton::*` is listed twice"
        );
        assert_eq!(
            parse(&format!("{QML}reason = \"r\"\n{QML}reason = \"r\"\n")).unwrap_err(),
            "bench-exempt.toml: QML `app/qml/Main.qml` is listed twice"
        );
    }
}
