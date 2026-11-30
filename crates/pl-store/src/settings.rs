// SPDX-License-Identifier: AGPL-3.0-or-later
//! `settings.toml` (spec §5.6): non-secret settings and the shortcut map. Edited with toml_edit,
//! so a hand-edited file keeps its comments, order and formatting. Keys are dotted paths into
//! tables (`library.view.files.sort` is `[library.view.files] sort = …`). Rules: Task A14.
//!
//! A file that cannot be read (not UTF-8, not TOML, over 1 MiB, not a regular file) is reported
//! by `load` and left untouched. When `save` later replaces such a file, it first keeps it under
//! a new name (`settings.toml.unreadable`, then `.unreadable.1`, …), so a hand-edited file with a
//! typo is never lost.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value};

use crate::error::StoreError;
use crate::fsutil::{private_dir, sync_dir};

/// Largest settings file `load` accepts.
const MAX_SETTINGS_BYTES: u64 = 1 << 20;
/// The error for a file over `MAX_SETTINGS_BYTES`.
const TOO_LARGE: &str = "settings file is larger than 1 MiB";
/// Most segments a key may have.
const MAX_KEY_SEGMENTS: usize = 8;
/// How many copies of unreadable settings files `save` keeps before it refuses to replace one.
const MAX_UNREADABLE_COPIES: u32 = 100;

/// Makes temp names unique inside one process.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// What the spec fixes about a key's value.
enum Rule {
    Str {
        allowed: &'static [&'static str],
        default: Option<&'static str>,
    },
    Uuid,
    Bool(Option<bool>),
    Int {
        allowed: &'static [i64],
        default: Option<i64>,
    },
}

/// Keys with a domain or a default (Task A14 table). Every other well-formed key is stored and
/// read as it is.
const RULES: &[(&str, Rule)] = &[
    (
        "server.kind",
        Rule::Str {
            allowed: &["rmfakecloud", "official"],
            default: None,
        },
    ),
    (
        "sync.interval_min",
        Rule::Int {
            allowed: &[0, 5, 15],
            default: Some(5),
        },
    ),
    ("sync.at_startup", Rule::Bool(Some(true))),
    ("device.id", Rule::Uuid),
    (
        "tablet.info_read_ms",
        Rule::Int {
            allowed: &[],
            default: None,
        },
    ),
    (
        "notebook.page_size",
        Rule::Str {
            allowed: &["rm2", "rmpp", "rmppm"],
            default: None,
        },
    ),
    (
        "ui.theme",
        Rule::Str {
            allowed: &["light", "dark", "system"],
            default: Some("system"),
        },
    ),
    ("ui.reopen_windows", Rule::Bool(Some(true))),
    (
        "library.layout",
        Rule::Str {
            allowed: &["grid", "list"],
            default: Some("grid"),
        },
    ),
    (
        "library.grid_zoom",
        Rule::Int {
            allowed: &[],
            default: None,
        },
    ),
];

fn rule(key: &str) -> Option<&'static Rule> {
    RULES.iter().find(|(k, _)| *k == key).map(|(_, r)| r)
}

/// The segments of a well-formed key: 1-8 non-empty runs of `[A-Za-z0-9_-]` joined by dots.
fn segments(key: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = key.split('.').collect();
    let ok = parts.len() <= MAX_KEY_SEGMENTS && parts.iter().all(|p| is_segment(p));
    ok.then_some(parts)
}

/// One non-empty run of `[A-Za-z0-9_-]`.
fn is_segment(part: &str) -> bool {
    !part.is_empty()
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `shortcuts.<action>` for a one-segment action id.
fn shortcut_key(action: &str) -> Option<String> {
    is_segment(action).then(|| format!("shortcuts.{action}"))
}

/// Walks to the table that holds the last segment, creating implicit tables (or inline tables
/// inside an inline table) and replacing a value that is in the way.
fn parent_mut<'d>(
    table: &'d mut dyn TableLike,
    inline: bool,
    path: &[&str],
) -> Option<&'d mut dyn TableLike> {
    let Some((first, rest)) = path.split_first() else {
        return Some(table);
    };
    if !table.get(first).is_some_and(Item::is_table_like) {
        let fresh = if inline {
            Item::Value(Value::InlineTable(InlineTable::new()))
        } else {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        };
        table.insert(first, fresh);
    }
    let child = table.get_mut(first)?;
    let child_inline = matches!(child, Item::Value(_));
    parent_mut(child.as_table_like_mut()?, child_inline, rest)
}

