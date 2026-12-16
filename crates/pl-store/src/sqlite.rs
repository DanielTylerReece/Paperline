// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one place that opens SQLite connections (G44).
//!
//! SQLite builds three pieces of process-wide state inside the first calls that need them, and uses
//! all three without a lock:
//!
//! - whether it is initialised (`sqlite3_initialize`): a plain `int` ordered by bare memory barriers;
//! - the table of mutex functions (`sqlite3MutexInit`, inside `sqlite3_initialize`): two threads may
//!   both fill it, with the same pointers, and the one that is tested is written last, after a barrier;
//! - the process id its random generator was seeded in (`unixOpen`), where SQLite's own comment says
//!   that two threads opening at the same instant may both reseed, and that this is harmless.
//!
//! All three work as compiled, and `sqlite3_initialize` is documented as threadsafe
//! (<https://www.sqlite.org/c3ref/initialize.html>). By C11's rules they are data races all the same,
//! and ThreadSanitizer reports them when two threads open the process's first connections at once. So
//! [`open`] builds all three once, before the first connection. The same page recommends the explicit
//! `sqlite3_initialize` anyway, "directly prior to using any other SQLite interface".
//!
//! Hidden from the documentation: callers open a catalogue with `StoreHandle`. The module is public
//! for the tests and benches that look into a catalogue file.

use std::path::Path;
use std::sync::Once;

use rusqlite::{Connection, OpenFlags, ffi};

static PREPARED: Once = Once::new();

/// `Connection::open_with_flags`, once SQLite's process-wide state exists. Every connection of the
/// workspace, tests and benches included, is opened here: `clippy.toml` refuses rusqlite's own
/// constructors.
#[expect(
    clippy::disallowed_methods,
    reason = "the helper clippy.toml points to"
)]
pub fn open(path: impl AsRef<Path>, flags: OpenFlags) -> rusqlite::Result<Connection> {
    PREPARED.call_once(prepare);
    Connection::open_with_flags(path, flags)
}

/// Initialises SQLite and seeds its random generator. A failure (out of memory) is not lost: opening
/// the connection initialises SQLite again and returns the error.
fn prepare() {
    let mut byte = 0u8;
    // SAFETY: both functions may be called at any time from any thread, except beside
    // `sqlite3_shutdown` or `sqlite3_config`, which nothing in the workspace calls.
    // `sqlite3_randomness` writes one byte, to `byte`, and nothing when SQLite is not initialised.
    unsafe {
        ffi::sqlite3_initialize();
        ffi::sqlite3_randomness(1, (&raw mut byte).cast());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without ThreadSanitizer nothing else shows a missing preparation: SQLite catches up by
    /// itself. nextest runs this test in its own process, so no other test has prepared it.
    #[test]
    fn a_connection_is_opened_on_a_prepared_sqlite() {
        let conn = open(":memory:", OpenFlags::default()).unwrap();
        assert!(PREPARED.is_completed());
        let one: i64 = conn.query_row("SELECT 1", [], |r| r.get(0)).unwrap();
        assert_eq!(one, 1);
    }

    /// The ban in clippy.toml is as good as its list, and a new rusqlite can add a constructor. So
    /// the file names the version it was checked against: after an upgrade, read `Connection`'s
    /// constructors again, then change the version there.
    #[test]
    fn clippy_refuses_every_constructor_of_the_pinned_rusqlite() {
        let manifest: toml_edit::DocumentMut = include_str!("../../../Cargo.toml").parse().unwrap();
        let pin = manifest["workspace"]["dependencies"]["rusqlite"]["version"]
            .as_str()
            .unwrap();
        let version = pin.strip_prefix('=').expect("an exact pin");
        let text = include_str!("../../../clippy.toml");
        assert!(
            text.contains(&format!("rusqlite {version}'s")),
            "clippy.toml was not checked against rusqlite {version}"
        );
        let clippy: toml_edit::DocumentMut = text.parse().unwrap();
        let listed: Vec<&str> = clippy["disallowed-methods"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|method| method.as_inline_table()?.get("path")?.as_str())
            .collect();
        for path in [
            "rusqlite::Connection::open",
            "rusqlite::Connection::open_in_memory",
            "rusqlite::Connection::open_in_memory_with_flags",
            "rusqlite::Connection::open_in_memory_with_flags_and_vfs",
            "rusqlite::Connection::open_with_flags",
            "rusqlite::Connection::open_with_flags_and_vfs",
            "rusqlite::ffi::sqlite3_open",
            "rusqlite::ffi::sqlite3_open_v2",
        ] {
            assert!(listed.contains(&path), "clippy.toml does not refuse {path}");
        }
    }
}
