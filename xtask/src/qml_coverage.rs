// SPDX-License-Identifier: AGPL-3.0-or-later
//! The QML half of `cargo xtask bench-coverage` (spec §16.1, §16.2; Task E17).
//!
//! Matching rules:
//! - Every `.qml` file under `app/qml/` (recursively) is a component file; its base is the file
//!   name without `.qml`, exactly (component names have no `_`).
//! - A component file is covered when some `tests/qml/tst_*.qml` declares
//!   `function benchmark_<Base>(` or `function benchmark_<Base>_<anything>(`, also with QtQuickTest's
//!   `benchmark_once_` prefix, and that function's body holds code: a body that is empty or only
//!   comments does not count (spec §16.2 asks for the name match; an empty body measures nothing).
//!   The base of a function is the text of its name, after `benchmark_` and an `once_`, up to the
//!   first `_`, so `benchmark_DocCardish` benchmarks `DocCardish`, never `DocCard`.
//! - A file can be exempted in `bench-exempt.toml` with `[[exempt_qml]] file = "app/qml/…"` and a
//!   reason; an exemption naming no component file is stale, and stale exemptions fail the check.
//!
//! The scan is textual: comments are blanked first, and string and template literals and escaped
//! characters (regular expressions) are skipped while braces are matched.

use std::collections::BTreeSet;
use std::path::Path;

/// The outcome of the QML check.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct QmlReport {
    /// Component files found under `app/qml/`.
    pub checked: usize,
    /// Component files with neither a benchmark nor an exemption (repository-relative, sorted).
    pub missing: Vec<String>,
    /// Exempt files that are not component files (sorted).
    pub stale: Vec<String>,
}

/// Runs the check over the repository at `root`, with the exempt files (repository-relative).
pub fn run(root: &Path, exempt: &BTreeSet<String>) -> Result<QmlReport, String> {
    let files = component_files(root)?;
    let bases = benchmarked_bases(root)?;
    let missing = files
        .iter()
        .filter(|file| !exempt.contains(*file) && !bases.contains(base_of(file)))
        .cloned()
        .collect();
    let known: BTreeSet<&String> = files.iter().collect();
    let stale = exempt
        .iter()
        .filter(|file| !known.contains(file))
        .cloned()
        .collect();
    Ok(QmlReport {
        checked: files.len(),
        missing,
        stale,
    })
}

/// The file name of `file` without `.qml`.
fn base_of(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or(file);
    name.strip_suffix(".qml").unwrap_or(name)
}

/// Every `.qml` file under `app/qml/`, repository-relative with `/` separators, sorted.
pub fn component_files(root: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    walk(&root.join("app/qml"), "app/qml", &mut files)?;
    files.sort();
    Ok(files)
}

fn walk(dir: &Path, rel: &str, files: &mut Vec<String>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{rel}: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{rel}: {e}"))?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| format!("{rel}: a file name is not UTF-8"))?;
        let path = format!("{rel}/{name}");
        let kind = entry.file_type().map_err(|e| format!("{path}: {e}"))?;
        if kind.is_dir() {
            walk(&entry.path(), &path, files)?;
        } else if name.ends_with(".qml") {
            files.push(path);
        }
    }
    Ok(())
}

/// The base names the `benchmark_*` functions of `tests/qml/tst_*.qml` benchmark.
pub fn benchmarked_bases(root: &Path) -> Result<BTreeSet<String>, String> {
    let dir = root.join("tests/qml");
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("tests/qml: {e}"))?;
    let mut bases = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("tests/qml: {e}"))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.starts_with("tst_") && name.ends_with(".qml")) || !entry.path().is_file() {
            continue;
        }
        let source =
            std::fs::read_to_string(entry.path()).map_err(|e| format!("tests/qml/{name}: {e}"))?;
        bases.extend(bases_in(&source));
    }
    Ok(bases)
}

