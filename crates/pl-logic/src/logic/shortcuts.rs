// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shortcut registry: every spec §4.10 action, its default keys, scopes and conflicts (SET-07), and
//! the settings rules `SettingsModel` applies (Task E3). Keys are Qt's portable key text;
//! alternatives are joined by [`SEPARATOR`].
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use pl_store::settings::Settings;
use pl_sync::notify::PollSchedule;

use crate::logic::SettingsAccess;

/// Where an action applies (spec §4.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The library window.
    Library,
    /// A document window.
    Document,
    /// Every window.
    Global,
    /// The library and document windows.
    Both,
    /// The find bar.
    Find,
}

impl Scope {
    /// The scope's id for QML (`"library"`, `"document"`, `"global"`, `"both"`, `"find"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Library => "library",
            Scope::Document => "document",
            Scope::Global => "global",
            Scope::Both => "both",
            Scope::Find => "find",
        }
    }
}

/// One rebindable action.
#[derive(Debug)]
pub struct Action {
    /// Stable id (one segment of `[A-Za-z0-9_-]`, the settings key `shortcuts.<id>`).
    pub id: &'static str,
    /// English label; QML translates it with `qsTr`, keyed on the id (E8).
    pub label: &'static str,
    /// Where it applies.
    pub scope: Scope,
    /// Default keys.
    pub default: &'static str,
    /// A single-letter tool key: inactive while a text field has focus (spec §4.10).
    pub tool_key: bool,
    /// Held, not pressed: the binding is exactly one modifier name.
    pub hold: bool,
}

const fn act(id: &'static str, label: &'static str, scope: Scope, default: &'static str) -> Action {
    Action {
        id,
        label,
        scope,
        default,
        tool_key: false,
        hold: false,
    }
}

const fn tool(id: &'static str, label: &'static str, default: &'static str) -> Action {
    Action {
        tool_key: true,
        ..act(id, label, Scope::Document, default)
    }
}

/// Every action of spec §4.10, in display order.
pub const ACTIONS: &[Action] = &[
    act("new-notebook", "New notebook", Scope::Library, "Ctrl+N"),
    act("new-folder", "New folder", Scope::Library, "Ctrl+Shift+N"),
    act("quick-sheet", "Add quick sheet", Scope::Global, "Ctrl+O"),
    act("import", "Import", Scope::Library, "Ctrl+I"),
    act("italic", "Italic", Scope::Document, "Ctrl+I"),
    act("export", "Export…", Scope::Both, "Ctrl+E"),
    act(
        "export-rmdoc",
        "Export as rM file",
        Scope::Both,
        "Ctrl+Shift+E",
    ),
    act("move", "Move", Scope::Library, "Ctrl+Shift+M"),
    act("cut", "Cut", Scope::Both, "Ctrl+X"),
    act("copy", "Copy", Scope::Both, "Ctrl+C"),
    act("paste", "Paste", Scope::Both, "Ctrl+V"),
    act(
        "paste-plain",
        "Paste without formatting",
        Scope::Document,
        "Ctrl+Shift+V",
    ),
    act("undo", "Undo", Scope::Both, "Ctrl+Z"),
    act("redo", "Redo", Scope::Both, "Ctrl+Y | Ctrl+Shift+Z"),
    act("select-all", "Select all", Scope::Both, "Ctrl+A"),
    act("delete", "Delete selection", Scope::Both, "Del | Backspace"),
    act("find", "Find", Scope::Both, "Ctrl+F"),
    act("find-next", "Next hit", Scope::Find, "Return"),
    act("find-prev", "Previous hit", Scope::Find, "Shift+Return"),
    act("zoom-in", "Zoom in", Scope::Both, "Ctrl++"),
    act("zoom-out", "Zoom out", Scope::Both, "Ctrl+-"),
    act("zoom-reset", "Reset zoom", Scope::Both, "Ctrl+0"),
    act("fullscreen", "Fullscreen", Scope::Both, "F11"),
    act("page-prev", "Previous page", Scope::Document, "PgUp | Left"),
    act("page-next", "Next page", Scope::Document, "PgDown | Right"),
    act("page-first", "First page", Scope::Document, "Home"),
    act("page-last", "Last page", Scope::Document, "End"),
    act("close", "Close window", Scope::Both, "Ctrl+W"),
    act("leave-mode", "Leave the current mode", Scope::Both, "Esc"),
    act("bold", "Bold", Scope::Document, "Ctrl+B"),
    act("style-title", "Title", Scope::Document, "Ctrl+1"),
    act("style-subheading", "Subheading", Scope::Document, "Ctrl+2"),
    act(
        "style-subheading2",
        "Subheading 2",
        Scope::Document,
        "Ctrl+3",
    ),
    act("style-body", "Body", Scope::Document, "Ctrl+4"),
    act("style-bullets", "Bullets", Scope::Document, "Ctrl+5"),
    act("style-numbered", "Numbered", Scope::Document, "Ctrl+6"),
    act("style-checkboxes", "Checkboxes", Scope::Document, "Ctrl+7"),
    act("search-palette", "Search palette", Scope::Global, "Ctrl+K"),
    tool("tool-select", "Select tool", "V"),
    tool("tool-text", "Text tool", "T"),
    tool("tool-draw", "Draw tool", "P"),
    tool("tool-eraser", "Eraser", "E"),
    tool("tool-area-erase", "Area erase", "Shift+E"),
    act(
        "insert-image",
        "Insert image",
        Scope::Document,
        "Ctrl+Shift+I",
    ),
    act("transcribe", "Transcribe", Scope::Document, "Ctrl+T"),
    act(
        "toggle-tray",
        "Toggle tool tray",
        Scope::Document,
        "Ctrl+\\",
    ),
    act(
        "toggle-inspector",
        "Toggle inspector",
        Scope::Document,
        "Ctrl+Shift+\\",
    ),
    act(
        "toggle-focus",
        "Toggle focus state",
        Scope::Document,
        "Ctrl+Alt+\\",
    ),
    act("group", "Group", Scope::Document, "Ctrl+G"),
    act("ungroup", "Ungroup", Scope::Document, "Ctrl+Shift+G"),
    act("rename", "Rename", Scope::Library, "F2"),
    Action {
        hold: true,
        ..act(
            "suspend-snap",
            "Suspend snapping (hold)",
            Scope::Document,
            "Alt",
        )
    },
];

