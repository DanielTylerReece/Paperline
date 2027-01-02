// SPDX-License-Identifier: AGPL-3.0-or-later
//! `cargo xtask gen-library`: builds a synthetic library (spec §14) and seeds it into a persistent rmfakecloud
//! data directory through SeedClient, once. Layout: <dir>/manifest.json, <dir>/secret (0600, throwaway JWT
//! secret), <dir>/server-data/, <dir>/scenarios/<name>.json. With --scenarios-only it writes only manifest.json and
//! scenarios/ into a new or empty <dir>, without a server or a container (the scenario files are a pure function of
//! the shape and the seed). Developer tool: errors end the process with a message and exit 2; a failure after the
//! container started removes the container first, and leaves no manifest, so the next run seeds again.
//! Usage: gen_library <dir> [--shape reference|small] [--force] [--scenarios-only]

use std::fs::{OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use pl_format::index::Schema;
use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::reference::{
    REFERENCE_SEED, REFERENCE_USER, ReferenceLibrary, SEED_DEVICE, Shape,
};
use pl_testkit::seed::SeedClient;
use serde_json::Value;

const USAGE: &str =
    "usage: gen_library <dir> [--shape reference|small] [--force] [--scenarios-only]";

fn fail(msg: &str) -> ! {
    eprintln!("gen-library: {msg}");
    std::process::exit(2);
}

/// The parsed command line.
struct Args {
    dir: PathBuf,
    shape: Shape,
    force: bool,
    scenarios_only: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut dir, mut shape, mut force, mut scenarios_only) = (None, None, false, false);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--shape" if shape.is_some() => return Err(format!("--shape given twice\n{USAGE}")),
            "--shape" => {
                shape = Some(match words.next().map(String::as_str) {
                    Some("reference") => Shape::Reference,
                    Some("small") => Shape::Small,
                    _ => return Err(format!("--shape is reference or small\n{USAGE}")),
                });
            }
            "--force" => force = true,
            "--scenarios-only" => scenarios_only = true,
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option}\n{USAGE}"));
            }
            _ if dir.is_some() => return Err(format!("one directory only\n{USAGE}")),
            path => dir = Some(PathBuf::from(path)),
        }
    }
    let dir = dir.ok_or_else(|| USAGE.to_owned())?;
    Ok(Args {
        dir,
        shape: shape.unwrap_or(Shape::Reference),
        force,
        scenarios_only,
    })
}

/// Writes `bytes` to `path`, readable by the owner only from the first byte on (an existing file is emptied and
/// narrowed to 0600 before anything is written).
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "cannot write a file")?;
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(|_| "cannot set a file mode")?;
    file.write_all(bytes).map_err(|_| "cannot write a file")
}

/// Removes `path` (a file, or a directory with `dir`); a missing one is fine.
fn remove(path: &Path, dir: bool) -> Result<(), &'static str> {
    let removed = if dir {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Err(e) if e.kind() != ErrorKind::NotFound => Err("cannot remove the previous library"),
        _ => Ok(()),
    }
}

/// Writes <dir>/scenarios/<name>.json and <dir>/manifest.json (the manifest last, so a run cut short leaves no
/// manifest behind).
fn write_scenarios(
    dir: &Path,
    manifest: &Value,
    scenarios: &[(&str, Value)],
) -> Result<(), &'static str> {
    std::fs::create_dir_all(dir.join("scenarios"))
        .map_err(|_| "cannot create the scenarios directory")?;
    for (name, scenario) in scenarios {
        let bytes = serde_json::to_vec_pretty(scenario).map_err(|_| "cannot encode a scenario")?;
        std::fs::write(dir.join("scenarios").join(format!("{name}.json")), bytes)
            .map_err(|_| "cannot write a scenario")?;
    }
    let manifest = serde_json::to_vec_pretty(manifest).map_err(|_| "cannot encode the manifest")?;
    std::fs::write(dir.join("manifest.json"), manifest).map_err(|_| "cannot write the manifest")
}

/// Seeds `lib` into a fresh <dir>/server-data with a new secret. Every error after the container started drops
/// `cloud`, whose `Drop` removes the container.
async fn seed(dir: &Path, lib: &ReferenceLibrary) -> Result<(), &'static str> {
    // The manifest says "a seeded library is here": it goes first and comes back last.
    remove(&dir.join("manifest.json"), false)?;
    remove(&dir.join("server-data"), true)?;
    std::fs::create_dir_all(dir.join("server-data"))
        .map_err(|_| "cannot create the data directory")?;
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    write_private(&dir.join("secret"), secret.as_bytes())?;
    let cloud = FakeCloud::start_with_secret(&secret, &dir.join("server-data"))
        .await
        .map_err(|_| "the container did not start")?;
    let user = cloud
        .add_user(REFERENCE_USER, true)
        .await
        .map_err(|_| "add_user failed")?;
    let seed = SeedClient::pair(&cloud, &user, SEED_DEVICE)
        .await
        .map_err(|_| "seeding client could not pair")?;
    seed.upload_library(&lib.docs, Schema::V3)
        .await
        .map_err(|_| "upload failed")?;
    cloud.stop().await;
    write_scenarios(dir, &lib.manifest(), &lib.scenarios())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Args {
        dir,
        shape,
        force,
        scenarios_only,
    } = parse(&args).unwrap_or_else(|e| fail(&e));
    let shape_name = if shape == Shape::Reference {
        "reference"
    } else {
        "small"
    };
    if scenarios_only {
        // Never next to (or over) a seeded library: its manifest would then describe a server that does not exist.
        if std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_some()) {
            fail("--scenarios-only writes into a new or empty directory");
        }
        // Ids and counts only: no payload is generated (the reference shape's would all go through MuPDF).
        let (manifest, scenarios) = ReferenceLibrary::manifest_and_scenarios(shape, REFERENCE_SEED);
        write_scenarios(&dir, &manifest, &scenarios).unwrap_or_else(|e| fail(e));
        println!(
            "gen-library: scenarios only ({shape_name}) in {}",
            dir.display()
        );
        return;
    }
    if dir.join("manifest.json").exists() && !force {
        println!(
            "gen-library: {} already holds a library; --force rebuilds it",
            dir.display()
        );
        return;
    }
    std::fs::create_dir_all(&dir).unwrap_or_else(|_| fail("cannot create the directory"));
    let lib = ReferenceLibrary::build(shape, REFERENCE_SEED);
    seed(&dir, &lib).await.unwrap_or_else(|e| fail(e));
    println!(
        "gen-library: {} documents ({shape_name}) in {}",
        lib.docs.len(),
        dir.display()
    );
}