/// The bytes of `path`, or `None` when it does not exist. Anything but a regular file of at most
/// `MAX_SETTINGS_BYTES` is refused twice: by a stat before opening (so a device is normally never
/// opened at all), and again on the opened descriptor, because the path can be swapped between
/// the two. The open uses `O_NONBLOCK | O_NOCTTY`, so a FIFO or terminal swapped in is refused
/// instead of blocking or becoming the controlling terminal. At most `MAX_SETTINGS_BYTES + 1`
/// bytes are read, so a file that grows after the checks cannot make the read allocate without
/// bound.
fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    match fs::metadata(path) {
        Ok(meta) => check_regular(&meta)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    read_opened(path)
}

/// Refuses anything but a regular file of at most `MAX_SETTINGS_BYTES`.
fn check_regular(meta: &fs::Metadata) -> Result<(), StoreError> {
    if !meta.is_file() {
        return Err(StoreError::Corrupt("settings path is not a regular file"));
    }
    if meta.len() > MAX_SETTINGS_BYTES {
        return Err(StoreError::Corrupt(TOO_LARGE));
    }
    Ok(())
}

/// Opens `path` without blocking, checks the opened descriptor and reads it (`None` when it does
/// not exist).
fn read_opened(path: &Path) -> Result<Option<Vec<u8>>, StoreError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    check_regular(&file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(StoreError::Corrupt(TOO_LARGE));
    }
    Ok(Some(bytes))
}

/// Keeps the file at `path` under the first free name `<name>.unreadable`, `<name>.unreadable.1`,
/// … before `save` renames a new file over it. A hard link: nothing is copied, an earlier copy is
/// never replaced, and `path` keeps pointing at the old file until the rename. Idempotent: when
/// one of the names already is that file (same device and inode, e.g. a save whose install failed
/// is retried), no further name is added.
fn keep_unreadable(path: &Path, dir: &Path, name: &OsStr) -> Result<(), StoreError> {
    let original = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let is_original = |copy: &Path| {
        fs::symlink_metadata(copy)
            .is_ok_and(|m| m.dev() == original.dev() && m.ino() == original.ino())
    };
    let copies: Vec<_> = (0..MAX_UNREADABLE_COPIES)
        .map(|n| {
            let mut copy = name.to_owned();
            copy.push(".unreadable");
            if n > 0 {
                copy.push(format!(".{n}"));
            }
            dir.join(copy)
        })
        .collect();
    if copies.iter().any(|copy| is_original(copy)) {
        return Ok(());
    }
    for (n, copy) in copies.iter().enumerate() {
        match fs::hard_link(path, copy) {
            Ok(()) => {
                tracing::warn!(
                    copy = n,
                    "settings: kept the unreadable settings file under a new name"
                );
                return Ok(());
            }
            // Another save may have kept the same file under this name meanwhile.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && is_original(copy) => {
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(StoreError::Corrupt(
        "too many unreadable settings files are kept",
    ))
}

/// Writes `text` to the new file `tmp` (exactly 0600, whatever the umask), fsyncs it, renames it
/// over `path` and fsyncs `dir`.
fn install(text: &str, tmp: &Path, path: &Path, dir: &Path) -> Result<(), StoreError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    sync_dir(dir)
}

/// The settings document. `Clone` (index CA30): the bridge hands copies to worker threads.
#[derive(Clone)]
pub struct Settings {
    doc: DocumentMut,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            doc: DocumentMut::new(),
        }
    }
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("top_level_keys", &self.doc.as_table().len())
            .finish_non_exhaustive()
    }
}