/// Joins alternative key sequences of one action.
pub const SEPARATOR: &str = " | ";

/// The longest key-binding text `Registry::set` accepts, in bytes; a stored override that is longer
/// is ignored. The bridge also refuses an action id or key text over it before copying it.
pub const MAX_KEYS_LEN: usize = 256;
/// The longest string value `setting_allowed` accepts, in UTF-8 bytes (`tablet.backup_dir` up to
/// Linux's `PATH_MAX` less its NUL); the bridge refuses a longer one before copying it.
pub const MAX_SETTING_BYTES: usize = 4095;
/// The longest `ui.language` value, in characters (Task E3's table).
const MAX_LANGUAGE_CHARS: usize = 35;
/// The longest `tablet.address` value, in characters (a DNS name).
const MAX_ADDRESS_LEN: usize = 253;

const MODIFIERS: [&str; 4] = ["Ctrl", "Alt", "Shift", "Meta"];
/// Qt portable key names whose inner capitals matter.
const NAMED: &[&str] = &[
    "PgUp",
    "PgDown",
    "Home",
    "End",
    "Del",
    "Ins",
    "Backspace",
    "Return",
    "Enter",
    "Esc",
    "Tab",
    "Space",
    "Left",
    "Right",
    "Up",
    "Down",
    "Print",
    "Pause",
];

/// The action with this id.
pub fn action(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// The index of the modifier `name` names, in any case.
fn modifier(name: &str) -> Option<usize> {
    MODIFIERS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(name.trim()))
}

/// `c` in upper case when that is one character (as Qt's `QChar::toUpper`), else `c`.
fn upper(c: char) -> char {
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// A key name in Qt's spelling: a named key as Qt writes it (`pgup` -> `PgUp`), anything else
/// with its first letter in upper case.
fn key_name(key: &str) -> String {
    if let Some(named) = NAMED.iter().find(|n| n.eq_ignore_ascii_case(key)) {
        return (*named).to_owned();
    }
    let mut chars = key.chars();
    let mut out = String::with_capacity(key.len());
    if let Some(first) = chars.next() {
        out.push(upper(first));
        out.push_str(chars.as_str());
    }
    out
}

/// One sequence: modifiers in canonical order, then the key; `None` when blank.
fn normalize_one(seq: &str) -> Option<String> {
    let seq = seq.trim();
    if seq.is_empty() {
        return None;
    }
    let mut mods = [false; 4];
    let mut rest = seq;
    let key = loop {
        let Some(pos) = rest.find('+') else {
            break rest;
        };
        let (head, tail) = rest.split_at(pos);
        if head.is_empty() {
            // "+" itself is the key ("Ctrl++" splits into "Ctrl", "+").
            break rest;
        }
        let Some(i) = modifier(head) else { break rest };
        mods[i] = true;
        rest = &tail[1..];
        if rest.is_empty() {
            break "+";
        }
    };
    let key = key.trim();
    // A modifier named last ("Shift", "alt+ctrl") is a modifier too, so it sorts like one.
    let key = match modifier(key) {
        Some(i) => {
            mods[i] = true;
            String::new()
        }
        None => key_name(key),
    };
    let mut out: Vec<&str> = MODIFIERS
        .iter()
        .zip(mods)
        .filter(|(_, on)| *on)
        .map(|(m, _)| *m)
        .collect();
    if !key.is_empty() {
        out.push(&key);
    }
    Some(out.join("+"))
}

/// `keys` with every alternative normalised (modifiers in the order `Ctrl+Alt+Shift+Meta`, key
/// names in Qt's spelling), joined by [`SEPARATOR`].
pub fn normalize(keys: &str) -> String {
    sequences(keys).join(SEPARATOR)
}

/// The alternatives of `keys`, each normalised; empty ones are dropped.
pub fn sequences(keys: &str) -> Vec<String> {
    keys.split('|').filter_map(normalize_one).collect()
}

/// Whether actions of scopes `a` and `b` can be triggered from the same place.
pub fn scopes_overlap(a: Scope, b: Scope) -> bool {
    use Scope::{Both, Document, Global, Library};
    match (a, b) {
        _ if a == b => true,
        (Global, _) | (_, Global) => true,
        (Both, Library | Document) | (Library | Document, Both) => true,
        _ => false,
    }
}

/// Whether a normalised sequence names a key besides its modifiers.
fn has_key(seq: &str) -> bool {
    !seq.split('+').all(|part| MODIFIERS.contains(&part))
}

/// Whether `keys` is a binding `a` can take: at most [`MAX_KEYS_LEN`] bytes; a hold action takes
/// exactly one modifier name (or nothing: unbound), any other action a key in every alternative.
fn binding_valid(a: &Action, keys: &str) -> bool {
    if keys.len() > MAX_KEYS_LEN {
        return false;
    }
    let seqs = sequences(keys);
    if a.hold {
        match seqs.as_slice() {
            [] => true,
            [one] => MODIFIERS.contains(&one.as_str()),
            _ => false,
        }
    } else {
        seqs.iter().all(|s| has_key(s))
    }
}

/// The shortcut table as the user has it: the defaults with the overrides stored in the settings.
pub struct Registry<'s> {
    settings: &'s dyn SettingsAccess,
}

