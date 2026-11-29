// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finds the workspace (`cargo locate-project`) and its library crates (`cargo metadata`).

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Cargo target kinds that make a crate a library crate.
const LIB_KINDS: [&str; 5] = ["lib", "rlib", "dylib", "staticlib", "cdylib"];

/// One library target of a workspace member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibCrate {
    /// The crate's Rust identifier, e.g. `pl_render`.
    pub ident: String,
    /// The library root, e.g. `crates/pl-render/src/lib.rs`.
    pub src_root: PathBuf,
    /// The directory holding the member's `Cargo.toml`.
    pub manifest_dir: PathBuf,
    /// Source files of the member's bench targets that build without extra features.
    pub bench_targets: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    targets: Vec<Target>,
    /// `[]` when the manifest says `publish = false`; `null` when it may be published anywhere.
    #[serde(default)]
    publish: Option<Vec<String>>,
    /// `[package.metadata]` (`null` when absent).
    #[serde(default)]
    metadata: Option<serde_json::Value>,
}

impl Package {
    /// Test support (index CA13): never published and marked `[package.metadata.paperline]
    /// test-support = true`. Its public functions serve tests, so bench-coverage skips the crate.
    fn is_test_support(&self) -> bool {
        let unpublished = self.publish.as_ref().is_some_and(Vec::is_empty);
        let marked = self
            .metadata
            .as_ref()
            .and_then(|m| m.get("paperline"))
            .and_then(|p| p.get("test-support"))
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        unpublished && marked
    }
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

/// Parses `cargo metadata --no-deps --format-version 1` output into library crates, sorted by ident.
/// Test-support crates (`Package::is_test_support`) are left out.
pub fn lib_crates(metadata_json: &str) -> Result<Vec<LibCrate>, String> {
    let metadata: Metadata =
        serde_json::from_str(metadata_json).map_err(|e| format!("cargo metadata output: {e}"))?;
    let mut crates = Vec::new();
    for package in metadata.packages {
        if package.is_test_support() {
            continue;
        }
        let manifest_dir = package
            .manifest_path
            .parent()
            .ok_or_else(|| format!("{} has no parent", package.manifest_path.display()))?
            .to_path_buf();
        let bench_targets: Vec<PathBuf> = package
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "bench") && t.required_features.is_empty())
            .map(|t| t.src_path.clone())
            .collect();
        for target in package.targets {
            if target.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                crates.push(LibCrate {
                    ident: target.name.replace('-', "_"),
                    src_root: target.src_path,
                    manifest_dir: manifest_dir.clone(),
                    bench_targets: bench_targets.clone(),
                });
            }
        }
    }
    crates.sort_by(|a, b| a.ident.cmp(&b.ident));
    Ok(crates)
}

/// The cargo that runs this tool (`$CARGO`), else `cargo` from `PATH`.
fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

/// The root directory of the workspace that contains `cwd`, found at run time so a binary built
/// in one clone (a shared `CARGO_TARGET_DIR`) never checks another clone's tree.
pub fn workspace_root(cwd: &Path) -> Result<PathBuf, String> {
    let output = Command::new(cargo())
        .current_dir(cwd)
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .output()
        .map_err(|e| format!("running cargo locate-project: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo locate-project failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let manifest = String::from_utf8(output.stdout)
        .map_err(|e| format!("cargo locate-project output: {e}"))?;
    Path::new(manifest.trim())
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("cargo locate-project printed `{}`", manifest.trim()))
}

/// Runs `cargo metadata` for the workspace at `root` and returns its JSON.
pub fn cargo_metadata(root: &Path) -> Result<String, String> {
    let output = Command::new(cargo())
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("cargo metadata output: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const METADATA: &str = r#"{
      "packages": [
        {"manifest_path": "/w/crates/pl-render/Cargo.toml",
         "targets": [
           {"name": "pl_render", "kind": ["lib"], "src_path": "/w/crates/pl-render/src/lib.rs"},
           {"name": "divan", "kind": ["bench"], "src_path": "/w/crates/pl-render/benches/divan.rs"},
           {"name": "gungraun", "kind": ["bench"], "src_path": "/w/crates/pl-render/benches/gungraun.rs",
            "required-features": ["never"]}
         ]},
        {"manifest_path": "/w/crates/pl_bridge/Cargo.toml",
         "targets": [
           {"name": "pl_bridge", "kind": ["staticlib"], "src_path": "/w/crates/pl_bridge/src/lib.rs"},
           {"name": "build-script-build", "kind": ["custom-build"], "src_path": "/w/crates/pl_bridge/build.rs"}
         ]},
        {"manifest_path": "/w/xtask/Cargo.toml",
         "targets": [{"name": "xtask", "kind": ["bin"], "src_path": "/w/xtask/src/main.rs"}]}
      ]
    }"#;

    #[test]
    fn keeps_only_library_targets_sorted_by_ident() {
        let crates = lib_crates(METADATA).unwrap();
        assert_eq!(
            crates,
            vec![
                LibCrate {
                    ident: "pl_bridge".into(),
                    src_root: "/w/crates/pl_bridge/src/lib.rs".into(),
                    manifest_dir: "/w/crates/pl_bridge".into(),
                    bench_targets: vec![],
                },
                LibCrate {
                    ident: "pl_render".into(),
                    src_root: "/w/crates/pl-render/src/lib.rs".into(),
                    manifest_dir: "/w/crates/pl-render".into(),
                    // A bench with required-features does not build by default.
                    bench_targets: vec!["/w/crates/pl-render/benches/divan.rs".into()],
                },
            ]
        );
    }

    #[test]
    fn skips_only_unpublished_crates_marked_test_support() {
        let json = r#"{"packages": [
            {"manifest_path": "/w/crates/pl-testkit/Cargo.toml", "publish": [],
             "metadata": {"paperline": {"test-support": true}},
             "targets": [{"name": "pl_testkit", "kind": ["lib"], "src_path": "/w/crates/pl-testkit/src/lib.rs"}]},
            {"manifest_path": "/w/crates/pl-x/Cargo.toml", "publish": null,
             "metadata": {"paperline": {"test-support": true}},
             "targets": [{"name": "pl_x", "kind": ["lib"], "src_path": "/w/crates/pl-x/src/lib.rs"}]},
            {"manifest_path": "/w/crates/pl-y/Cargo.toml", "publish": [], "metadata": null,
             "targets": [{"name": "pl_y", "kind": ["lib"], "src_path": "/w/crates/pl-y/src/lib.rs"}]}
        ]}"#;
        let idents: Vec<String> = lib_crates(json)
            .unwrap()
            .into_iter()
            .map(|c| c.ident)
            .collect();
        assert_eq!(
            idents,
            ["pl_x", "pl_y"],
            "a publishable crate and an unmarked one are still checked"
        );
    }

    #[test]
    fn workspace_root_is_found_from_a_subdirectory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let deeper = dir.path().join("sub").join("deeper");
        std::fs::create_dir_all(&deeper).unwrap();
        assert_eq!(
            workspace_root(&deeper).unwrap().canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn workspace_root_outside_a_workspace_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            workspace_root(dir.path())
                .unwrap_err()
                .starts_with("cargo locate-project failed:")
        );
    }

    #[test]
    fn rejects_malformed_metadata() {
        assert!(
            lib_crates("{")
                .unwrap_err()
                .starts_with("cargo metadata output:")
        );
    }
}
