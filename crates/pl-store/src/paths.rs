// SPDX-License-Identifier: AGPL-3.0-or-later
//! Where Paperline keeps its files (spec §5.6): the four XDG base directories, and one
//! subdirectory per account named by a hash of the server origin and account id, never the
//! account name. Directories are created 0700.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::fsutil::private_dir;

const APP: &str = "paperline";

/// Paperline's base directories; each already ends in `paperline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `$XDG_DATA_HOME/paperline`: catalogues (and, from M3, journals).
    pub data: PathBuf,
    /// `$XDG_CACHE_HOME/paperline`: blobs, thumbnails, quarantine.
    pub cache: PathBuf,
    /// `$XDG_STATE_HOME/paperline`: logs.
    pub state: PathBuf,
    /// `$XDG_CONFIG_HOME/paperline`: `settings.toml`.
    pub config: PathBuf,
}

/// The directory name of one account: `hex(sha256(origin + "\n" + account id))[..32]`. Built by
/// `AccountKey::derive`, or from stored text only after checking it is 32 lowercase hex characters
/// (the field is public by contract C2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountKey(pub String);

/// The per-account locations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountPaths {
    /// `data/<key>/catalogue.sqlite`.
    pub catalogue: PathBuf,
    /// `cache/<key>/blobs`.
    pub blobs: PathBuf,
    /// `cache/<key>/thumbs`.
    pub thumbs: PathBuf,
    /// `data/<key>`.
    pub data_dir: PathBuf,
}

impl Paths {
    /// The user's base directories from the environment, created 0700.
    pub fn from_env() -> Result<Paths, StoreError> {
        Paths::from_vars(&|name: &str| std::env::var_os(name))
    }

    /// `from_env` with the variables supplied by `var` (tests inject them). An empty or relative
    /// XDG variable is ignored (XDG Base Directory spec), and so is a relative `HOME`.
    pub(crate) fn from_vars(var: &dyn Fn(&str) -> Option<OsString>) -> Result<Paths, StoreError> {
        let home = var("HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        let base = |name: &str, fallback: &str| -> Result<PathBuf, StoreError> {
            if let Some(dir) = var(name).map(PathBuf::from).filter(|p| p.is_absolute()) {
                return Ok(dir);
            }
            home.as_ref().map(|h| h.join(fallback)).ok_or_else(|| {
                StoreError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    "neither an absolute XDG base directory nor an absolute HOME is set",
                ))
            })
        };
        let paths = Paths {
            data: base("XDG_DATA_HOME", ".local/share")?.join(APP),
            cache: base("XDG_CACHE_HOME", ".cache")?.join(APP),
            state: base("XDG_STATE_HOME", ".local/state")?.join(APP),
            config: base("XDG_CONFIG_HOME", ".config")?.join(APP),
        };
        for dir in [&paths.data, &paths.cache, &paths.state, &paths.config] {
            private_dir(dir)?;
        }
        Ok(paths)
    }

    /// Base directories under `root` (tests and benches); creates nothing.
    pub fn for_tests(root: &Path) -> Paths {
        Paths {
            data: root.join("data").join(APP),
            cache: root.join("cache").join(APP),
            state: root.join("state").join(APP),
            config: root.join("config").join(APP),
        }
    }

    /// The locations of one account; creates nothing. Keys come from `AccountKey::derive`, or from
    /// stored text only after checking it is 32 lowercase hex characters; never from unchecked
    /// stored or server text, since any other string (`..`, an absolute path) would lead outside
    /// `data` and `cache`.
    pub fn account_dir(&self, account: &AccountKey) -> AccountPaths {
        debug_assert!(
            account.0.len() == 32
                && account
                    .0
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "an AccountKey must come from AccountKey::derive"
        );
        let data_dir = self.data.join(&account.0);
        let cache = self.cache.join(&account.0);
        AccountPaths {
            catalogue: data_dir.join("catalogue.sqlite"),
            blobs: cache.join("blobs"),
            thumbs: cache.join("thumbs"),
            data_dir,
        }
    }

    /// `cache/quarantine`: copies of unparseable blobs with their reports (spec §5.6). An account
    /// key is 32 hex characters, so it can never be `quarantine`.
    pub fn quarantine_dir(&self) -> PathBuf {
        self.cache.join("quarantine")
    }

    /// `state/logs`: rotated logs (spec §13.3).
    pub fn logs_dir(&self) -> PathBuf {
        self.state.join("logs")
    }

    /// `config/settings.toml`.
    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.toml")
    }
}