impl<'s> Registry<'s> {
    /// A registry over `settings`.
    pub fn new(settings: &'s dyn SettingsAccess) -> Registry<'s> {
        Registry { settings }
    }

    /// The effective keys of `id`: the override, else the default (`""` = unbound or unknown). An
    /// override that `set` would refuse (one in a hand-edited settings file) is ignored.
    pub fn keys(&self, id: &str) -> String {
        let Some(a) = action(id) else {
            return String::new();
        };
        match self.settings.shortcut(a.id) {
            Some(stored) if binding_valid(a, &stored) => normalize(&stored),
            _ => normalize(a.default),
        }
    }

    /// The action that already uses one of `keys` where `id` applies, if any. Unbinding (`""`)
    /// never conflicts; nor does a binding longer than [`MAX_KEYS_LEN`], which `set` refuses.
    pub fn conflict(&self, id: &str, keys: &str) -> Option<&'static str> {
        let me = action(id)?;
        if keys.len() > MAX_KEYS_LEN {
            return None;
        }
        let mine = sequences(keys);
        if mine.is_empty() {
            return None;
        }
        ACTIONS
            .iter()
            .filter(|b| b.id != me.id && b.hold == me.hold && scopes_overlap(me.scope, b.scope))
            .find_map(|b| {
                let theirs = sequences(&self.keys(b.id));
                mine.iter().any(|s| theirs.contains(s)).then_some(b.id)
            })
    }

    /// Binds `keys` to `id` and returns the normalised keys, or refuses and stores nothing: the
    /// conflicting action's id, `id` itself for a binding that is not valid (see `keys`), `""` for
    /// an unknown action. A binding equal to the default removes the override.
    pub fn set(&self, id: &str, keys: &str) -> Result<String, &'static str> {
        let Some(a) = action(id) else { return Err("") };
        if !binding_valid(a, keys) {
            return Err(a.id);
        }
        if let Some(other) = self.conflict(a.id, keys) {
            return Err(other);
        }
        let normal = normalize(keys);
        let keep = (normal != normalize(a.default)).then_some(normal.as_str());
        self.settings.set_shortcut(a.id, keep);
        Ok(normal)
    }

    /// Restores every default binding in ONE settings write, so it is all or nothing: a full
    /// settings queue drops the whole reset, never half of it. Writes nothing (and so arms no
    /// save) when no override differs from its default; an override that `keys` ignores (one `set`
    /// would refuse) counts as one to remove.
    pub fn reset_all(&self) {
        let overridden = ACTIONS.iter().any(|a| {
            self.settings.shortcut(a.id).is_some_and(|stored| {
                !binding_valid(a, &stored) || normalize(&stored) != normalize(a.default)
            })
        });
        if overridden {
            self.settings.write(Box::new(|s| {
                for a in ACTIONS {
                    s.set_shortcut(a.id, None);
                }
            }));
        }
    }
}

/// A value `SettingsModel.set` was given, by its QML type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    /// A string.
    Str(String),
    /// A whole number.
    Int(i64),
    /// A boolean.
    Bool(bool),
}

/// Whether `SettingsModel.set` accepts `value` for `key` (the keys of Task E3's table; server
/// keys change only through `PairingController`). A value of another type is refused, never
/// converted.
pub fn setting_allowed(key: &str, value: &SettingValue) -> bool {
    match (key, value) {
        (_, SettingValue::Str(s)) => str_allowed(key, s),
        ("ui.reopen_windows" | "sync.at_startup", SettingValue::Bool(_)) => true,
        ("sync.interval_min", SettingValue::Int(m)) => matches!(m, 0 | 5 | 15),
        _ => false,
    }
}

/// `setting_allowed` for a string value.
fn str_allowed(key: &str, s: &str) -> bool {
    match key {
        "ui.theme" => matches!(s, "light" | "dark" | "system"),
        "ui.language" => {
            s.len() <= 4 * MAX_LANGUAGE_CHARS && s.chars().count() <= MAX_LANGUAGE_CHARS
        }
        // Empty (discover) or exactly what the tablet layer uses (Task E9's `valid_address`: an IP
        // address or a host name, never a port or `user@`), so an address the settings accept is
        // never silently dropped there; bounded before it is parsed.
        "tablet.address" => {
            s.len() <= MAX_ADDRESS_LEN && (s.is_empty() || crate::logic::device::valid_address(s))
        }
        "tablet.backup_dir" => {
            s.len() <= MAX_SETTING_BYTES
                && !s.contains('\0')
                && std::path::Path::new(s).is_absolute()
        }
        // `""` clears the choice: new notebooks then take the tablet's size (SET-03).
        "notebook.page_size" => matches!(s, "" | "rm2" | "rmpp" | "rmppm"),
        _ => false,
    }
}

/// What the Settings screen shows for the string setting `key` as the settings hold it: the
/// value when `set` would accept it, else `""` (shown as unset). A hand-edited settings.toml may
/// hold anything in the free-string keys; A14 already filters the keys with a domain.
pub fn shown_str<'a>(key: &str, stored: Option<&'a str>) -> &'a str {
    stored.filter(|s| str_allowed(key, s)).unwrap_or("")
}

