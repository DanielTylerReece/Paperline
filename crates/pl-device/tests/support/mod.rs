// SPDX-License-Identifier: AGPL-3.0-or-later
//! Helpers shared by pl-device's integration tests: the fixture password, a session config for a
//! fixture, and a buffer that collects log output for the log-content tests.
// Each test crate uses a different subset of these helpers.
#![allow(dead_code)]

use std::io::Write;
use std::sync::{Arc, Mutex};

use pl_device::ssh::SshConfig;
use pl_secrets::secret::Secret;
use pl_testkit::ssh::SshFixture;

/// Password of the fixture's `root` user in every integration test.
pub const PASSWORD: &str = "fixture-password";

/// `text` as the password type the session API takes.
pub fn secret(text: &str) -> Secret {
    Secret::new(text.as_bytes().to_vec())
}

/// A session config for `fixture`, pinned to `known`.
pub fn cfg(fixture: &SshFixture, known: Option<String>) -> SshConfig {
    SshConfig {
        host: fixture.addr().ip().to_string(),
        port: fixture.addr().port(),
        known_fingerprint: known,
    }
}

/// Collects everything a `tracing` subscriber writes.
#[derive(Clone, Default)]
pub struct LogBuf(pub Arc<Mutex<Vec<u8>>>);

impl Write for LogBuf {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}
