// SPDX-License-Identifier: AGPL-3.0-or-later
//! The store's error type.

use pl_format::ids::FormatError;

/// Everything `pl-store` can fail with.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A filesystem operation failed (`ENOSPC` included).
    #[error("store I/O: {0}")]
    Io(#[from] std::io::Error),
    /// SQLite reported an error.
    #[error("store database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Local data failed a consistency check; the text names the check, never user data.
    #[error("store corrupt: {0}")]
    Corrupt(&'static str),
    /// The data was written by a newer Paperline (ACC-09).
    #[error("local data has schema {found}, this build supports up to {supported}")]
    NewerSchema {
        /// Schema version found on disk.
        found: u32,
        /// Highest schema version this build can open.
        supported: u32,
    },
    /// Bytes did not hash to the name they were stored under.
    #[error("blob hash mismatch")]
    HashMismatch,
    /// A stored file failed to parse.
    #[error("store format: {0}")]
    Format(#[from] FormatError),
}
