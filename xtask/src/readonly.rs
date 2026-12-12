// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask readonly-gate`: proves M1's read-only rule structurally (index, Global Constraints).
//!
//! - **Manifests** are read through `cargo metadata`, so a renamed dependency (`web = { package =
//!   "reqwest" }`), a workspace-inherited one and a member outside `crates/` are all seen by
//!   package name. Product crates are the members `crates/<dir>` other than `pl-testkit` and
//!   `pl-bench`. A `Cargo.toml` under `crates/` that is not a workspace member, and a member
//!   outside `crates/` other than `xtask`, are errors, not passes. Rules: `reqwest-manifest`,
//!   `http-client`, `testkit-dep`.
//! - **Rust sources** of product crates are read as tokens, so comments never count and a file
//!   that does not tokenise is an error. Rules: `reqwest-file`, `write-verb`, `http-surface`
//!   over the http family (`crates/pl-sync/src/http.rs` and `crates/pl-sync/src/http/**`), and
//!   `http-escape` for any `include!` in `crates/pl-sync/src`. Only `<crate>/target` is skipped.
//! - **The http family** is also parsed with syn for `http-escape` (module `escape`): no reqwest
//!   value can leave it.
//! - **The app** (`app/**`): C++/QML/JS sources are read as tokens and its CMake files for Qt
//!   network links, for `app-network` (module `app`).

mod app;
mod device;
mod escape;

use proc_macro2::{TokenStream, TokenTree};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Path relative to the workspace root, `/`-separated.
    pub file: String,
    /// Rule name: `reqwest-file`, `reqwest-manifest`, `http-client`, `write-verb`,
    /// `http-surface`, `http-escape`, `testkit-dep`, `app-network`, `tablet-readonly`.
    pub rule: &'static str,
    /// What was seen.
    pub detail: String,
}

/// Checks added by later tasks: the `pl-device` fixed-template rules (Task D2). Each gets the
/// workspace root and returns its findings.
pub const EXTRA_CHECKS: &[fn(&Path) -> Vec<Finding>] = &[device::check];

const NOT_PRODUCT: [&str; 2] = ["pl-testkit", "pl-bench"];
const HTTP_FILE: &str = "crates/pl-sync/src/http.rs";
const HTTP_DIR: &str = "crates/pl-sync/src/http/";
const REQWEST_MANIFEST: &str = "crates/pl-sync/Cargo.toml";
const TESTKIT_MANIFEST: &str = "crates/pl-testkit/Cargo.toml";
const OTHER_CLIENTS: [&str; 9] = [
    "hyper",
    "hyper-util",
    "h2",
    "ureq",
    "isahc",
    "curl",
    "surf",
    "attohttpc",
    "awc",
];
/// The one workspace member allowed outside `crates/` (tooling, never shipped).
const TOOLING_MANIFEST: &str = "xtask/Cargo.toml";
/// Where `include!` is refused: it could copy the http family's private items into another module.
const SYNC_SRC: &str = "crates/pl-sync/src/";
const WRITE_VERBS: [&str; 3] = ["PUT", "DELETE", "PATCH"];
const HTTP_FILE_BANNED: [&str; 9] = [
    "put", "delete", "patch", "PUT", "DELETE", "PATCH", "request", "Method", "execute",
];

/// Runs every rule for the workspace at `root`. Findings are sorted by file, then rule.
pub fn run(root: &Path) -> Result<Vec<Finding>, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let root = root.as_path();
    let mut findings = Vec::new();
    check_manifests(
        root,
        &crate::workspace::cargo_metadata(root)?,
        &mut findings,
    )?;
    let mut crate_dirs: Vec<PathBuf> = read_dir(&root.join("crates"))?
        .into_iter()
        .filter(|p| p.is_dir())
        .collect();
    crate_dirs.sort();
    let mut http_family = Vec::new();
    for dir in &crate_dirs {
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if NOT_PRODUCT.contains(&name) {
            continue;
        }
        let mut files = Vec::new();
        rust_files(dir, true, &mut files)?;
        files.sort();
        for file in files {
            let rel_path = rel(root, &file);
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{rel_path}: {e}"))?;
            check_source(&rel_path, &text, &mut findings)?;
            if is_http_family(&rel_path) {
                let ast = syn::parse_file(&text)
                    .map_err(|e| format!("{rel_path}: does not parse as Rust: {e}"))?;
                http_family.push((rel_path, ast));
            }
        }
    }
    findings.extend(escape::check(&http_family));
    findings.extend(app::check(root)?);
    for check in EXTRA_CHECKS {
        findings.extend(check(root));
    }
    findings.sort_by(|a, b| (&a.file, a.rule).cmp(&(&b.file, b.rule)));
    Ok(findings)
}