/// `x` as a whole number when it is one (finite, no fraction, inside `i64`): QML may hand a
/// number to `SettingsModel.set` as a double.
pub fn whole_number(x: f64) -> Option<i64> {
    // 2^63: `i64::MIN` is exactly -LIMIT, and `i64::MAX` rounds up to LIMIT as an f64. Inside
    // [-LIMIT, LIMIT) a whole x converts to i64 exactly; outside it the (saturating) cast is dropped.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    (x.is_finite() && x.fract() == 0.0 && (-LIMIT..LIMIT).contains(&x)).then_some(x as i64)
}

/// Whether writing `value` to `key` would change nothing as the writer sees the settings: its own
/// last write of `key` that is not in the snapshot yet (`pending`), else what `settings` hold (a
/// key's spec default counts as held). A burst of the same write is thus enqueued once.
pub fn setting_unchanged(
    settings: &dyn SettingsAccess,
    pending: Option<&SettingValue>,
    key: &str,
    value: &SettingValue,
) -> bool {
    if let Some(pending) = pending {
        return pending == value;
    }
    match value {
        SettingValue::Str(s) => settings.get_str(key).as_deref() == Some(s.as_str()),
        SettingValue::Int(i) => settings.get_i64(key) == Some(*i),
        SettingValue::Bool(b) => settings.get_bool(key) == Some(*b),
    }
}

/// The sync engine's poll schedule for `sync.interval_min` (minutes; 0 = manual only) and
/// `sync.at_startup`.
pub fn poll_schedule(interval_min: i64, at_startup: bool) -> PollSchedule {
    let interval = u64::try_from(interval_min)
        .ok()
        .filter(|m| *m > 0)
        .map(|m| Duration::from_secs(m.saturating_mul(60)));
    PollSchedule {
        interval,
        at_startup,
    }
}

/// Tells a QObject when every settings write it made is in the settings snapshot, so that a
/// refresh from the snapshot never shows an older value between an optimistic write and the
/// settings actor applying it (`SettingsModel`, Task E3). [`track`](Self::track) wraps each
/// write; [`publish`](Self::publish) runs after every applied update, on the settings actor, once
/// the new snapshot is stored (its `on_change` listener); [`settled`](Self::settled) is read on
/// the GUI thread before the snapshot. Clones share the counts.
#[derive(Clone, Default)]
pub struct WriteTracker {
    counts: Arc<WriteCounts>,
}

#[derive(Default)]
struct WriteCounts {
    /// Writes handed out, less those dropped without running (a full settings queue, or a newer
    /// write of the same key took the place of one that still waited).
    issued: AtomicU64,
    /// Writes that ran.
    applied: AtomicU64,
    /// `applied` as of the last update whose snapshot is stored.
    published: AtomicU64,
    /// Writes dropped without running.
    dropped: AtomicU64,
}

/// Lives inside a tracked write: counts it as applied when it ran, and takes it back when the
/// write is dropped without running.
struct Landing {
    counts: Arc<WriteCounts>,
    ran: bool,
}

