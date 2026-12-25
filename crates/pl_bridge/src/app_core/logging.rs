// SPDX-License-Identifier: AGPL-3.0-or-later
//! Logging (spec §13.3): `tracing` JSON lines in `$XDG_STATE_HOME/paperline/logs/`, 5 files × 10 MiB,
//! stderr as well in debug builds. tracing-appender 0.2 rotates by time only, so the size rotation is
//! [`SizeRotating`]; `tracing_appender::non_blocking` moves the writes off the calling thread. The SSH
//! crates log through `log`, which tracing-subscriber's `tracing-log` feature forwards; their targets
//! are switched off (CA12), because their records can carry hosts and banners.
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tracing::Level;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, Registry};

/// The live log file; rotated copies are `paperline.log.1` (newest) … `paperline.log.4`.
pub(crate) const LOG_FILE: &str = "paperline.log";
/// Rotation size.
pub(crate) const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Files kept, the live one included.
pub(crate) const FILES: usize = 5;

/// A log file that rotates when the next write would pass `max_bytes`.
pub(crate) struct SizeRotating {
    dir: PathBuf,
    max_bytes: u64,
    files: usize,
    file: File,
    written: u64,
}

impl SizeRotating {
    /// Opens (appends to) `dir/paperline.log`; creates `dir` 0700 and the file 0600.
    pub(crate) fn open(dir: &Path, max_bytes: u64, files: usize) -> io::Result<SizeRotating> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let file = open_log(&dir.join(LOG_FILE))?;
        let written = file.metadata()?.len();
        Ok(SizeRotating {
            dir: dir.to_owned(),
            max_bytes,
            files: files.max(1),
            file,
            written,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let path = |i: usize| {
            if i == 0 {
                self.dir.join(LOG_FILE)
            } else {
                self.dir.join(format!("{LOG_FILE}.{i}"))
            }
        };
        let oldest = self.files - 1;
        if oldest == 0 {
            std::fs::remove_file(path(0))?;
        } else {
            let _ = std::fs::remove_file(path(oldest));
            for i in (0..oldest).rev() {
                if path(i).exists() {
                    std::fs::rename(path(i), path(i + 1))?;
                }
            }
        }
        self.file = open_log(&path(0))?;
        self.written = 0;
        Ok(())
    }
}

impl Write for SizeRotating {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written + buf.len() as u64 > self.max_bytes {
            self.rotate()?;
        }
        let n = self.file.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn open_log(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

/// The level and target filter of every log layer: DEBUG in debug builds, INFO in release, with
/// the privacy rules of [`private_targets`].
pub(crate) fn filter() -> Targets {
    let default = if cfg!(debug_assertions) {
        LevelFilter::DEBUG
    } else {
        LevelFilter::INFO
    };
    private_targets(default)
}

/// The privacy rules every layer applies (spec §13.3, index "Logging", CA12) over `default`: the
/// SSH crates are off (their records can carry hosts and banners), and the network and D-Bus crates
/// never pass below WARN, because below it they log the server's host and IP and D-Bus traffic (they
/// reach tracing through tracing-log). The Tracy layer of profiling builds uses it with TRACE, so
/// pl-render's spans reach Tracy and those records do not.
pub(crate) fn private_targets(default: LevelFilter) -> Targets {
    Targets::new()
        .with_default(default)
        .with_target("russh", LevelFilter::OFF)
        .with_target("russh_sftp", LevelFilter::OFF)
        .with_target("russh_keys", LevelFilter::OFF)
        .with_target("russh_cryptovec", LevelFilter::OFF)
        .with_target("zbus", Level::WARN)
        .with_target("reqwest", Level::WARN)
        .with_target("hyper", Level::WARN)
        .with_target("hyper_util", Level::WARN)
        .with_target("h2", Level::WARN)
        .with_target("rustls", Level::WARN)
        .with_target("tungstenite", Level::WARN)
        .with_target("tokio_tungstenite", Level::WARN)
        .with_target("mio", Level::WARN)
}

/// Keeps the non-blocking writer alive; dropping it flushes the log (shutdown, P23).
pub(crate) struct LogGuard(#[allow(dead_code)] tracing_appender::non_blocking::WorkerGuard);

/// Installs the global subscriber once per process. A second call (tests) returns `Ok(None)`.
pub(crate) fn init(dir: &Path) -> io::Result<Option<LogGuard>> {
    let rotating = SizeRotating::open(dir, MAX_BYTES, FILES)?;
    let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
        .lossy(true)
        .finish(rotating);
    let file = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_writer(writer)
        .with_filter(filter());
    let stderr = cfg!(debug_assertions).then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(io::stderr)
            .with_filter(filter())
    });
    let registry = Registry::default().with(file).with(stderr);
    #[cfg(feature = "profiling")]
    let registry = registry
        .with(pl_render::profiling::tracy_layer().with_filter(private_targets(LevelFilter::TRACE)));
    match registry.try_init() {
        Ok(()) => Ok(Some(LogGuard(guard))),
        Err(_already_set) => Ok(None),
    }
}

/// Installs a stderr-only subscriber (same filter) when the log directory cannot be opened, so a
/// read-only state directory does not stop the app. Does nothing when a subscriber is installed.
pub(crate) fn init_stderr_only() {
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_filter(filter());
    let _already_set = Registry::default().with(stderr).try_init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A `MakeWriter` over a shared `SizeRotating`, so a scoped subscriber can be built in a test.
    #[derive(Clone)]
    struct Shared(Arc<Mutex<SizeRotating>>);
    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.lock().unwrap().flush()
        }
    }

