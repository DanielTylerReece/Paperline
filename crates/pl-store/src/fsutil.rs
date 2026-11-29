// SPDX-License-Identifier: AGPL-3.0-or-later
//! Filesystem helpers shared by the blob cache (A11), the catalogue (A12) and the paths (A14), so
//! none of them keeps its own copy: private directories and directory fsync.

use crate::error::StoreError;
use std::fs::{self, DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

/// Creates `dir` (and any missing parent) with mode 0700, then tightens `dir` itself to 0700.
/// A file (or anything but a directory) at `dir` is an error and is left untouched.
#[allow(dead_code)] // called by A11 (blobs), A12 (catalogue) and A14 (paths)
pub(crate) fn private_dir(dir: &Path) -> Result<(), StoreError> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// fsyncs a directory, so a rename or a new entry inside it survives a crash.
#[allow(dead_code)] // called by A11 (blobs)
pub(crate) fn sync_dir(dir: &Path) -> Result<(), StoreError> {
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn private_dir_creates_missing_parents_0700() {
        let tmp = tempfile::tempdir().unwrap();
        private_dir(&tmp.path().join("a/b/c")).unwrap();
        for dir in ["a", "a/b", "a/b/c"] {
            assert_eq!(mode(&tmp.path().join(dir)), 0o700, "{dir}");
        }
    }

    #[test]
    fn private_dir_tightens_an_existing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("open");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
    }

    #[test]
    fn private_dir_refuses_a_file_in_the_way() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, b"x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(private_dir(&file), Err(StoreError::Io(_))));
        assert_eq!(mode(&file), 0o644, "the file is left as it was");
    }

    #[test]
    fn sync_dir_syncs_a_directory_and_reports_a_missing_one() {
        let tmp = tempfile::tempdir().unwrap();
        sync_dir(tmp.path()).unwrap();
        let missing = sync_dir(&tmp.path().join("missing"));
        assert!(
            matches!(&missing, Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound),
            "{missing:?}"
        );
    }
}
