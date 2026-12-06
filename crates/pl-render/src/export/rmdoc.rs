// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.rmdoc` export (spec §8.10, EXP-05): a zip of the document's synced files, byte-identical,
//! written through `pl_format::rmdoc` (index A8 binding note: all zip output goes through it).
//! Task C10b.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use pl_format::ids::FormatError;

use crate::error::RenderError;

/// Most files in one bundle: `pl_format::rmdoc`'s crate-private `MAX_ENTRIES` (repeated here so
/// an oversized document is refused before anything is read).
const MAX_ENTRIES: usize = 100_000;
/// Most bytes in one bundle: `pl_format::rmdoc`'s crate-private `MAX_TOTAL_BYTES` (2 GiB).
const MAX_TOTAL_BYTES: u64 = 1 << 31;

/// See `crate::export::export_rmdoc`.
pub(crate) fn write(files: &[(String, PathBuf)], dest: &Path) -> Result<(), RenderError> {
    if dest.file_name().is_none() {
        return Err(RenderError::MuPdf(
            "the export destination has no file name".into(),
        ));
    }
    check_limits(files.len(), files.iter().map(|(_, p)| std::fs::metadata(p)))?;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len());
    let mut left = MAX_TOTAL_BYTES;
    for (name, path) in files {
        // Read at most what the limit has left, plus one byte to notice a file that grew since
        // its size was checked.
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(left.saturating_add(1))
            .read_to_end(&mut bytes)?;
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if len > left {
            return Err(FormatError::TooLarge.into());
        }
        left -= len;
        entries.push((name.clone(), bytes));
    }
    let zip = pl_format::rmdoc::write_rmdoc(&entries)?;
    drop(entries);
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let written = (|| -> Result<(), RenderError> {
        let mut file = std::fs::File::create(&part)?;
        file.write_all(&zip)?;
        file.sync_all()?;
        std::fs::rename(&part, dest)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

/// Refuses `count` files of the given sizes when they pass the bundle limits, before anything is
/// read: `Format(TooLarge)`, or `Io` for a size that cannot be read.
fn check_limits(
    count: usize,
    sizes: impl Iterator<Item = std::io::Result<std::fs::Metadata>>,
) -> Result<(), RenderError> {
    if count > MAX_ENTRIES {
        return Err(FormatError::TooLarge.into());
    }
    let mut total = 0_u64;
    for meta in sizes {
        total = total.saturating_add(meta?.len());
        if total > MAX_TOTAL_BYTES {
            return Err(FormatError::TooLarge.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_match_pl_format_and_are_checked_before_reading() {
        // The values `pl_format::rmdoc` enforces (MAX_ENTRIES, MAX_TOTAL_BYTES).
        assert_eq!(MAX_ENTRIES, 100_000);
        assert_eq!(MAX_TOTAL_BYTES, 2 << 30);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("big.rmdoc");
        // More files than a bundle holds: refused from the count alone (none of them exists).
        let many: Vec<(String, PathBuf)> = (0..=MAX_ENTRIES)
            .map(|i| (format!("d/{i}"), dir.path().join("absent")))
            .collect();
        let err = write(&many, &dest).unwrap_err();
        assert!(
            matches!(err, RenderError::Format(FormatError::TooLarge)),
            "{err:?}"
        );
        assert!(!dest.exists());
        // A sparse file larger than 2 GiB: refused from its size, never read.
        let huge = dir.path().join("huge");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(MAX_TOTAL_BYTES + 1)
            .unwrap();
        let err = write(&[("d/huge.pdf".to_owned(), huge)], &dest).unwrap_err();
        assert!(
            matches!(err, RenderError::Format(FormatError::TooLarge)),
            "{err:?}"
        );
        assert!(!dest.exists());
        assert!(!dir.path().join("big.rmdoc.part").exists());
    }

    #[test]
    fn a_name_the_bundle_format_refuses_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, b"synthetic").unwrap();
        let dest = dir.path().join("x.rmdoc");
        let err = write(
            &[
                ("../escape".to_owned(), file.clone()),
                ("ok".to_owned(), file),
            ],
            &dest,
        )
        .unwrap_err();
        assert!(
            matches!(err, RenderError::Format(FormatError::Zip)),
            "{err:?}"
        );
        assert!(!dest.exists());
        assert!(write(&[], Path::new("/")).is_err(), "no file name");
    }
}