    #[test]
    fn rotation_keeps_five_files_none_over_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = SizeRotating::open(dir.path(), 1000, FILES).unwrap();
        for i in 0..60 {
            writeln!(w, "{i:03} {}", "x".repeat(95)).unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "paperline.log",
                "paperline.log.1",
                "paperline.log.2",
                "paperline.log.3",
                "paperline.log.4"
            ]
        );
        for n in &names {
            assert!(
                std::fs::metadata(dir.path().join(n)).unwrap().len() <= 1000,
                "{n}"
            );
        }
        let newest = std::fs::read_to_string(dir.path().join("paperline.log")).unwrap();
        assert!(newest.contains("059 "), "the last line is in the live file");
    }

    #[test]
    fn files_are_0600_and_the_directory_0700() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");
        let mut w = SizeRotating::open(&dir, 1000, FILES).unwrap();
        writeln!(w, "line").unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(dir.join(LOG_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn the_trace_level_privacy_filter_keeps_render_spans_and_drops_private_records() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared(Arc::new(Mutex::new(
            SizeRotating::open(dir.path(), MAX_BYTES, FILES).unwrap(),
        )));
        let writer = shared.clone();
        // What profiling builds put in front of the Tracy layer.
        let layer = tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .with_filter(private_targets(LevelFilter::TRACE));
        tracing::subscriber::with_default(Registry::default().with(layer), || {
            tracing::trace!(target: "pl_render::pool", "tile span kept");
            tracing::trace!(target: "reqwest::connect", "canary-host");
            tracing::debug!(target: "hyper_util::client::legacy::connect::http", "canary-ip 192.0.2.7");
            tracing::trace!(target: "zbus::connection", "canary-dbus");
            tracing::error!(target: "russh::client", "canary-russh");
        });
        let text = std::fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        assert!(!text.contains("canary"), "{text}");
        assert!(text.contains("tile span kept"));
    }

    #[test]
    fn events_are_json_lines_ssh_targets_are_off_and_network_crates_log_warnings_only() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared(Arc::new(Mutex::new(
            SizeRotating::open(dir.path(), MAX_BYTES, FILES).unwrap(),
        )));
        let writer = shared.clone();
        let layer = tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .with_filter(filter());
        let subscriber = Registry::default().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(
                doc = "11111111-2222-4333-8444-555555555555",
                "document opened"
            );
            tracing::info!(target: "russh::client", "canary-russh");
            tracing::info!(target: "russh_sftp::client", "canary-sftp");
            // Debug records of the network and D-Bus crates carry the private server's host and IP
            // (reqwest "starting new connection", hyper-util "connecting to <ip>") and D-Bus traffic.
            tracing::debug!(target: "reqwest::connect", "canary-host");
            tracing::debug!(target: "hyper_util::client::legacy::connect::http", "canary-ip 192.0.2.7");
            tracing::info!(target: "zbus::connection", "canary-dbus");
            tracing::warn!(target: "reqwest::connect", "network warning kept");
        });
        let text = std::fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
        assert!(
            !text.contains("canary"),
            "SSH crate records and network/D-Bus records below WARN never reach the log"
        );
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "the document event and the network warning");
        assert_eq!(lines[0]["fields"]["message"], "document opened");
        assert_eq!(lines[1]["fields"]["message"], "network warning kept");
    }
}