impl Drop for Landing {
    fn drop(&mut self) {
        if !self.ran {
            self.counts.issued.fetch_sub(1, Ordering::SeqCst);
            self.counts.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl WriteTracker {
    /// A tracker with no writes.
    pub fn new() -> WriteTracker {
        WriteTracker::default()
    }

    /// Wraps `f` for `SettingsAccess::write`: counted as issued now, as applied when it runs, and
    /// as never issued when it is dropped without running.
    pub fn track(
        &self,
        f: Box<dyn FnOnce(&mut Settings) + Send>,
    ) -> Box<dyn FnOnce(&mut Settings) + Send> {
        self.counts.issued.fetch_add(1, Ordering::SeqCst);
        let mut landing = Landing {
            counts: Arc::clone(&self.counts),
            ran: false,
        };
        Box::new(move |settings| {
            f(settings);
            landing.ran = true;
            landing.counts.applied.fetch_add(1, Ordering::SeqCst);
        })
    }

    /// Records that every write that has run is in the snapshot. Call it only where that holds:
    /// on the settings actor, after an update's snapshot is stored.
    pub fn publish(&self) {
        let applied = self.counts.applied.load(Ordering::SeqCst);
        self.counts.published.fetch_max(applied, Ordering::SeqCst);
    }

    /// Whether every tracked write that is still going to run has run and is in the snapshot.
    pub fn settled(&self) -> bool {
        self.counts.published.load(Ordering::SeqCst) >= self.counts.issued.load(Ordering::SeqCst)
    }

    /// How many tracked writes were dropped without running so far. The settings actor drops a
    /// write on its caller's thread when its queue is full, so comparing this before and after
    /// `SettingsAccess::write` tells the caller whether its write was enqueued. (It also counts a
    /// keyed write a newer one replaced; [`write_key`](Self::write_key) has its own answer.)
    pub fn dropped(&self) -> u64 {
        self.counts.dropped.load(Ordering::SeqCst)
    }

    /// Tracks `f` and writes it to `settings`; answers whether it was enqueued (`false` when the
    /// write was dropped unrun: the settings actor drops a write on its caller's thread, before
    /// `write` returns, when its queue is full). A caller acts on a write (records it as pending,
    /// tells the sync engine) only when it was enqueued.
    pub fn write(
        &self,
        settings: &dyn SettingsAccess,
        f: Box<dyn FnOnce(&mut Settings) + Send>,
    ) -> bool {
        let dropped = self.dropped();
        settings.write(self.track(f));
        self.dropped() == dropped
    }

    /// Tracks `f`, which sets `key` and nothing else, and writes it to `settings` as the newest
    /// write of `key` ([`SettingsAccess::write_key`]); answers whether it was taken. The older
    /// write it replaces, if one still waits, counts as dropped, not as this one's loss.
    pub fn write_key(
        &self,
        settings: &dyn SettingsAccess,
        key: &str,
        f: Box<dyn FnOnce(&mut Settings) + Send>,
    ) -> bool {
        settings.write_key(key, self.track(f), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::{MemorySettings, SettingsWrite};
    use std::sync::atomic::AtomicUsize;

    /// `MemorySettings` that counts `write` and `set_shortcut` calls and, with `drop_writes`, drops
    /// every write unrun, as the settings actor's full queue does.
    #[derive(Default)]
    struct Counting {
        inner: MemorySettings,
        writes: AtomicUsize,
        set_shortcuts: AtomicUsize,
        drop_writes: bool,
    }

    impl Counting {
        fn writes(&self) -> usize {
            self.writes.load(Ordering::SeqCst)
        }
        fn set_shortcuts(&self) -> usize {
            self.set_shortcuts.load(Ordering::SeqCst)
        }
    }

    impl SettingsAccess for Counting {
        fn get_str(&self, key: &str) -> Option<String> {
            self.inner.get_str(key)
        }
        fn get_bool(&self, key: &str) -> Option<bool> {
            self.inner.get_bool(key)
        }
        fn get_i64(&self, key: &str) -> Option<i64> {
            self.inner.get_i64(key)
        }
        fn set_str(&self, key: &str, value: &str) {
            self.inner.set_str(key, value);
        }
        fn set_bool(&self, key: &str, value: bool) {
            self.inner.set_bool(key, value);
        }
        fn set_i64(&self, key: &str, value: i64) {
            self.inner.set_i64(key, value);
        }
        fn shortcut(&self, action: &str) -> Option<String> {
            self.inner.shortcut(action)
        }
        fn set_shortcut(&self, action: &str, keys: Option<&str>) {
            self.set_shortcuts.fetch_add(1, Ordering::SeqCst);
            self.inner.set_shortcut(action, keys);
        }
        fn read(&self, f: &mut dyn FnMut(&Settings)) {
            self.inner.read(f);
        }
        fn write(&self, f: SettingsWrite) {
            self.writes.fetch_add(1, Ordering::SeqCst);
            if !self.drop_writes {
                self.inner.write(f);
            }
        }
        fn write_key(
            &self,
            key: &str,
            f: SettingsWrite,
            saved: Option<crate::logic::SavedFn>,
        ) -> bool {
            self.writes.fetch_add(1, Ordering::SeqCst);
            !self.drop_writes && self.inner.write_key(key, f, saved)
        }
    }

    #[test]
    fn reset_all_is_one_write_and_a_reset_that_changes_nothing_writes_nothing() {
        let s = Counting::default();
        let r = Registry::new(&s);
        r.reset_all();
        assert_eq!(
            s.writes(),
            0,
            "nothing overridden: no write, so no save is armed"
        );
        r.set("search-palette", "Ctrl+Shift+K").unwrap();
        r.set("find", "").unwrap();
        let per_binding = s.set_shortcuts();
        r.reset_all();
        assert_eq!(s.writes(), 1, "one write for all 52 bindings");
        assert_eq!(s.set_shortcuts(), per_binding, "no write per binding");
        assert_eq!(r.keys("search-palette"), "Ctrl+K");
        assert_eq!(r.keys("find"), "Ctrl+F");
        assert_eq!(s.shortcut("find"), None);
    }

    #[test]
    fn a_dropped_reset_leaves_every_binding_as_it_was() {
        let s = Counting {
            drop_writes: true,
            ..Counting::default()
        };
        let r = Registry::new(&s);
        r.set("search-palette", "Ctrl+Shift+K").unwrap();
        r.set("find", "").unwrap();
        r.reset_all();
        assert_eq!(s.writes(), 1);
        assert_eq!(r.keys("search-palette"), "Ctrl+Shift+K", "all or nothing");
        assert_eq!(r.keys("find"), "");
    }

    #[test]
    fn an_override_equal_to_the_default_needs_no_reset_but_an_ignored_one_does() {
        let s = Counting::default();
        s.inner.set_shortcut("search-palette", Some("ctrl+k"));
        Registry::new(&s).reset_all();
        assert_eq!(
            s.writes(),
            0,
            "the effective binding is the default already"
        );
        s.inner.set_shortcut("suspend-snap", Some("Ctrl+S"));
        Registry::new(&s).reset_all();
        assert_eq!(s.writes(), 1, "an override `keys` ignores is still removed");
        assert_eq!(s.shortcut("suspend-snap"), None);
        assert_eq!(
            s.shortcut("search-palette"),
            None,
            "the one write removes every override"
        );
    }

    #[test]
    fn every_spec_row_has_an_action_and_ids_are_unique() {
        assert_eq!(ACTIONS.len(), 52);
        let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ACTIONS.len());
        assert!(ids.iter().all(|id| {
            id.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        }));
        for id in [
            "find",
            "find-next",
            "redo",
            "toggle-focus",
            "rename",
            "suspend-snap",
            "tool-area-erase",
        ] {
            assert!(action(id).is_some(), "{id}");
        }
    }

    #[test]
    fn the_default_table_is_conflict_free() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        for a in ACTIONS {
            assert_eq!(
                r.conflict(a.id, a.default),
                None,
                "{} conflicts by default",
                a.id
            );
        }
    }

    #[test]
    fn import_and_italic_share_ctrl_i_because_their_scopes_differ() {
        assert!(!scopes_overlap(Scope::Library, Scope::Document));
        assert!(scopes_overlap(Scope::Both, Scope::Document));
        assert!(scopes_overlap(Scope::Global, Scope::Find));
        assert!(!scopes_overlap(Scope::Find, Scope::Document));
    }

    #[test]
    fn normalize_orders_modifiers_and_keeps_plus_as_a_key() {
        assert_eq!(normalize("shift+ctrl+e"), "Ctrl+Shift+E");
        assert_eq!(normalize("Ctrl++"), "Ctrl++");
        assert_eq!(normalize("meta+alt+pgup"), "Alt+Meta+PgUp");
        assert_eq!(normalize("ctrl+y |  ctrl+shift+z"), "Ctrl+Y | Ctrl+Shift+Z");
        assert_eq!(
            sequences("Del | | Backspace"),
            vec!["Del".to_owned(), "Backspace".to_owned()]
        );
    }

    #[test]
    fn a_conflicting_binding_is_refused_and_nothing_is_stored() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        assert_eq!(r.set("search-palette", "Ctrl+F"), Err("find"));
        assert_eq!(r.keys("search-palette"), "Ctrl+K");
        assert_eq!(s.shortcut("search-palette"), None);
    }

    #[test]
    fn a_free_binding_is_stored_normalised_and_reset_all_restores_defaults() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        assert_eq!(
            r.set("search-palette", "shift+ctrl+k"),
            Ok("Ctrl+Shift+K".to_owned())
        );
        assert_eq!(r.keys("search-palette"), "Ctrl+Shift+K");
        assert_eq!(
            r.set("find", ""),
            Ok(String::new()),
            "unbinding never conflicts"
        );
        assert_eq!(r.keys("find"), "");
        assert_eq!(
            r.set("search-palette", "Ctrl+F"),
            Ok("Ctrl+F".to_owned()),
            "free once find is unbound"
        );
        r.reset_all();
        assert_eq!(r.keys("find"), "Ctrl+F");
        assert_eq!(r.keys("search-palette"), "Ctrl+K");
    }

    #[test]
    fn hold_actions_take_one_modifier_and_only_meet_each_other() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        assert_eq!(
            r.set("suspend-snap", "Ctrl+S"),
            Err("suspend-snap"),
            "not a single modifier"
        );
        assert_eq!(r.set("suspend-snap", "Shift"), Ok("Shift".to_owned()));
        assert_eq!(r.conflict("tool-area-erase", "Shift+E"), None);
    }

