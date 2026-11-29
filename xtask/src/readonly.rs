// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask readonly-gate`: proves M1's read-only rule structurally (index, Global Constraints).
//! Product crates are the directories under `crates/` other than `pl-testkit` and `pl-bench`.
//! Files are read as Rust tokens, so comments never count and a file that does not tokenise is an
//! error, never a pass.

use proc_macro2::{TokenStream, TokenTree};
use std::path::{Path, PathBuf};

/// One violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Path relative to the workspace root, `/`-separated.
    pub file: String,
    /// Rule name: `reqwest-file`, `reqwest-manifest`, `http-client`, `write-verb`, `http-surface`, `testkit-dep`.
    pub rule: &'static str,
    /// What was seen.
    pub detail: String,
}

/// Checks added by later tasks (D2 appends the `pl-device` fixed-template check). Each gets the
/// workspace root and returns its findings.
pub const EXTRA_CHECKS: &[fn(&Path) -> Vec<Finding>] = &[];

const NOT_PRODUCT: [&str; 2] = ["pl-testkit", "pl-bench"];
const HTTP_FILE: &str = "crates/pl-sync/src/http.rs";
const REQWEST_MANIFEST: &str = "crates/pl-sync/Cargo.toml";
const OTHER_CLIENTS: [&str; 7] = ["hyper", "ureq", "isahc", "curl", "surf", "attohttpc", "awc"];
const WRITE_VERBS: [&str; 3] = ["PUT", "DELETE", "PATCH"];
const HTTP_FILE_BANNED: [&str; 9] = [
    "put", "delete", "patch", "PUT", "DELETE", "PATCH", "request", "Method", "execute",
];

/// Runs every rule for the workspace at `root`. Findings are sorted by file, then rule.
pub fn run(root: &Path) -> Result<Vec<Finding>, String> {
    let mut findings = Vec::new();
    let crates_dir = root.join("crates");
    let mut crate_dirs: Vec<PathBuf> = read_dir(&crates_dir)?
        .into_iter()
        .filter(|p| p.is_dir())
        .collect();
    crate_dirs.sort();
    for dir in &crate_dirs {
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() {
            check_manifest(root, &manifest, &name, &mut findings)?;
        }
        if NOT_PRODUCT.contains(&name.as_str()) {
            continue;
        }
        let mut files = Vec::new();
        rust_files(dir, &mut files)?;
        files.sort();
        for file in files {
            check_source(root, &file, &mut findings)?;
        }
    }
    let xtask_manifest = root.join("xtask/Cargo.toml");
    if xtask_manifest.is_file() {
        check_manifest(root, &xtask_manifest, "xtask", &mut findings)?;
    }
    for check in EXTRA_CHECKS {
        findings.extend(check(root));
    }
    findings.sort_by(|a, b| (&a.file, a.rule).cmp(&(&b.file, b.rule)));
    Ok(findings)
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn read_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        out.push(entry.map_err(|e| format!("{}: {e}", dir.display()))?.path());
    }
    Ok(out)
}

/// Every `.rs` file under `dir` (src, tests, benches, examples, build.rs), skipping `target`.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for path in read_dir(dir)? {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                rust_files(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Dependency tables of a manifest as (table kind, crate names): kind is `dependencies`,
/// `dev-dependencies` or `build-dependencies`, wherever it sits (`[target.*.dependencies]` too).
fn dependency_tables(value: &toml::Value, out: &mut Vec<(String, Vec<String>)>) {
    let Some(table) = value.as_table() else {
        return;
    };
    for (key, child) in table {
        if matches!(
            key.as_str(),
            "dependencies" | "dev-dependencies" | "build-dependencies"
        ) {
            let names = child
                .as_table()
                .map(|t| t.keys().cloned().collect())
                .unwrap_or_default();
            out.push((key.clone(), names));
        } else if key == "target" {
            for per_target in child.as_table().into_iter().flat_map(|t| t.values()) {
                dependency_tables(per_target, out);
            }
        }
    }
}

