// SPDX-License-Identifier: AGPL-3.0-or-later
//! Serves a generated library for a measurement run: starts the pinned container over <dir>/server-data with
//! <dir>/secret, resets the reference user's password, mints a one-time code and writes
//! `PAPERLINE_SCENARIO_SERVER=<url>` and `PAPERLINE_SCENARIO_CODE=<code>` to <env-file> (mode 0600 from its first
//! byte). Prints `reflib-serve: ready`, then serves until stdin closes or SIGINT/SIGTERM arrives, and removes the
//! container. The signal handlers are in place before the container starts, and an error after it started removes
//! it too (exit 2).
//! Usage: reflib_serve <dir> <env-file>

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use pl_testkit::cloud::FakeCloud;
use pl_testkit::cloud::reference::REFERENCE_USER;
use tokio::io::AsyncReadExt;
use tokio::signal::unix::{SignalKind, signal};

fn fail(msg: &str) -> ! {
    eprintln!("reflib-serve: {msg}");
    std::process::exit(2);
}

/// Writes `bytes` to `path`, readable by the owner only from the first byte on.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "cannot write the env file")?;
    file.set_permissions(Permissions::from_mode(0o600))
        .map_err(|_| "cannot set the env file mode")?;
    file.write_all(bytes)
        .map_err(|_| "cannot write the env file")
}

/// Serves until stdin closes or a signal arrives. Every error after the container started drops `cloud`, whose
/// `Drop` removes the container.
async fn serve(dir: &Path, env_file: &Path) -> Result<(), &'static str> {
    if !dir.join("manifest.json").is_file() {
        return Err("no library: run cargo xtask gen-library first");
    }
    let secret = std::fs::read_to_string(dir.join("secret"))
        .map_err(|_| "no secret: run cargo xtask gen-library first")?;
    if secret.trim().is_empty() {
        return Err("the secret is empty: run cargo xtask gen-library --force");
    }
    let mut term = signal(SignalKind::terminate()).map_err(|_| "signal")?;
    let mut int = signal(SignalKind::interrupt()).map_err(|_| "signal")?;
    let cloud = FakeCloud::start_with_secret(secret.trim(), &dir.join("server-data"))
        .await
        .map_err(|_| "the container did not start")?;
    let user = cloud
        .add_user(REFERENCE_USER, true)
        .await
        .map_err(|_| "add_user failed")?;
    let code = cloud
        .mint_code(&user)
        .await
        .map_err(|_| "mint_code failed")?;
    write_private(
        env_file,
        format!(
            "PAPERLINE_SCENARIO_SERVER={}\nPAPERLINE_SCENARIO_CODE={code}\n",
            cloud.base
        )
        .as_bytes(),
    )?;
    println!("reflib-serve: ready");
    let mut stdin = tokio::io::stdin();
    let mut buf = [0_u8; 64];
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
        _ = async { while stdin.read(&mut buf).await.is_ok_and(|n| n > 0) {} } => {}
    }
    cloud.stop().await;
    println!("reflib-serve: stopped");
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, env_file] = args.as_slice() else {
        fail("usage: reflib_serve <dir> <env-file>")
    };
    serve(&PathBuf::from(dir), &PathBuf::from(env_file))
        .await
        .unwrap_or_else(|e| fail(e));
}
