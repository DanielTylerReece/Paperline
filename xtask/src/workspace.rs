// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finds the workspace's library crates through `cargo metadata`.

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
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

/// Parses `cargo metadata --no-deps --format-version 1` output into library crates, sorted by ident.
pub fn lib_crates(metadata_json: &str) -> Result<Vec<LibCrate>, String> {
    let metadata: Metadata =
        serde_json::from_str(metadata_json).map_err(|e| format!("cargo metadata output: {e}"))?;
    let mut crates = Vec::new();
    for package in metadata.packages {
        let manifest_dir = package
            .manifest_path
            .parent()
            .ok_or_else(|| format!("{} has no parent", package.manifest_path.display()))?
            .to_path_buf();
        for target in package.targets {
            if target.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())) {
                crates.push(LibCrate {
                    ident: target.name.replace('-', "_"),
                    src_root: target.src_path,
                    manifest_dir: manifest_dir.clone(),
                });
            }
        }
    }
    crates.sort_by(|a, b| a.ident.cmp(&b.ident));
    Ok(crates)
}

/// Runs `cargo metadata` for the workspace at `root` and returns its JSON.
pub fn cargo_metadata(root: &Path) -> Result<String, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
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
           {"name": "divan", "kind": ["bench"], "src_path": "/w/crates/pl-render/benches/divan.rs"}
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
                },
                LibCrate {
                    ident: "pl_render".into(),
                    src_root: "/w/crates/pl-render/src/lib.rs".into(),
                    manifest_dir: "/w/crates/pl-render".into(),
                },
            ]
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