impl Settings {
    /// Reads `path`; a missing or empty file gives the defaults. A file that is not UTF-8, not
    /// TOML, over 1 MiB or not a regular file is `StoreError::Corrupt` and is left untouched.
    pub fn load(path: &Path) -> Result<Settings, StoreError> {
        let Some(bytes) = read_bounded(path)? else {
            return Ok(Settings::default());
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| StoreError::Corrupt("settings file is not UTF-8"))?;
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|_| StoreError::Corrupt("settings file is not valid TOML"))?;
        Ok(Settings { doc })
    }

    /// Writes `path` atomically with mode 0600: a temp file in the same directory, fsync, rename,
    /// fsync of the directory (created 0700 if missing). A file at `path` that `load` cannot read
    /// is kept under a new name first. A document that would serialise to more than 1 MiB (which
    /// `load` would refuse) is `StoreError::Corrupt`, and then nothing on disk is touched.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        let text = self.doc.to_string();
        if text.len() as u64 > MAX_SETTINGS_BYTES {
            return Err(StoreError::Corrupt("settings would be larger than 1 MiB"));
        }
        let dir = path
            .parent()
            .ok_or(StoreError::Corrupt("settings path has no parent"))?;
        let name = path
            .file_name()
            .ok_or(StoreError::Corrupt("settings path has no file name"))?;
        private_dir(dir)?;
        if Settings::load(path).is_err() {
            keep_unreadable(path, dir, name)?;
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut tmp_name = name.to_owned();
        tmp_name.push(format!(".{}.{seq}.tmp", std::process::id()));
        let tmp = dir.join(tmp_name);
        let result = install(&text, &tmp, path, dir);
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// A string setting, its default, or `None`.
    pub fn get_str(&self, key: &str) -> Option<String> {
        let stored = self.lookup(key).and_then(Item::as_str);
        match rule(key) {
            Some(Rule::Str { allowed, default }) => stored
                .filter(|s| allowed.is_empty() || allowed.contains(s))
                .or(*default)
                .map(str::to_owned),
            Some(Rule::Uuid) => stored
                .filter(|s| uuid::Uuid::parse_str(s).is_ok())
                .map(str::to_owned),
            Some(Rule::Bool(_) | Rule::Int { .. }) => None,
            None => stored.map(str::to_owned),
        }
    }

    /// Sets a string setting.
    pub fn set_str(&mut self, key: &str, value: &str) {
        self.set_value(key, Value::from(value));
    }

    /// A boolean setting, its default, or `None`.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        let stored = self.lookup(key).and_then(Item::as_bool);
        match rule(key) {
            Some(Rule::Bool(default)) => stored.or(*default),
            Some(_) => None,
            None => stored,
        }
    }

    /// Sets a boolean setting.
    pub fn set_bool(&mut self, key: &str, value: bool) {
        self.set_value(key, Value::from(value));
    }

    /// An integer setting, its default, or `None`.
    pub fn get_i64(&self, key: &str) -> Option<i64> {
        let stored = self.lookup(key).and_then(Item::as_integer);
        match rule(key) {
            Some(Rule::Int { allowed, default }) => stored
                .filter(|v| allowed.is_empty() || allowed.contains(v))
                .or(*default),
            Some(_) => None,
            None => stored,
        }
    }

    /// Sets an integer setting.
    pub fn set_i64(&mut self, key: &str, value: i64) {
        self.set_value(key, Value::from(value));
    }

    /// The user's override for `action` (`Some("")` = unbound), or `None` for the default.
    pub fn shortcut(&self, action: &str) -> Option<String> {
        let key = shortcut_key(action)?;
        self.lookup(&key).and_then(Item::as_str).map(str::to_owned)
    }

    /// Stores (`Some`) or removes (`None`) the override for `action`.
    pub fn set_shortcut(&mut self, action: &str, keys: Option<&str>) {
        let Some(key) = shortcut_key(action) else {
            tracing::warn!(
                action_len = action.len(),
                "settings: ignoring a malformed action id"
            );
            return;
        };
        match keys {
            Some(keys) => self.set_value(&key, Value::from(keys)),
            None => self.remove(&key),
        }
    }

    /// The item at `key`. Reads through `Item::get`, which never inserts (unlike `Item::get_mut`,
    /// whose `IndexMut` adds an empty entry for a missing key) and also reads inline tables.
    fn lookup(&self, key: &str) -> Option<&Item> {
        let mut item = self.doc.as_item();
        for part in segments(key)? {
            item = item.get(part)?;
        }
        Some(item)
    }

    /// Stores `value` at `key`; replacing an existing value keeps its decor (spacing and a
    /// trailing comment), a new key is appended to its table.
    fn set_value(&mut self, key: &str, value: Value) {
        let Some(parts) = segments(key) else {
            tracing::warn!(key_len = key.len(), "settings: ignoring a malformed key");
            return;
        };
        let Some((leaf, parents)) = parts.split_last() else {
            return;
        };
        let Some(table) = parent_mut(self.doc.as_table_mut(), false, parents) else {
            return;
        };
        match table.get_mut(leaf).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = value;
                *old.decor_mut() = decor;
            }
            None => {
                table.insert(leaf, Item::Value(value));
            }
        }
    }

    /// Removes `key` if it is present; creates nothing.
    fn remove(&mut self, key: &str) {
        let Some(parts) = segments(key) else {
            return;
        };
        let Some((leaf, parents)) = parts.split_last() else {
            return;
        };
        let mut table: &mut dyn TableLike = self.doc.as_table_mut();
        for part in parents {
            let Some(next) = table.get_mut(part).and_then(Item::as_table_like_mut) else {
                return;
            };
            table = next;
        }
        table.remove(leaf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const DOC: &str = "11111111-2222-4333-8444-555555555555";
    const HAND_EDITED: &str = "# Paperline settings, edited by hand\n\n[ui]\ntheme = \"dark\"   # I like dark\nlanguage = \"en\"\n\n[sync]\ninterval_min = 15\n";

    fn file(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("config").join("settings.toml")
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(&file(&dir)).unwrap();
        assert_eq!(s.get_i64("sync.interval_min"), Some(5));
        assert_eq!(s.get_bool("sync.at_startup"), Some(true));
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("system"));
        assert_eq!(s.get_bool("ui.reopen_windows"), Some(true));
        assert_eq!(s.get_str("library.layout").as_deref(), Some("grid"));
        assert_eq!(
            s.get_str("notebook.page_size"),
            None,
            "comes from the detected tablet model"
        );
        assert_eq!(s.get_str("server.url"), None);
        assert_eq!(s.shortcut("find"), None);
        assert!(!file(&dir).exists(), "loading never creates the file");
    }

    #[test]
    fn an_empty_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(file(&dir).parent().unwrap()).unwrap();
        fs::write(file(&dir), "").unwrap();
        let s = Settings::load(&file(&dir)).unwrap();
        assert_eq!(s.get_i64("sync.interval_min"), Some(5));
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("system"));
    }

    #[test]
    fn every_contract_key_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        let strings = [
            ("server.kind", "rmfakecloud"),
            ("server.url", "https://cloud.example.test"),
            ("server.ca_path", "/etc/ssl/example-ca.pem"),
            ("server.auth_url", "https://auth.example.test"),
            ("server.sync_url", "https://sync.example.test"),
            ("device.id", "22222222-0000-4000-8000-000000000001"),
            ("tablet.address", "192.0.2.7"),
            ("tablet.backup_dir", "/backups/tablet"),
            (
                "tablet.host_key_fp",
                "SHA256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
            ),
            ("tablet.model", "rm2"),
            ("tablet.software", "3.0.0.0"),
            ("notebook.page_size", "rmpp"),
            ("ui.theme", "dark"),
            ("ui.language", "de"),
            ("library.view.files.sort", "modified"),
            ("library.layout", "list"),
            (
                "ui.open_documents",
                "00000000-0000-4000-8000-000000000001,00000000-0000-4000-8000-000000000002",
            ),
        ];
        for (k, v) in strings {
            s.set_str(k, v);
        }
        s.set_i64("sync.interval_min", 15);
        s.set_bool("sync.at_startup", false);
        s.set_i64("tablet.info_read_ms", 1_800_000_000_000);
        s.set_bool("ui.reopen_windows", false);
        s.set_bool("sync.paired", true);
        s.set_bool("library.cloud_warning_dismissed", true);
        s.set_bool("library.view.files.descending", true);
        s.set_i64("library.grid_zoom", 125);
        s.set_str(&format!("window.{DOC}.geometry"), "10,20,800,600");
        s.set_str(&format!("window.{DOC}.tray"), "slim");
        s.set_bool(&format!("window.{DOC}.inspector"), false);
        s.set_shortcut("find", Some("Ctrl+F"));
        s.save(&file(&dir)).unwrap();
        let back = Settings::load(&file(&dir)).unwrap();
        for (k, v) in strings {
            assert_eq!(back.get_str(k).as_deref(), Some(v), "{k}");
        }
        assert_eq!(back.get_i64("sync.interval_min"), Some(15));
        assert_eq!(back.get_bool("sync.at_startup"), Some(false));
        assert_eq!(back.get_i64("tablet.info_read_ms"), Some(1_800_000_000_000));
        assert_eq!(back.get_bool("ui.reopen_windows"), Some(false));
        assert_eq!(back.get_bool("sync.paired"), Some(true));
        assert_eq!(back.get_bool("library.cloud_warning_dismissed"), Some(true));
        let copy = back.clone();
        assert_eq!(
            copy.get_bool("sync.paired"),
            Some(true),
            "a clone carries the values (CA30)"
        );
        assert_eq!(back.get_bool("library.view.files.descending"), Some(true));
        assert_eq!(back.get_i64("library.grid_zoom"), Some(125));
        assert_eq!(
            back.get_str(&format!("window.{DOC}.geometry")).as_deref(),
            Some("10,20,800,600")
        );
        assert_eq!(
            back.get_str(&format!("window.{DOC}.tray")).as_deref(),
            Some("slim")
        );
        assert_eq!(
            back.get_bool(&format!("window.{DOC}.inspector")),
            Some(false)
        );
        assert_eq!(back.shortcut("find").as_deref(), Some("Ctrl+F"));
    }

    #[test]
    fn save_is_atomic_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        let mut s = Settings::default();
        s.set_str("ui.theme", "light");
        s.save(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        s.set_str("ui.theme", "dark");
        s.save(&path).unwrap();
        assert_eq!(
            mode(&path),
            0o600,
            "a looser file is replaced by a 0600 one"
        );
        assert_eq!(
            names(path.parent().unwrap()),
            vec!["settings.toml".to_owned()],
            "no temp file left, and a readable file is replaced without a copy"
        );
    }

    #[test]
    fn editing_preserves_comments_order_and_formatting() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, HAND_EDITED).unwrap();
        let mut s = Settings::load(&path).unwrap();
        s.set_str("ui.theme", "light");
        s.save(&path).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            HAND_EDITED.replace("\"dark\"", "\"light\"")
        );
    }

    #[test]
    fn new_nested_keys_get_dotted_table_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        let mut s = Settings::default();
        s.set_str("library.view.files.sort", "name");
        s.set_bool("library.view.files.descending", true);
        s.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.lines().any(|l| l == "[library.view.files]"), "{text}");
        assert!(
            !text
                .lines()
                .any(|l| l == "[library]" || l == "[library.view]"),
            "{text}"
        );
    }

    #[test]
    fn invalid_values_fall_back_to_the_default_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "[ui]\ntheme = \"purple\"\n[sync]\ninterval_min = 7\nat_startup = \"yes\"\n[device]\nid = \"not-a-uuid\"\n[server]\nkind = \"other\"\n",
        )
        .unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("system"));
        assert_eq!(s.get_i64("sync.interval_min"), Some(5));
        assert_eq!(s.get_bool("sync.at_startup"), Some(true));
        assert_eq!(s.get_str("device.id"), None);
        assert_eq!(s.get_str("server.kind"), None);
    }

    #[test]
    fn typed_getters_do_not_cross_types() {
        let mut s = Settings::default();
        s.set_i64("library.grid_zoom", 100);
        s.set_str("window.x.tray", "slim");
        assert_eq!(s.get_str("library.grid_zoom"), None);
        assert_eq!(s.get_bool("library.grid_zoom"), None);
        assert_eq!(s.get_i64("window.x.tray"), None);
        assert_eq!(
            s.get_str("sync.interval_min"),
            None,
            "a known integer key is not a string"
        );
    }

    #[test]
    fn shortcuts_store_overrides_only() {
        let mut s = Settings::default();
        assert_eq!(s.shortcut("find"), None);
        s.set_shortcut("find", Some("Ctrl+Shift+F"));
        assert_eq!(s.shortcut("find").as_deref(), Some("Ctrl+Shift+F"));
        s.set_shortcut("find", Some(""));
        assert_eq!(
            s.shortcut("find").as_deref(),
            Some(""),
            "explicitly unbound"
        );
        s.set_shortcut("find", None);
        assert_eq!(s.shortcut("find"), None, "back to the caller's default");
        s.set_shortcut("tool.pen", Some("P"));
        assert_eq!(
            s.shortcut("tool.pen"),
            None,
            "action ids with dots are refused"
        );
        assert_eq!(s.get_str("tool.pen"), None);
    }

    #[test]
    fn malformed_toml_is_reported_and_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "[ui\ntheme = ").unwrap();
        assert!(matches!(Settings::load(&path), Err(StoreError::Corrupt(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "[ui\ntheme = ");
        fs::write(&path, [0xffu8, 0xfe, 0x00]).unwrap();
        assert!(matches!(Settings::load(&path), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn a_file_over_1_mib_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("# {}\n", "x".repeat(1 << 20))).unwrap();
        assert!(matches!(Settings::load(&path), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn a_file_of_exactly_1_mib_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let head = "[ui]\ntheme = \"dark\"\n# ";
        let text = format!("{head}{}\n", "x".repeat((1 << 20) - head.len() - 1));
        assert_eq!(text.len(), 1 << 20);
        fs::write(&path, text).unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("dark"));
    }

    #[test]
    fn deep_nesting_is_refused_without_overflowing_the_stack() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let n = 100_000;
        let dotted = vec!["k"; n].join(".");
        for text in [
            format!("a = {}{}\n", "[".repeat(n), "]".repeat(n)),
            format!("a = {}1{}\n", "{b = ".repeat(n), "}".repeat(n)),
            format!("{dotted} = 1\n"),
            format!("[{dotted}]\n"),
        ] {
            assert!(
                text.len() < 1 << 20,
                "under the size limit, so depth decides"
            );
            fs::write(&path, &text).unwrap();
            assert!(
                matches!(Settings::load(&path), Err(StoreError::Corrupt(_))),
                "{}",
                text.get(..16).unwrap()
            );
        }
    }

    #[test]
    fn a_directory_in_place_of_the_file_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.join("inside")).unwrap();
        assert!(matches!(Settings::load(&path), Err(StoreError::Corrupt(_))));
        let mut s = Settings::default();
        s.set_str("ui.theme", "dark");
        assert!(s.save(&path).is_err());
        assert!(
            path.join("inside").is_dir(),
            "the directory is left as it was"
        );
        assert_eq!(
            names(path.parent().unwrap()),
            vec!["settings.toml".to_owned()],
            "no temp file left"
        );
    }

    #[test]
    fn saving_over_an_unreadable_file_keeps_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "[ui\ntheme = ").unwrap();
        assert!(Settings::load(&path).is_err());
        let mut s = Settings::default();
        s.set_str("ui.theme", "dark");
        s.save(&path).unwrap();
        let parent = path.parent().unwrap();
        assert_eq!(
            fs::read_to_string(parent.join("settings.toml.unreadable")).unwrap(),
            "[ui\ntheme = "
        );
        assert_eq!(
            Settings::load(&path)
                .unwrap()
                .get_str("ui.theme")
                .as_deref(),
            Some("dark")
        );
        let oversized = format!("# {}\n", "x".repeat(1 << 20));
        fs::write(&path, &oversized).unwrap();
        s.save(&path).unwrap();
        assert_eq!(
            fs::read_to_string(parent.join("settings.toml.unreadable.1")).unwrap(),
            oversized,
            "an earlier copy is never replaced"
        );
        assert_eq!(
            names(parent),
            vec![
                "settings.toml".to_owned(),
                "settings.toml.unreadable".to_owned(),
                "settings.toml.unreadable.1".to_owned(),
            ]
        );
    }

    #[test]
    fn a_document_over_1_mib_is_never_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, HAND_EDITED).unwrap();
        let mut s = Settings::load(&path).unwrap();
        s.set_str("ui.note", &"x".repeat(1 << 20));
        assert!(matches!(s.save(&path), Err(StoreError::Corrupt(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), HAND_EDITED);
        assert_eq!(
            names(path.parent().unwrap()),
            vec!["settings.toml".to_owned()],
            "no temp file, no copy"
        );
        let fresh = dir.path().join("new").join("settings.toml");
        assert!(matches!(s.save(&fresh), Err(StoreError::Corrupt(_))));
        assert!(
            !fresh.parent().unwrap().exists(),
            "refused before the directory is created"
        );
    }

    /// `mkfifo path`; false (and the caller skips) only when `mkfifo` is not installed.
    fn mkfifo(path: &Path) -> bool {
        match std::process::Command::new("mkfifo").arg(path).status() {
            Ok(status) => {
                assert!(status.success(), "mkfifo failed: {status}");
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                eprintln!("skipping: mkfifo is not installed");
                false
            }
            Err(e) => panic!("mkfifo: {e}"),
        }
    }

    /// Runs `f` on its own thread and fails the test if it has not returned within 10 s.
    fn within_10s<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("blocked on the FIFO")
    }

    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if !mkfifo(&path) {
            return;
        }
        let p = path.clone();
        assert!(matches!(
            within_10s(move || Settings::load(&p)),
            Err(StoreError::Corrupt(_))
        ));
        let p = path.clone();
        assert!(
            matches!(
                within_10s(move || read_opened(&p)),
                Err(StoreError::Corrupt(_))
            ),
            "a path swapped to a FIFO after the stat is refused by the opened descriptor"
        );
    }

    #[test]
    fn keeping_an_unreadable_file_twice_adds_no_second_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        let parent = path.parent().unwrap();
        let name = path.file_name().unwrap();
        fs::create_dir_all(parent).unwrap();
        fs::write(&path, "[ui\n").unwrap();
        keep_unreadable(&path, parent, name).unwrap();
        keep_unreadable(&path, parent, name).unwrap();
        assert_eq!(
            names(parent),
            vec![
                "settings.toml".to_owned(),
                "settings.toml.unreadable".to_owned()
            ],
            "a retried save (first install failed) keeps one copy"
        );
        fs::remove_file(parent.join("settings.toml.unreadable")).unwrap();
        fs::hard_link(&path, parent.join("settings.toml.unreadable.5")).unwrap();
        keep_unreadable(&path, parent, name).unwrap();
        assert_eq!(
            names(parent),
            vec![
                "settings.toml".to_owned(),
                "settings.toml.unreadable.5".to_owned()
            ],
            "a copy under any of the names counts"
        );
    }

    #[test]
    fn the_hundredth_kept_copy_is_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        fs::write(&path, "[ui\n").unwrap();
        let copy = |n: u32| {
            parent.join(if n == 0 {
                "settings.toml.unreadable".to_owned()
            } else {
                format!("settings.toml.unreadable.{n}")
            })
        };
        for n in 0..100 {
            fs::write(copy(n), format!("copy {n}")).unwrap();
        }
        let before = names(parent);
        assert_eq!(before.len(), 101);
        let mut s = Settings::default();
        s.set_str("ui.theme", "dark");
        assert!(matches!(s.save(&path), Err(StoreError::Corrupt(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "[ui\n");
        for n in 0..100 {
            assert_eq!(fs::read_to_string(copy(n)).unwrap(), format!("copy {n}"));
        }
        assert_eq!(names(parent), before, "no new name and no temp file");
    }

    #[test]
    fn inline_tables_are_read_and_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = file(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "server = { url = \"https://cloud.example.test\" }\n").unwrap();
        let mut s = Settings::load(&path).unwrap();
        assert_eq!(
            s.get_str("server.url").as_deref(),
            Some("https://cloud.example.test")
        );
        s.set_str("server.kind", "rmfakecloud");
        s.save(&path).unwrap();
        let back = Settings::load(&path).unwrap();
        assert_eq!(back.get_str("server.kind").as_deref(), Some("rmfakecloud"));
        assert_eq!(
            back.get_str("server.url").as_deref(),
            Some("https://cloud.example.test")
        );
    }

    #[test]
    fn a_value_in_the_way_of_a_table_is_replaced() {
        let mut s = Settings::default();
        s.set_str("ui", "not a table");
        s.set_str("ui.theme", "dark");
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("dark"));
    }

    #[test]
    fn malformed_keys_are_ignored() {
        let mut s = Settings::default();
        for key in [
            "",
            ".",
            "ui.",
            ".ui",
            "ui..theme",
            "ui.the me",
            "a.b.c.d.e.f.g.h.i",
        ] {
            s.set_str(key, "x");
            assert_eq!(s.get_str(key), None, "{key:?}");
        }
        assert_eq!(format!("{s:?}"), "Settings { top_level_keys: 0, .. }");
    }

    #[test]
    fn debug_prints_no_values() {
        let mut s = Settings::default();
        s.set_str("server.url", "https://cloud.example.test");
        let shown = format!("{s:?}");
        assert!(!shown.contains("example.test"), "{shown}");
        assert_eq!(shown, "Settings { top_level_keys: 1, .. }");
    }
}