fn check_manifest(
    root: &Path,
    manifest: &Path,
    crate_name: &str,
    findings: &mut Vec<Finding>,
) -> Result<(), String> {
    let file = rel(root, manifest);
    let text = std::fs::read_to_string(manifest).map_err(|e| format!("{file}: {e}"))?;
    // A whole document is a `Table`; `toml::Value: FromStr` parses a single value.
    let table: toml::Table = toml::from_str(&text).map_err(|e| format!("{file}: {e}"))?;
    let value = toml::Value::Table(table);
    let mut tables = Vec::new();
    dependency_tables(&value, &mut tables);
    let product = !NOT_PRODUCT.contains(&crate_name) && crate_name != "xtask";
    for (kind, names) in tables {
        for name in names {
            if name == "pl-testkit" && kind != "dev-dependencies" && crate_name != "pl-testkit" {
                findings.push(Finding {
                    file: file.clone(),
                    rule: "testkit-dep",
                    detail: format!("pl-testkit in [{kind}]"),
                });
            }
            if product && name == "reqwest" && file != REQWEST_MANIFEST {
                findings.push(Finding {
                    file: file.clone(),
                    rule: "reqwest-manifest",
                    detail: format!("reqwest in [{kind}]"),
                });
            }
            if product && OTHER_CLIENTS.contains(&name.as_str()) {
                findings.push(Finding {
                    file: file.clone(),
                    rule: "http-client",
                    detail: format!("{name} in [{kind}]"),
                });
            }
        }
    }
    Ok(())
}

/// Flattens a token stream, groups included, into identifiers, literals and punctuation in order.
fn flatten(tokens: TokenStream, out: &mut Vec<String>) {
    for tree in tokens {
        match tree {
            TokenTree::Group(group) => flatten(group.stream(), out),
            TokenTree::Ident(ident) => out.push(ident.to_string()),
            TokenTree::Literal(literal) => out.push(literal.to_string()),
            TokenTree::Punct(punct) => out.push(punct.as_char().to_string()),
        }
    }
}