/// The bases of the benchmark functions with a non-empty body in one test file.
fn bases_in(source: &str) -> Vec<String> {
    const MARK: &str = "function benchmark_";
    let text = blank_comments(source);
    let bytes = text.as_bytes();
    let mut bases = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(MARK) {
        let start = from + found;
        from = start + MARK.len();
        if start > 0 && is_ident(bytes[start - 1]) {
            continue;
        }
        let name_end = (from..bytes.len())
            .find(|&i| !is_ident(bytes[i]))
            .unwrap_or(bytes.len());
        let name = &text[from..name_end];
        let rest = text[name_end..].trim_start();
        if name.is_empty() || !rest.starts_with('(') {
            continue;
        }
        let Some(open) = text[name_end..].find('{').map(|i| name_end + i) else {
            continue;
        };
        let Some(close) = matching_brace(bytes, open) else {
            continue;
        };
        if text[open + 1..close].trim().is_empty() {
            continue;
        }
        let name = name.strip_prefix("once_").unwrap_or(name);
        let base = name.split('_').next().unwrap_or(name);
        if !base.is_empty() {
            bases.push(base.to_owned());
        }
    }
    bases
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `source` with every comment replaced by spaces (newlines kept), string literals left alone.
fn blank_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => i = skip_string(bytes, i),
            b'\\' => i += 2,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = source[i + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |e| i + 2 + e + 2);
                for b in &mut out[i..end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    // Only ASCII bytes were replaced, by ASCII spaces, so the text stays UTF-8.
    String::from_utf8(out).unwrap_or_default()
}

/// The index just past the string literal opening at `start`.
fn skip_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// The index of the `}` matching the `{` at `open` (comments already blanked).
fn matching_brace(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                i = skip_string(bytes, i);
                continue;
            }
            b'\\' => {
                i += 2;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        write(t.path(), "app/qml/Main.qml", "Item {}\n");
        write(t.path(), "app/qml/controls/PlButton.qml", "Item {}\n");
        write(t.path(), "app/qml/library/DocCard.qml", "Item {}\n");
        write(
            t.path(),
            "tests/qml/tst_a.qml",
            "TestCase {\n    function benchmark_PlButton_create() { make(\"PlButton\"); }\n    function benchmark_once_DocCard() { x(); }\n    function benchmark_DocCardish() { y(); }\n}\n",
        );
        t
    }

    #[test]
    fn component_files_are_every_qml_file_under_app_qml() {
        let t = tree();
        assert_eq!(
            component_files(t.path()).unwrap(),
            vec![
                "app/qml/Main.qml",
                "app/qml/controls/PlButton.qml",
                "app/qml/library/DocCard.qml"
            ]
        );
    }

    #[test]
    fn benchmark_names_match_whole_base_names_only() {
        let t = tree();
        let bases = benchmarked_bases(t.path()).unwrap();
        assert!(bases.contains("PlButton"));
        assert!(bases.contains("DocCard"), "benchmark_once_ prefix");
        assert!(
            bases.contains("DocCardish"),
            "a longer name is its own base, not a benchmark of DocCard"
        );
        let report = run(t.path(), &BTreeSet::new()).unwrap();
        assert_eq!(report.checked, 3);
        assert_eq!(report.missing, vec!["app/qml/Main.qml"]);
    }

    #[test]
    fn exemptions_cover_files() {
        let t = tree();
        let exempt = BTreeSet::from(["app/qml/Main.qml".to_owned()]);
        assert!(run(t.path(), &exempt).unwrap().missing.is_empty());
    }

    #[test]
    fn an_empty_benchmark_body_does_not_count() {
        let t = tree();
        write(
            t.path(),
            "tests/qml/tst_b.qml",
            "TestCase {\n    function benchmark_Main_create() {}\n}\n",
        );
        assert_eq!(
            run(t.path(), &BTreeSet::new()).unwrap().missing,
            vec!["app/qml/Main.qml"]
        );
    }

    #[test]
    fn comments_strings_and_regular_expressions_do_not_fool_the_scan() {
        let source = "TestCase {\n\
            // function benchmark_Commented() { x(); }\n\
            function benchmark_OnlyComment() { /* nothing */ // still nothing\n }\n\
            function benchmark_Braces(): void { const s = \"}\"; const r = /^file:\\/\\//; }\n\
            function benchmark_After() { y(); }\n\
            function notbenchmark_X() { z(); }\n}\n";
        assert_eq!(bases_in(source), vec!["Braces", "After"]);
    }

    #[test]
    fn stale_exemptions_and_a_missing_qml_folder_are_reported() {
        let t = tree();
        let exempt = BTreeSet::from(["app/qml/Gone.qml".to_owned()]);
        assert_eq!(
            run(t.path(), &exempt).unwrap().stale,
            vec!["app/qml/Gone.qml"]
        );
        let empty = tempfile::tempdir().unwrap();
        assert!(
            run(empty.path(), &BTreeSet::new())
                .unwrap_err()
                .starts_with("app/qml: ")
        );
    }
}