fn is_http_family(file: &str) -> bool {
    file == HTTP_FILE || file.starts_with(HTTP_DIR)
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

/// Every `.rs` file under `dir` (src, tests, benches, examples, build.rs). Only the crate's own
/// build directory, `<crate>/target`, is skipped (`top` is true for the crate directory itself).
fn rust_files(dir: &Path, top: bool, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for path in read_dir(dir)? {
        if path.is_dir() {
            if !(top && path.file_name().is_some_and(|n| n == "target")) {
                rust_files(&path, false, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

/// One dependency as cargo resolved the manifest: `name` is the package, whatever the key.
#[derive(Deserialize)]
struct Dependency {
    name: String,
    rename: Option<String>,
    kind: Option<String>,
    target: Option<String>,
}

impl Dependency {
    fn describe(&self) -> String {
        let table = match self.kind.as_deref() {
            None => "dependencies",
            Some("dev") => "dev-dependencies",
            Some("build") => "build-dependencies",
            Some(other) => other,
        };
        let table = match &self.target {
            Some(target) => format!("target.'{target}'.{table}"),
            None => table.to_owned(),
        };
        match &self.rename {
            Some(key) => format!("{} (as `{key}`) in [{table}]", self.name),
            None => format!("{} in [{table}]", self.name),
        }
    }
}

/// The manifest rules for every workspace member (`cargo metadata --no-deps` lists exactly those).
fn check_manifests(
    root: &Path,
    metadata_json: &str,
    findings: &mut Vec<Finding>,
) -> Result<(), String> {
    let metadata: Metadata =
        serde_json::from_str(metadata_json).map_err(|e| format!("cargo metadata output: {e}"))?;
    let mut members = BTreeSet::new();
    for package in &metadata.packages {
        let file = rel(root, &package.manifest_path);
        if !file.starts_with("crates/") && file != TOOLING_MANIFEST {
            return Err(format!(
                "{file} is a workspace member outside crates/; only {TOOLING_MANIFEST} may be (product and test crates live under crates/, where every rule applies)"
            ));
        }
        members.insert(file.clone());
        let product = file
            .strip_prefix("crates/")
            .and_then(|rest| rest.strip_suffix("/Cargo.toml"))
            .is_some_and(|dir| !dir.contains('/') && !NOT_PRODUCT.contains(&dir));
        for dep in &package.dependencies {
            let mut found = |rule: &'static str| {
                findings.push(Finding {
                    file: file.clone(),
                    rule,
                    detail: dep.describe(),
                });
            };
            if dep.name == "pl-testkit"
                && dep.kind.as_deref() != Some("dev")
                && file != TESTKIT_MANIFEST
            {
                found("testkit-dep");
            }
            if product && dep.name == "reqwest" && file != REQWEST_MANIFEST {
                found("reqwest-manifest");
            }
            if product && OTHER_CLIENTS.contains(&dep.name.as_str()) {
                found("http-client");
            }
        }
    }
    // A crate the workspace does not build would otherwise go unchecked.
    for dir in read_dir(&root.join("crates"))? {
        let manifest = dir.join("Cargo.toml");
        let file = rel(root, &manifest);
        if manifest.is_file() && !members.contains(&file) {
            return Err(format!(
                "{file} is not a workspace member, so its dependencies cannot be checked (add it to [workspace] members)"
            ));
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

/// The token rules for one Rust file (`file` relative to the root).
fn check_source(file: &str, text: &str, findings: &mut Vec<Finding>) -> Result<(), String> {
    let tokens: TokenStream = text
        .parse()
        .map_err(|e| format!("{file}: does not tokenise: {e}"))?;
    let mut flat = Vec::new();
    flatten(tokens, &mut flat);
    let surface = is_http_family(file);
    let mut seen: Vec<(&'static str, String)> = Vec::new();
    for (i, token) in flat.iter().enumerate() {
        if token == "reqwest" && file != HTTP_FILE {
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
        if surface && HTTP_FILE_BANNED.contains(&token.as_str()) {
            seen.push(("http-surface", format!("identifier `{token}`")));
        }
        if file.starts_with(SYNC_SRC)
            && token == "include"
            && flat.get(i + 1).is_some_and(|t| t == "!")
        {
            seen.push((
                "http-escape",
                "`include!` in pl-sync/src: it can pull code into the http family, or copy the family's private items into another module".to_owned(),
            ));
        }
    }
    // One finding per (file, rule): the first occurrence names it.
    let mut reported: Vec<&'static str> = Vec::new();
    for (rule, detail) in seen {
        if !reported.contains(&rule) {
            reported.push(rule);
            findings.push(Finding {
                file: file.to_owned(),
                rule,
                detail,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