    #[test]
    fn an_unknown_action_is_refused() {
        let s = MemorySettings::new();
        assert!(Registry::new(&s).set("does-not-exist", "Ctrl+Q").is_err());
    }

    #[test]
    fn settings_keys_are_validated() {
        assert!(setting_allowed(
            "ui.theme",
            &SettingValue::Str("dark".into())
        ));
        assert!(!setting_allowed(
            "ui.theme",
            &SettingValue::Str("blue".into())
        ));
        assert!(setting_allowed("sync.interval_min", &SettingValue::Int(15)));
        assert!(!setting_allowed("sync.interval_min", &SettingValue::Int(7)));
        assert!(setting_allowed(
            "tablet.address",
            &SettingValue::Str(String::new())
        ));
        assert!(!setting_allowed(
            "tablet.address",
            &SettingValue::Str("host; rm -rf".into())
        ));
        assert!(
            !setting_allowed("server.url", &SettingValue::Str("https://x".into())),
            "server keys change only through PairingController"
        );
        assert!(setting_allowed(
            "tablet.backup_dir",
            &SettingValue::Str("/srv/backups".into())
        ));
        assert!(!setting_allowed(
            "tablet.backup_dir",
            &SettingValue::Str("relative/dir".into())
        ));
    }
    // --- hardening (E3 step 2b): bounds, shape validity, stored-value checks, write tracking ---

    #[test]
    fn every_scope_has_its_qml_id() {
        let ids = [
            Scope::Library,
            Scope::Document,
            Scope::Global,
            Scope::Both,
            Scope::Find,
        ]
        .map(Scope::as_str);
        assert_eq!(ids, ["library", "document", "global", "both", "find"]);
    }

    #[test]
    fn a_modifier_named_last_is_a_modifier() {
        assert_eq!(normalize("SHIFT"), "Shift");
        assert_eq!(normalize("alt+ctrl"), "Ctrl+Alt");
        assert_eq!(
            normalize("ctrl+"),
            "Ctrl++",
            "a trailing plus is the plus key"
        );
        assert_eq!(normalize("f11"), "F11");
        assert_eq!(
            normalize("ß"),
            "ß",
            "a key whose upper case is two letters stays as it is"
        );
    }

