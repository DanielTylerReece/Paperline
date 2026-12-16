// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one place that opens SQLite connections (G44).
//!
//! SQLite builds two pieces of process-wide state inside the first calls that need them, and reads
//! both without a lock:
//!
//! - whether it is initialised (`sqlite3_initialize`): a plain `int` ordered by bare memory barriers;
//! - the process id its random generator was seeded in (`unixOpen`), where SQLite's own comment says
//!   that two threads opening at the same instant may both reseed, and that this is harmless.
//!
//! Both work as compiled, and `sqlite3_initialize` is documented as threadsafe
//! (<https://www.sqlite.org/c3ref/initialize.html>). By C11's rules they are data races all the same,
//! and ThreadSanitizer reports them when two threads open the process's first connections at once. So
//! [`open`] builds both once, before the first connection. The same page recommends the explicit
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
}