impl AccountKey {
    /// The key of an account on a server (`server_origin` as `ServerKind::origin()` gives it).
    /// No normalisation happens here.
    pub fn derive(server_origin: &str, account_id: &str) -> AccountKey {
        let mut hasher = Sha256::new();
        hasher.update(server_origin.as_bytes());
        hasher.update(b"\n");
        hasher.update(account_id.as_bytes());
        let hex = hex::encode(hasher.finalize());
        AccountKey(hex.get(..32).unwrap_or(hex.as_str()).to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn vars(pairs: &[(&str, &Path)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.as_os_str().to_owned()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn xdg_variables_win_over_home() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let paths = Paths::from_vars(&vars(&[
            ("HOME", &d.join("home")),
            ("XDG_DATA_HOME", &d.join("xd")),
            ("XDG_CACHE_HOME", &d.join("xc")),
            ("XDG_STATE_HOME", &d.join("xs")),
            ("XDG_CONFIG_HOME", &d.join("xg")),
        ]))
        .unwrap();
        assert_eq!(paths.data, d.join("xd/paperline"));
        assert_eq!(paths.cache, d.join("xc/paperline"));
        assert_eq!(paths.state, d.join("xs/paperline"));
        assert_eq!(paths.config, d.join("xg/paperline"));
    }

    #[test]
    fn home_fallbacks_follow_the_xdg_spec() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let paths = Paths::from_vars(&vars(&[("HOME", &home)])).unwrap();
        assert_eq!(paths.data, home.join(".local/share/paperline"));
        assert_eq!(paths.cache, home.join(".cache/paperline"));
        assert_eq!(paths.state, home.join(".local/state/paperline"));
        assert_eq!(paths.config, home.join(".config/paperline"));
    }

    #[test]
    fn relative_or_empty_xdg_variables_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let paths = Paths::from_vars(&vars(&[
            ("HOME", &home),
            ("XDG_DATA_HOME", Path::new("relative/dir")),
            ("XDG_CACHE_HOME", Path::new("")),
        ]))
        .unwrap();
        assert_eq!(paths.data, home.join(".local/share/paperline"));
        assert_eq!(paths.cache, home.join(".cache/paperline"));
    }

    #[test]
    fn no_home_and_no_xdg_is_an_error() {
        let err = Paths::from_vars(&vars(&[])).unwrap_err();
        assert!(matches!(err, StoreError::Io(e) if e.kind() == io::ErrorKind::NotFound));
    }

    #[test]
    fn base_directories_are_created_0700_and_tightened() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".config/paperline")).unwrap();
        fs::set_permissions(
            home.join(".config/paperline"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let paths = Paths::from_vars(&vars(&[("HOME", &home)])).unwrap();
        for p in [&paths.data, &paths.cache, &paths.state, &paths.config] {
            assert_eq!(mode(p), 0o700, "{}", p.display());
        }
        assert_eq!(
            mode(&home.join(".local/state")),
            0o700,
            "missing parents are created 0700 too"
        );
    }

    #[test]
    fn account_paths_use_the_key_never_the_account_name() {
        let root = Path::new("/r");
        let paths = Paths::for_tests(root);
        assert_eq!(paths.data, Path::new("/r/data/paperline"));
        assert_eq!(paths.cache, Path::new("/r/cache/paperline"));
        assert_eq!(paths.state, Path::new("/r/state/paperline"));
        assert_eq!(paths.config, Path::new("/r/config/paperline"));
        let account = paths.account_dir(&AccountKey::derive(
            "https://cloud.example.test",
            "user-0001",
        ));
        let dir = "bd0af14d90fe22c38bb756b5daac25ff";
        assert_eq!(account.data_dir, Path::new("/r/data/paperline").join(dir));
        assert_eq!(
            account.catalogue,
            Path::new("/r/data/paperline")
                .join(dir)
                .join("catalogue.sqlite")
        );
        assert_eq!(
            account.blobs,
            Path::new("/r/cache/paperline").join(dir).join("blobs")
        );
        assert_eq!(
            account.thumbs,
            Path::new("/r/cache/paperline").join(dir).join("thumbs")
        );
        assert!(
            !root.exists() || !paths.data.exists(),
            "for_tests and account_dir create nothing"
        );
    }

    #[test]
    fn account_keys_are_32_hex_of_sha256_origin_newline_id() {
        // printf '<origin>\n<id>' | sha256sum | cut -c1-32
        assert_eq!(
            AccountKey::derive("https://cloud.example.test", "user-0001").0,
            "bd0af14d90fe22c38bb756b5daac25ff"
        );
        assert_eq!(
            AccountKey::derive("https://cloud.example.test", "user-0002").0,
            "e64b47aa1fda655c30584ace19c92f8d"
        );
        assert_eq!(
            AccountKey::derive("http://192.0.2.5:3000", "user-0001").0,
            "64a652a2b6fc450e1c8f3cfc2a84bc7c"
        );
    }

    #[test]
    fn quarantine_logs_and_settings_locations() {
        let paths = Paths::for_tests(Path::new("/r"));
        assert_eq!(
            paths.quarantine_dir(),
            Path::new("/r/cache/paperline/quarantine")
        );
        assert_eq!(paths.logs_dir(), Path::new("/r/state/paperline/logs"));
        assert_eq!(
            paths.settings_file(),
            Path::new("/r/config/paperline/settings.toml")
        );
    }

    #[test]
    #[cfg_attr(not(debug_assertions), ignore = "the guard is a debug_assert")]
    #[should_panic(expected = "AccountKey::derive")]
    fn account_dir_refuses_a_key_that_could_leave_the_data_dir() {
        let paths = Paths::for_tests(Path::new("/r"));
        let _ = paths.account_dir(&AccountKey("../../escape".to_owned()));
    }

    #[test]
    #[cfg_attr(not(debug_assertions), ignore = "the guard is a debug_assert")]
    #[should_panic(expected = "AccountKey::derive")]
    fn account_dir_refuses_an_uppercase_key() {
        let paths = Paths::for_tests(Path::new("/r"));
        let _ = paths.account_dir(&AccountKey("BD0AF14D90FE22C38BB756B5DAAC25FF".to_owned()));
    }
}