fn check_source(root: &Path, path: &Path, findings: &mut Vec<Finding>) -> Result<(), String> {
    let file = rel(root, path);
    let text = std::fs::read_to_string(path).map_err(|e| format!("{file}: {e}"))?;
    let tokens: TokenStream = text
        .parse()
        .map_err(|e| format!("{file}: does not tokenise: {e}"))?;
    let mut flat = Vec::new();
    flatten(tokens, &mut flat);
    let is_http = file == HTTP_FILE;
    let mut seen: Vec<(&'static str, String)> = Vec::new();
    for (i, token) in flat.iter().enumerate() {
        if token == "reqwest" && !is_http {
            seen.push(("reqwest-file", "identifier `reqwest`".to_owned()));
        }
        let after_method = i >= 3
            && flat.get(i - 1).is_some_and(|t| t == ":")
            && flat.get(i - 2).is_some_and(|t| t == ":")
            && flat.get(i - 3).is_some_and(|t| t == "Method");
        if after_method && WRITE_VERBS.contains(&token.as_str()) {
            seen.push(("write-verb", format!("Method::{token}")));
        }
        if WRITE_VERBS
            .iter()
            .any(|verb| *token == format!("\"{verb}\""))
        {
            seen.push(("write-verb", format!("string literal {token}")));
        }
        if is_http && HTTP_FILE_BANNED.contains(&token.as_str()) {
            seen.push(("http-surface", format!("identifier `{token}`")));
        }
    }
    // One finding per (file, rule): the first occurrence names it.
    seen.dedup_by(|b, a| a.0 == b.0);
    let mut reported: Vec<&'static str> = Vec::new();
    for (rule, detail) in seen {
        if !reported.contains(&rule) {
            reported.push(rule);
            findings.push(Finding {
                file: file.clone(),
                rule,
                detail,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A clean two-crate tree: pl-sync with reqwest in http.rs, pl-store without.
    fn clean() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        write(
            r,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/pl-sync\", \"crates/pl-store\", \"crates/pl-testkit\"]\n",
        );
        write(
            r,
            "crates/pl-sync/Cargo.toml",
            "[package]\nname = \"pl-sync\"\n[dependencies]\nreqwest = \"1\"\n[dev-dependencies]\npl-testkit = { path = \"../pl-testkit\" }\n",
        );
        write(
            r,
            "crates/pl-sync/src/http.rs",
            "use reqwest::Client;\npub fn fetch(c: &Client) { let _ = c.get(\"u\"); let _ = c.post(\"u\"); }\n",
        );
        write(
            r,
            "crates/pl-sync/src/auth.rs",
            "pub fn unpair(s: &dyn Store) { s.delete(); }\n",
        );
        write(
            r,
            "crates/pl-store/Cargo.toml",
            "[package]\nname = \"pl-store\"\n[dependencies]\n",
        );
        write(
            r,
            "crates/pl-store/src/lib.rs",
            "pub fn put_verified() {}\n// reqwest and \"PUT\" in a comment are fine\n",
        );
        write(
            r,
            "crates/pl-testkit/Cargo.toml",
            "[package]\nname = \"pl-testkit\"\n[dependencies]\nreqwest = \"1\"\n",
        );
        write(
            r,
            "crates/pl-testkit/src/lib.rs",
            "pub fn seed(c: &reqwest::Client) { let _ = c.put(\"u\"); let _ = reqwest::Method::PUT; }\n",
        );
        dir
    }

    fn rules(root: &Path) -> Vec<(String, &'static str)> {
        run(root)
            .unwrap()
            .into_iter()
            .map(|f| (f.file, f.rule))
            .collect()
    }

    #[test]
    fn a_clean_tree_has_no_findings() {
        assert_eq!(rules(clean().path()), vec![]);
    }

    #[test]
    fn reqwest_outside_http_rs_is_found() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-sync/src/mirror.rs",
            "fn f() { let _ = reqwest::Client::new(); }\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![("crates/pl-sync/src/mirror.rs".to_owned(), "reqwest-file")]
        );
    }

    #[test]
    fn reqwest_in_a_test_or_bench_of_a_product_crate_is_found() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-store/tests/t.rs",
            "use reqwest as r;\n",
        );
        write(
            dir.path(),
            "crates/pl-store/benches/b.rs",
            "use reqwest as r;\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![
                ("crates/pl-store/benches/b.rs".to_owned(), "reqwest-file"),
                ("crates/pl-store/tests/t.rs".to_owned(), "reqwest-file"),
            ]
        );
    }

    #[test]
    fn reqwest_in_another_product_manifest_is_found() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-store/Cargo.toml",
            "[package]\nname = \"pl-store\"\n[dev-dependencies]\nreqwest = \"1\"\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![("crates/pl-store/Cargo.toml".to_owned(), "reqwest-manifest")]
        );
    }

    #[test]
    fn another_http_client_is_found_in_any_dependency_table() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-store/Cargo.toml",
            "[package]\nname = \"pl-store\"\n[target.'cfg(unix)'.dependencies]\nureq = \"3\"\n[build-dependencies]\nhyper = \"1\"\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![
                ("crates/pl-store/Cargo.toml".to_owned(), "http-client"),
                ("crates/pl-store/Cargo.toml".to_owned(), "http-client"),
            ]
        );
    }

    #[test]
    fn write_verbs_are_found_as_paths_and_as_exact_string_literals() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-store/src/a.rs",
            "fn f() { let _ = http::Method::PUT; }\n",
        );
        write(
            dir.path(),
            "crates/pl-store/src/b.rs",
            "const V: &str = \"DELETE\";\nconst OK: &str = \"DELETE FROM docs\";\n",
        );
        write(
            dir.path(),
            "crates/pl-store/src/c.rs",
            "fn f() { let _ = Method :: PATCH; let _ = Method::GET; }\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![
                ("crates/pl-store/src/a.rs".to_owned(), "write-verb"),
                ("crates/pl-store/src/b.rs".to_owned(), "write-verb"),
                ("crates/pl-store/src/c.rs".to_owned(), "write-verb"),
            ]
        );
    }

    #[test]
    fn the_http_file_may_not_name_a_write_verb_or_a_generic_request() {
        for bad in [
            "c.put(\"u\")",
            "c.delete(\"u\")",
            "c.patch(\"u\")",
            "c.request(m, \"u\")",
            "c.execute(r)",
            "reqwest::Method::GET",
        ] {
            let dir = clean();
            write(
                dir.path(),
                "crates/pl-sync/src/http.rs",
                &format!("use reqwest::Client;\nfn f(c: &Client) {{ let _ = {bad}; }}\n"),
            );
            let found = rules(dir.path());
            assert!(
                found.contains(&("crates/pl-sync/src/http.rs".to_owned(), "http-surface")),
                "{bad}: {found:?}"
            );
        }
    }

    #[test]
    fn testkit_outside_dev_dependencies_is_found_everywhere_but_in_testkit() {
        let dir = clean();
        write(
            dir.path(),
            "crates/pl-store/Cargo.toml",
            "[package]\nname = \"pl-store\"\n[dependencies]\npl-testkit = { path = \"../pl-testkit\" }\n",
        );
        write(
            dir.path(),
            "xtask/Cargo.toml",
            "[package]\nname = \"xtask\"\n[build-dependencies]\npl-testkit = { path = \"../crates/pl-testkit\" }\n",
        );
        assert_eq!(
            rules(dir.path()),
            vec![
                ("crates/pl-store/Cargo.toml".to_owned(), "testkit-dep"),
                ("xtask/Cargo.toml".to_owned(), "testkit-dep"),
            ]
        );
    }

    #[test]
    fn a_file_that_does_not_tokenise_is_an_error_not_a_pass() {
        let dir = clean();
        write(dir.path(), "crates/pl-store/src/bad.rs", "fn f( {\n");
        assert!(
            run(dir.path())
                .unwrap_err()
                .contains("crates/pl-store/src/bad.rs")
        );
    }
}