    #[test]
    fn a_binding_without_a_key_or_too_long_is_not_valid() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        assert_eq!(r.set("undo", "Ctrl"), Err("undo"), "modifiers only");
        assert_eq!(
            r.set("undo", "Ctrl+Z | Shift"),
            Err("undo"),
            "one alternative without a key"
        );
        let long = "Ctrl+Z | ".repeat(40);
        assert!(long.len() > MAX_KEYS_LEN);
        assert_eq!(r.set("undo", &long), Err("undo"));
        assert_eq!(
            r.conflict("undo", &long),
            None,
            "an over-long binding is not looked at"
        );
        assert_eq!(r.set("suspend-snap", "Alt | Shift"), Err("suspend-snap"));
        assert_eq!(
            r.set("suspend-snap", ""),
            Ok(String::new()),
            "a hold action can be unbound"
        );
        assert_eq!(s.shortcut("undo"), None, "nothing was stored");
    }

    #[test]
    fn a_stored_override_set_would_refuse_is_ignored() {
        let s = MemorySettings::new();
        let r = Registry::new(&s);
        s.set_shortcut("suspend-snap", Some("Ctrl+S"));
        assert_eq!(r.keys("suspend-snap"), "Alt");
        s.set_shortcut("undo", Some("ctrl"));
        assert_eq!(r.keys("undo"), "Ctrl+Z");
        s.set_shortcut("undo", Some(&"x".repeat(MAX_KEYS_LEN + 1)));
        assert_eq!(r.keys("undo"), "Ctrl+Z");
        s.set_shortcut("undo", Some("ctrl+shift+u"));
        assert_eq!(
            r.keys("undo"),
            "Ctrl+Shift+U",
            "a valid override is normalised"
        );
        assert_eq!(r.keys("does-not-exist"), "");
    }

    #[test]
    fn values_keep_their_type_and_strings_are_bounded() {
        use SettingValue::{Bool, Int, Str};
        assert!(!setting_allowed("sync.interval_min", &Str("5".into())));
        assert!(!setting_allowed("sync.interval_min", &Bool(true)));
        assert!(setting_allowed("sync.interval_min", &Int(0)));
        assert!(!setting_allowed("ui.theme", &Int(1)));
        assert!(setting_allowed("ui.reopen_windows", &Bool(false)));
        assert!(!setting_allowed("ui.reopen_windows", &Str("false".into())));
        assert!(setting_allowed("sync.at_startup", &Bool(true)));
        assert!(!setting_allowed("sync.at_startup", &Int(1)));
        assert!(
            setting_allowed("ui.language", &Str("é".repeat(35))),
            "35 characters, 70 bytes"
        );
        assert!(!setting_allowed("ui.language", &Str("e".repeat(36))));
        assert!(setting_allowed("ui.language", &Str(String::new())));
        assert!(setting_allowed("tablet.address", &Str("a".repeat(253))));
        assert!(!setting_allowed("tablet.address", &Str("a".repeat(254))));
        assert!(
            setting_allowed("tablet.address", &Str("2001:db8::1".into())),
            "RFC 3849"
        );
        assert!(!setting_allowed(
            "tablet.address",
            &Str("192.0.2.7/24".into())
        ));
        // The tablet layer's rule (E9 `valid_address`): no port, no `user@`, no leading or
        // trailing dot or hyphen; a host name or an IP address.
        for refused in [
            "192.0.2.40:22",
            "tablet.",
            "-tablet",
            "user@tablet",
            "[2001:db8::1]",
        ] {
            assert!(
                !setting_allowed("tablet.address", &Str(refused.into())),
                "{refused}"
            );
        }
        for accepted in ["tablet.local", "remarkable", "192.0.2.40", "2001:db8::40"] {
            assert!(
                setting_allowed("tablet.address", &Str(accepted.into())),
                "{accepted}"
            );
        }
        let mut path = "/".to_owned();
        path.push_str(&"d".repeat(MAX_SETTING_BYTES - 1));
        assert!(setting_allowed("tablet.backup_dir", &Str(path.clone())));
        path.push('d');
        assert!(
            !setting_allowed("tablet.backup_dir", &Str(path)),
            "longer than PATH_MAX"
        );
        assert!(!setting_allowed(
            "tablet.backup_dir",
            &Str("/srv/a\0b".into())
        ));
        assert!(!setting_allowed("tablet.backup_dir", &Str(String::new())));
        for size in ["rm2", "rmpp", "rmppm"] {
            assert!(setting_allowed("notebook.page_size", &Str(size.into())));
        }
        assert!(!setting_allowed("notebook.page_size", &Str("a4".into())));
        assert!(
            setting_allowed("notebook.page_size", &Str(String::new())),
            "\"\" clears the choice (the tablet's size, SET-03)"
        );
        assert!(
            !setting_allowed("sync.paired", &Bool(true)),
            "not a SettingsModel key"
        );
    }

    #[test]
    fn only_whole_numbers_pass_from_a_double() {
        assert_eq!(whole_number(15.0), Some(15));
        assert_eq!(whole_number(-0.0), Some(0));
        assert_eq!(whole_number(4.6), None);
        assert_eq!(whole_number(f64::NAN), None);
        assert_eq!(whole_number(f64::INFINITY), None);
        assert_eq!(whole_number(9.3e18), None, "past i64::MAX");
        assert_eq!(whole_number(-9_223_372_036_854_775_808.0), Some(i64::MIN));
    }

    #[test]
    fn an_unchanged_value_is_recognised_with_its_default() {
        use SettingValue::{Bool, Int, Str};
        let s = MemorySettings::new();
        assert!(
            setting_unchanged(&s, None, "ui.theme", &Str("system".into())),
            "A14 default"
        );
        assert!(!setting_unchanged(
            &s,
            None,
            "ui.theme",
            &Str("dark".into())
        ));
        s.set_str("ui.theme", "dark");
        assert!(setting_unchanged(&s, None, "ui.theme", &Str("dark".into())));
        assert!(setting_unchanged(&s, None, "sync.interval_min", &Int(5)));
        assert!(setting_unchanged(&s, None, "sync.at_startup", &Bool(true)));
        assert!(
            !setting_unchanged(&s, None, "tablet.address", &Str(String::new())),
            "unset is not empty"
        );
    }

    // A value is compared with the object's own write that is not in the snapshot yet, so a burst
    // of the same write (QML's benchmark loop) enqueues it once instead of filling the actor's queue.
    #[test]
    fn a_pending_write_is_what_a_value_is_compared_with() {
        use SettingValue::Str;
        let s = MemorySettings::new();
        let light = Str("light".into());
        assert!(!setting_unchanged(&s, None, "ui.theme", &light));
        assert!(
            setting_unchanged(&s, Some(&light), "ui.theme", &light),
            "written already, not applied yet"
        );
        assert!(!setting_unchanged(
            &s,
            Some(&Str("dark".into())),
            "ui.theme",
            &light
        ));
        assert!(
            !setting_unchanged(&s, Some(&light), "ui.theme", &Str("system".into())),
            "the pending write wins over the snapshot's default"
        );
    }

    #[test]
    fn the_poll_schedule_follows_the_two_settings() {
        use std::time::Duration;
        assert_eq!(poll_schedule(0, true).interval, None, "manual only");
        let s = poll_schedule(5, false);
        assert_eq!(
            (s.interval, s.at_startup),
            (Some(Duration::from_secs(300)), false)
        );
        assert_eq!(
            poll_schedule(15, true).interval,
            Some(Duration::from_secs(900))
        );
        assert_eq!(poll_schedule(-5, true).interval, None);
        assert!(
            poll_schedule(i64::MAX, true).interval.is_some(),
            "no overflow"
        );
    }

    #[test]
    fn a_write_settles_once_it_ran_and_its_snapshot_was_published() {
        let t = WriteTracker::new();
        assert!(t.settled());
        let write = t.track(Box::new(|s| s.set_str("ui.theme", "dark")));
        assert!(!t.settled(), "handed out, not run");
        t.publish();
        assert!(
            !t.settled(),
            "a publish before the write ran settles nothing"
        );
        let mut settings = Settings::default();
        write(&mut settings);
        assert!(!t.settled(), "ran, but its snapshot is not stored yet");
        t.clone().publish();
        assert!(t.settled(), "a clone publishes for the same object");
        assert_eq!(settings.get_str("ui.theme").as_deref(), Some("dark"));
    }

    #[test]
    fn a_write_dropped_without_running_settles_at_once() {
        let t = WriteTracker::new();
        let first = t.track(Box::new(|s| s.set_bool("sync.at_startup", false)));
        let dropped = t.track(Box::new(|s| s.set_bool("ui.reopen_windows", false)));
        assert_eq!(t.dropped(), 0);
        drop(dropped);
        assert_eq!(
            t.dropped(),
            1,
            "counted, so a caller can tell its write never reached the queue"
        );
        assert!(!t.settled(), "the first write still waits");
        let s = MemorySettings::new();
        s.write(first);
        t.publish();
        assert!(t.settled());
        assert_eq!(t.dropped(), 1, "a write that ran is not counted as dropped");
        assert_eq!(s.get_bool("sync.at_startup"), Some(false));
        assert_eq!(
            s.get_bool("ui.reopen_windows"),
            Some(true),
            "the dropped write never ran"
        );
    }
    // `SettingsModel::set` records a value as pending, and hands it to the sync engine, only when
    // its write was enqueued (fix round 2: the decision moved here from the QObject).
    #[test]
    fn a_tracked_write_reports_whether_it_was_enqueued() {
        let t = WriteTracker::new();
        let s = MemorySettings::new();
        assert!(
            t.write(&s, Box::new(|v| v.set_str("ui.theme", "dark"))),
            "enqueued (MemorySettings applies at once)"
        );
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("dark"));
        assert_eq!(t.dropped(), 0);
        let full = Counting {
            drop_writes: true,
            ..Counting::default()
        };
        assert!(
            !t.write(&full, Box::new(|v| v.set_str("ui.theme", "light"))),
            "dropped by a full queue"
        );
        assert_eq!(t.dropped(), 1);
        assert_eq!(
            full.get_str("ui.theme").as_deref(),
            Some("system"),
            "nothing stored"
        );
        t.publish();
        assert!(t.settled(), "the dropped write does not hold the tracker");
    }

    #[test]
    fn a_tracked_keyed_write_reports_whether_it_was_taken() {
        let t = WriteTracker::new();
        let s = MemorySettings::new();
        let dark = || -> SettingsWrite { Box::new(|v| v.set_str("ui.theme", "dark")) };
        assert!(t.write_key(&s, "ui.theme", dark()));
        assert_eq!(s.get_str("ui.theme").as_deref(), Some("dark"));
        // A newer write took the place of one that still waited: dropped unrun, while this one was
        // taken. The answer is this write's own, whatever `dropped` counts meanwhile.
        let waiting = t.track(dark());
        drop(waiting);
        assert_eq!(t.dropped(), 1);
        t.publish();
        assert!(t.settled());
        let refusing = Counting {
            drop_writes: true,
            ..Counting::default()
        };
        assert!(!t.write_key(&refusing, "ui.theme", dark()));
        assert_eq!(refusing.get_str("ui.theme").as_deref(), Some("system"));
        assert!(t.settled(), "the refused write does not hold the tracker");
    }

    // The drain shows a free-string setting from the file only when `set` would accept it (fix
    // round 2: the decision moved here from the QObject).
    #[test]
    fn a_stored_string_is_shown_only_when_set_would_accept_it() {
        assert_eq!(shown_str("tablet.address", Some("192.0.2.7")), "192.0.2.7");
        assert_eq!(shown_str("tablet.address", Some("host; rm -rf")), "");
        assert_eq!(shown_str("tablet.address", None), "", "unset");
        assert_eq!(shown_str("ui.language", Some("de")), "de");
        assert_eq!(shown_str("ui.language", Some(&"x".repeat(36))), "");
        assert_eq!(
            shown_str("tablet.backup_dir", Some("/srv/backups")),
            "/srv/backups"
        );
        assert_eq!(shown_str("tablet.backup_dir", Some("relative/dir")), "");
        assert_eq!(shown_str("ui.theme", Some("dark")), "dark");
        assert_eq!(shown_str("ui.theme", Some("purple")), "");
        assert_eq!(
            shown_str("sync.interval_min", Some("5")),
            "",
            "not a string setting"
        );
    }
}
