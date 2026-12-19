// SPDX-License-Identifier: AGPL-3.0-or-later
//! The set of tablet paths a backup copies, from the bundled `tablet-backup-set.toml`.

use crate::error::DeviceError;
use crate::ssh::templates::BUNDLED_ROOTS;

/// Tablet paths a backup copies, relative to the tablet's `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSet {
    /// The roots, in the order of the data file.
    pub roots: Vec<String>,
}

impl BackupSet {
    /// The set compiled into this build. It is the only set `estimate` and `backup` accept,
    /// because the tablet commands are generated from it at build time.
    pub fn bundled() -> BackupSet {
        BackupSet {
            roots: BUNDLED_ROOTS
                .iter()
                .map(|root| (*root).to_owned())
                .collect(),
        }
    }

    /// Refuses any set other than the bundled one, before anything runs.
    pub(crate) fn ensure_bundled(&self) -> Result<(), DeviceError> {
        if self
            .roots
            .iter()
            .map(String::as_str)
            .eq(BUNDLED_ROOTS.iter().copied())
        {
            Ok(())
        } else {
            Err(DeviceError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the backup set is not the bundled set",
            )))
        }
    }
}
