// SPDX-License-Identifier: AGPL-3.0-or-later
//! The pure parts of a tablet backup: parsing what the tablet sends, checking paths, the space
//! rule, timestamps and folder names, and the text of `manifest.tsv` and `receipt.toml`.
//! Tablet output is hostile input (spec §12.1): nothing from it becomes a local path before
//! `checked_path` accepted it, and a refused line is never echoed.

use super::FileKind;
use crate::error::DeviceError;
use crate::ssh::TabletModel;

/// Longest tablet path accepted (bytes).
const PATH_MAX: usize = 4096;
/// Longest symlink target recorded (bytes).
const TARGET_MAX: usize = 4096;
/// First line of `manifest.tsv`.
pub(crate) const TSV_HEADER: &str =
    "# type\tmode\tsize\ttablet_sha256\tlocal_sha256\tpath\ttarget\n";
/// The tablet's document folder (spec §11.4), with the slash that ends it.
const DOCUMENTS: &str = "home/root/.local/share/remarkable/xochitl/";
/// The name the tablet software's search index starts with, directly in the document folder
/// (`rm-search-index.db` on a reMarkable 2, CA84; its SQLite journal files start the same way).
const SEARCH_INDEX: &str = "rm-search-index";
/// Where the tablet keeps its settings: the app's configuration folder and the system's.
const SETTINGS: [&str; 3] = ["home/root/.config", "etc", "usr/local"];

/// Why a listed file is not a verified copy (yet). The first three can be cured by hashing the
/// file on the tablet again and copying it again ([`Problem::retryable`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    /// When its turn came to be copied it was gone, could not be opened, or was no longer a
    /// regular file.
    Unreadable,
    /// It grew while it was copied: the copy stops one byte past the size `lstat` reported.
    Grew,
    /// The copy's SHA-256 differs from the tablet's.
    Changed,
    /// A retry pass's manifest no longer lists it once as a regular file: it was deleted or
    /// replaced, or could not be hashed.
    Unlisted,
    /// Its local name clashes with another file or folder of the backup.
    Clash,
}

impl Problem {
    /// Whether hashing the file on the tablet again and copying it again can cure it.
    pub(crate) fn retryable(self) -> bool {
        matches!(self, Problem::Unreadable | Problem::Grew | Problem::Changed)
    }

    /// Whether the tablet changed the file during the backup (every problem but a local name
    /// clash): the dialog names its kind.
    pub(crate) fn changed_on_tablet(self) -> bool {
        self != Problem::Clash
    }
}

/// The kind of tablet file `path` (relative to the tablet's `/`) is: the search index or another
/// file of the document folder, a settings file, or anything else.
pub(crate) fn kind_of(path: &str) -> FileKind {
    if let Some(name) = path.strip_prefix(DOCUMENTS) {
        return if !name.contains('/') && name.starts_with(SEARCH_INDEX) {
            FileKind::SearchIndex
        } else {
            FileKind::Documents
        };
    }
    let below = |folder: &str| {
        path.strip_prefix(folder)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if SETTINGS.iter().any(|folder| below(folder)) {
        FileKind::Settings
    } else {
        FileKind::Other
    }
}

/// One regular file listed by the tablet's manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileEntry {
    /// Path relative to the tablet's `/`, accepted by `checked_path`.
    pub(crate) path: String,
    /// SHA-256 computed on the tablet.
    pub(crate) tablet: [u8; 32],
    /// Permission bits seen by `lstat` at copy time.
    pub(crate) mode: u32,
    /// Bytes copied.
    pub(crate) size: u64,
    /// True once the whole file is on disk.
    pub(crate) copied: bool,
    /// SHA-256 of the local copy, read back from disk.
    pub(crate) local: Option<[u8; 32]>,
    /// Why it is not a verified copy (yet); `None` before its copy and once its copy matched.
    pub(crate) problem: Option<Problem>,
}

impl FileEntry {
    pub(crate) fn new(path: String, tablet: [u8; 32]) -> FileEntry {
        FileEntry {
            path,
            tablet,
            mode: 0,
            size: 0,
            copied: false,
            local: None,
            problem: None,
        }
    }
}

/// `receipt.toml`, written once when a backup finishes, verified or not.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReceiptFile {
    /// Receipt format version (1).
    pub(crate) format: u32,
    /// Model slug (`TabletModel::slug`).
    pub(crate) model: String,
    /// Software version the tablet reported (cleaned; may be empty).
    pub(crate) software: String,
    /// Start of the backup, RFC 3339 UTC.
    pub(crate) taken: String,
    /// The backup roots.
    pub(crate) roots: Vec<String>,
    /// Regular files copied.
    pub(crate) files: u64,
    /// Symbolic links recorded.
    pub(crate) links: u64,
    /// Bytes copied.
    pub(crate) bytes: u64,
    /// True only when every hash matched.
    pub(crate) verified: bool,
    /// Files copied a second time because they changed while they were copied (G46; 0 in a
    /// receipt written before there were retry passes).
    #[serde(default)]
    pub(crate) recopied: u64,
    /// What did not match or could not be backed up.
    pub(crate) mismatches: Vec<String>,
}

/// Refused lines recorded by number in each list; the rest are counted in one summary line, so a
/// hostile tablet cannot grow the mismatch list (and the receipt) with its output.
pub(crate) const REFUSED_LABELS: usize = 1000;

/// The label recorded for a refused line of the manifest or the link list.
pub(crate) fn refused(list: &str, number: usize) -> String {
    format!("{list} line {number}: refused")
}

/// Records refused lines of one list: the first `REFUSED_LABELS` by number, then a count.
struct Refusals {
    list: &'static str,
    count: usize,
}

impl Refusals {
    fn new(list: &'static str) -> Refusals {
        Refusals { list, count: 0 }
    }

    fn add(&mut self, number: usize, mismatches: &mut Vec<String>) {
        if self.count < REFUSED_LABELS {
            mismatches.push(refused(self.list, number));
        }
        self.count += 1;
    }

    fn finish(self, mismatches: &mut Vec<String>) {
        if let Some(more) = self
            .count
            .checked_sub(REFUSED_LABELS)
            .filter(|more| *more > 0)
        {
            mismatches.push(format!("{}: {more} more lines refused", self.list));
        }
    }
}

/// `raw` as a tablet path, when it is UTF-8, at most 4096 bytes, relative, made only of normal
/// components (no empty, `.` or `..`), free of control characters (a newline or CR included),
/// and equal to or below one of `roots`. Everything else is `None`. A backslash is an ordinary
/// byte of a Linux name (systemd escapes unit names with it, `\x2d`), so it is accepted.
pub(crate) fn checked_path<'a>(raw: &'a [u8], roots: &[&str]) -> Option<&'a str> {
    let path = std::str::from_utf8(raw).ok()?;
    let plain = !path.is_empty()
        && path.len() <= PATH_MAX
        && !path.starts_with('/')
        && path.chars().all(|c| !c.is_control())
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    let inside = roots.iter().any(|root| {
        path.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    });
    (plain && inside).then_some(path)
}

/// Parses `sha256sum` output (`<64 lowercase hex><two spaces><path>` per line) into entries
/// sorted by path. Refused lines and duplicate paths are added to `mismatches`.
pub(crate) fn parse_manifest(
    text: &[u8],
    roots: &[&str],
    mismatches: &mut Vec<String>,
) -> Vec<FileEntry> {
    let mut entries = Vec::new();
    let mut refusals = Refusals::new("manifest");
    for (index, line) in text.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        match manifest_line(line, roots) {
            Some((tablet, path)) => entries.push(FileEntry::new(path, tablet)),
            None => refusals.add(index + 1, mismatches),
        }
    }
    refusals.finish(mismatches);
    // Stable sort: among equal paths the first line stays first, and dedup keeps it.
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    // Equal paths are next to each other, so each duplicated path is recorded once, and only
    // its first repeat costs a clone (a hostile manifest repeating one path millions of times
    // adds one string, not millions).
    let mut duplicates: Vec<String> = Vec::new();
    entries.dedup_by(|later, earlier| {
        let same = later.path == earlier.path;
        if same && duplicates.last() != Some(&earlier.path) {
            duplicates.push(earlier.path.clone());
        }
        same
    });
    mismatches.extend(duplicates);
    entries
}

/// One `sha256sum` line: 64 lowercase hex digits, two spaces, an accepted path. A line that
/// starts with a backslash is GNU coreutils' escaped form, whose name is unescaped
/// (`gnu_unescape`) before it is checked; BusyBox prints names raw, and a raw line starts with
/// the hash, so the two cannot be confused. A newline or CR in a name is refused either way.
fn manifest_line(line: &[u8], roots: &[&str]) -> Option<([u8; 32], String)> {
    let (escaped, line) = match line.strip_prefix(b"\\") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let digits = line.get(..64)?;
    if line.get(64..66)? != b"  ".as_slice()
        || !digits
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let name = line.get(66..)?;
    let path = if escaped {
        checked_path(&gnu_unescape(name)?, roots)?.to_owned()
    } else {
        checked_path(name, roots)?.to_owned()
    };
    let mut hash = [0u8; 32];
    hex::decode_to_slice(digits, &mut hash).ok()?;
    Some((hash, path))
}

/// A name as GNU coreutils escapes it: `\\` is a backslash, `\n` a newline, `\r` a carriage
/// return. Any other escape, or a backslash at the end, is not GNU output: `None`.
fn gnu_unescape(name: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(name.len());
    let mut bytes = name.iter();
    while let Some(&byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        out.push(match bytes.next()? {
            b'\\' => b'\\',
            b'n' => b'\n',
            b'r' => b'\r',
            _ => return None,
        });
    }
    Some(out)
}

/// The tablet's hashes of `wanted` (sorted, distinct paths) in a manifest that `sha256sum` printed
/// again (a retry pass), in the order of `wanted`: `Some` for a path listed exactly once, `None`
/// for one not listed or listed more than once. Only the lines of wanted paths count; any other
/// line, refused or not, is skipped (the first manifest already recorded what it refused).
pub(crate) fn pick_hashes(text: &[u8], roots: &[&str], wanted: &[&str]) -> Vec<Option<[u8; 32]>> {
    let mut found: Vec<(u32, Option<[u8; 32]>)> = vec![(0, None); wanted.len()];
    for line in text.split(|b| *b == b'\n') {
        let Some((hash, path)) = manifest_line(line, roots) else {
            continue;
        };
        if let Ok(at) = wanted.binary_search(&path.as_str())
            && let Some((count, slot)) = found.get_mut(at)
        {
            *count = count.saturating_add(1);
            *slot = Some(hash);
        }
    }
    found
        .into_iter()
        .map(|(count, hash)| hash.filter(|_| count == 1))
        .collect()
}

/// Parses the symlink list (one path per line) into sorted, distinct, checked paths.
pub(crate) fn parse_link_list(
    raw: &[u8],
    roots: &[&str],
    mismatches: &mut Vec<String>,
) -> Vec<String> {
    let mut links = Vec::new();
    let mut refusals = Refusals::new("link list");
    for (index, line) in raw.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        match checked_path(line, roots) {
            Some(path) => links.push(path.to_owned()),
            None => refusals.add(index + 1, mismatches),
        }
    }
    refusals.finish(mismatches);
    links.sort();
    links.dedup();
    links
}

/// Sums `du -sk` output (`<KiB><tab or space><root>` per line) into bytes. Every line must name
/// one of `roots`.
pub(crate) fn parse_size_report(raw: &[u8], roots: &[&str]) -> Result<u64, DeviceError> {
    let text =
        std::str::from_utf8(raw).map_err(|_| DeviceError::invalid("size report is not text"))?;
    let mut kib: u64 = 0;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let (count, root) = line
            .split_once(['\t', ' '])
            .ok_or_else(|| DeviceError::invalid("size report line names no root"))?;
        if !roots.contains(&root.trim()) {
            return Err(DeviceError::invalid("size report names an unknown root"));
        }
        if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DeviceError::invalid("size report count is not a number"));
        }
        let count: u64 = count
            .parse()
            .map_err(|_| DeviceError::invalid("size report count is not a number"))?;
        kib = kib.saturating_add(count);
    }
    Ok(kib.saturating_mul(1024))
}

/// The free-space pre-check of spec §11.4: `have` ≥ 1.2 × `estimate`, rounded up.
pub(crate) fn check_space(estimate: u64, have: u64) -> Result<(), DeviceError> {
    // 1.2 × estimate = estimate + estimate / 5, rounded up; saturating, so a huge report can
    // only ever ask for more space, never for less.
    let need = estimate.saturating_add(estimate.div_ceil(5));
    if have >= need {
        Ok(())
    } else {
        Err(DeviceError::NoSpace { need, have })
    }
}

/// The folder stamp `YYYYMMDD-HHMMSS` and the RFC 3339 form of `unix_secs`, both UTC.
pub(crate) fn stamps(unix_secs: i64) -> Option<(String, String)> {
    let t = time::OffsetDateTime::from_unix_timestamp(unix_secs).ok()?;
    let (y, mo, d) = (t.year(), u8::from(t.month()), t.day());
    let (h, mi, s) = (t.hour(), t.minute(), t.second());
    Some((
        format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}"),
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z"),
    ))
}

/// The model slug and the RFC 3339 time of a backup folder named
/// `<slug>-<YYYYMMDD-HHMMSS>` or `<slug>-<YYYYMMDD-HHMMSS>-<1-3 digits>`; `None` for anything else,
/// a stamp that is not a real UTC date and time included.
pub(crate) fn parse_dir_name(name: &str) -> Option<(String, String)> {
    let (base, _) = split_copy(name);
    // `base` is `<slug>-YYYYMMDD-HHMMSS`: the stamp is the last 15 bytes, after a '-'.
    let split = base.len().checked_sub(16)?;
    if base.as_bytes().get(split) != Some(&b'-') {
        return None;
    }
    let (slug, stamp) = (base.get(..split)?, base.get(split + 1..)?);
    let known = [
        TabletModel::Rm1,
        TabletModel::Rm2,
        TabletModel::PaperPro,
        TabletModel::PaperProMove,
        TabletModel::Unknown(String::new()),
    ];
    if !known.iter().any(|model| model.slug() == slug) || stamp.as_bytes().get(8) != Some(&b'-') {
        return None;
    }
    let digits = |from: usize, to: usize| {
        stamp
            .get(from..to)
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
    };
    let (y, mo, d) = (digits(0, 4)?, digits(4, 6)?, digits(6, 8)?);
    let (h, mi, s) = (digits(9, 11)?, digits(11, 13)?, digits(13, 15)?);
    // Only a real date and time: Paperline never names a folder after anything else.
    let month = time::Month::try_from(mo.parse::<u8>().ok()?).ok()?;
    time::Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()?;
    time::Time::from_hms(h.parse().ok()?, mi.parse().ok()?, s.parse().ok()?).ok()?;
    Some((slug.to_owned(), format!("{y}-{mo}-{d}T{h}:{mi}:{s}Z")))
}

/// `name` without its copy suffix (`-n`, 1-3 digits) and the copy number (1 when there is none).
fn split_copy(name: &str) -> (&str, u32) {
    match name.rsplit_once('-') {
        Some((head, n)) if (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()) => {
            (head, n.parse().unwrap_or(1))
        }
        _ => (name, 1),
    }
}

/// The copy number of a backup folder name: `n` for a `-n` suffix of 1-3 digits, else 1.
pub(crate) fn copy_number(name: &str) -> u32 {
    split_copy(name).1
}

/// The receipt as written to disk.
pub(crate) fn receipt_text(receipt: &ReceiptFile) -> Result<String, DeviceError> {
    let body = toml::to_string(receipt)
        .map_err(|_| DeviceError::invalid("receipt could not be encoded"))?;
    Ok(format!(
        "# Paperline tablet backup receipt (spec §11.4). Written once, never changed.\n{body}"
    ))
}

/// A receipt read back, or `None` when the text is not a receipt.
pub(crate) fn parse_receipt(text: &str) -> Option<ReceiptFile> {
    toml::from_str(text).ok()
}

/// One `manifest.tsv` row for a regular file: type, mode, size, tablet hash, local hash, path.
pub(crate) fn file_row(entry: &FileEntry) -> String {
    let local = entry.local.map_or_else(|| "-".to_owned(), hex::encode);
    format!(
        "f\t{:04o}\t{}\t{}\t{local}\t{}\n",
        entry.mode,
        entry.size,
        hex::encode(entry.tablet),
        entry.path
    )
}

/// One `manifest.tsv` row for a symbolic link, with its target.
pub(crate) fn link_row(path: &str, target: &str) -> String {
    format!("l\t0777\t0\t-\t-\t{path}\t{}\n", recorded_target(target))
}

/// The link target as recorded: the text when it is printable and short, else `?`.
fn recorded_target(target: &str) -> &str {
    if !target.is_empty() && target.len() <= TARGET_MAX && target.chars().all(|c| !c.is_control()) {
        target
    } else {
        "?"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOTS: &[&str] = &["home/root", "etc", "usr/local"];
    const HASH: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn checked_path_accepts_plain_paths_inside_a_root() {
        for path in [
            "etc",
            "etc/hosts",
            "home/root/.config/remarkable/xochitl.conf",
            "usr/local/share/ca-certificates/ca.crt",
            "home/root/Ünïcode name.pdf",
            "etc/a b/c",
            "home/root/a\\b",
            "etc/systemd/system/multi-user.target.wants/dev-x\\x2dy.service",
        ] {
            assert_eq!(checked_path(path.as_bytes(), ROOTS), Some(path), "{path}");
        }
    }

    #[test]
    fn checked_path_refuses_hostile_paths() {
        for path in [
            "",
            "/etc/hosts",
            "../etc/hosts",
            "etc/../../x",
            "etc/./hosts",
            "etc//hosts",
            "etc/",
            "etcetera/x",
            "home/rooted",
            "opt/x",
            "home/root/a\tb",
            "home/root/a\nb",
            "home/root/a\rb",
            "home/root/bell\u{7}",
            "home/root/\u{9b}x",
        ] {
            assert_eq!(checked_path(path.as_bytes(), ROOTS), None, "{path:?}");
        }
        assert_eq!(checked_path(b"etc/\xff", ROOTS), None, "not UTF-8");
        let long = format!("etc/{}", "a".repeat(PATH_MAX));
        assert_eq!(checked_path(long.as_bytes(), ROOTS), None, "too long");
    }

    #[test]
    fn manifest_lines_parse_and_bad_lines_are_refused_by_number() {
        let text = format!(
            "{HASH}  etc/hosts\n{HASH} etc/one-space\n{}  etc/upper\n{HASH}  ../escape\nshort\n\n{HASH}  home/root/a\n",
            HASH.to_uppercase()
        );
        let mut mismatches = Vec::new();
        let entries = parse_manifest(text.as_bytes(), ROOTS, &mut mismatches);
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["etc/hosts", "home/root/a"]);
        assert_eq!(hex::encode(entries[0].tablet), HASH);
        assert!(entries.iter().all(|e| !e.copied && e.local.is_none()));
        assert_eq!(
            mismatches,
            [
                "manifest line 2: refused",
                "manifest line 3: refused",
                "manifest line 4: refused",
                "manifest line 5: refused",
            ]
        );
    }

    /// sha256sum output comes in two flavours. BusyBox prints every name raw. GNU coreutils
    /// escapes a name holding a backslash, newline or CR (`\\`, `\n`, `\r`) and starts that line
    /// with a backslash. A hash never starts with a backslash, so the flavour is per line and
    /// unambiguous; a name with a newline or CR stays refused either way.
    #[test]
    fn both_sha256sum_flavours_parse_backslash_names() {
        let text = format!(
            "{HASH}  etc/raw\\x2dname\n\\{HASH}  etc/gnu\\\\x2dname\n\\{HASH}  etc/plain-gnu\n{HASH}  etc/raw-slash\\\n"
        );
        let mut mismatches = Vec::new();
        let entries = parse_manifest(text.as_bytes(), ROOTS, &mut mismatches);
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "etc/gnu\\x2dname",
                "etc/plain-gnu",
                "etc/raw-slash\\",
                "etc/raw\\x2dname"
            ]
        );
        assert!(mismatches.is_empty(), "{mismatches:?}");
        assert!(entries.iter().all(|e| hex::encode(e.tablet) == HASH));
    }

    #[test]
    fn gnu_escapes_that_are_not_a_plain_name_are_refused() {
        for line in [
            format!("\\{HASH}  etc/new\\nline"),
            format!("\\{HASH}  etc/carriage\\rreturn"),
            format!("\\{HASH}  etc/tab\\tescape"),
            format!("\\{HASH}  etc/trailing\\"),
            format!("\\{}  etc/upper", HASH.to_uppercase()),
            format!("\\\\{HASH}  etc/two-backslashes"),
            format!("{HASH}  etc/raw\rcr"),
        ] {
            let mut mismatches = Vec::new();
            let entries = parse_manifest(line.as_bytes(), ROOTS, &mut mismatches);
            assert!(entries.is_empty(), "{line:?} gave {entries:?}");
            assert_eq!(mismatches, ["manifest line 1: refused"], "{line:?}");
        }
        // The same file in both flavours is one path, so the second line is a duplicate.
        let both = format!("{HASH}  etc/a\\b\n\\{HASH}  etc/a\\\\b\n");
        let mut mismatches = Vec::new();
        assert_eq!(
            parse_manifest(both.as_bytes(), ROOTS, &mut mismatches).len(),
            1
        );
        assert_eq!(mismatches, ["etc/a\\b"]);
    }

    #[test]
    fn duplicate_paths_are_reported_once_and_the_first_is_kept() {
        let other = "f".repeat(64);
        let text = format!("{HASH}  etc/hosts\n{other}  etc/hosts\n{other}  etc/hosts\n");
        let mut mismatches = Vec::new();
        let entries = parse_manifest(text.as_bytes(), ROOTS, &mut mismatches);
        assert_eq!(entries.len(), 1);
        assert_eq!(hex::encode(entries[0].tablet), HASH);
        assert_eq!(mismatches, ["etc/hosts"]);
    }

    /// A hostile tablet cannot grow the mismatch list with refused lines: past the cap they are
    /// counted in one summary line per list.
    #[test]
    fn refused_lines_are_labelled_up_to_the_cap_then_counted() {
        let junk = "x\n".repeat(REFUSED_LABELS + 5);
        let mut mismatches = Vec::new();
        let entries = parse_manifest(
            format!("{junk}{HASH}  etc/hosts\n").as_bytes(),
            ROOTS,
            &mut mismatches,
        );
        assert_eq!(
            entries.len(),
            1,
            "a genuine line after the junk is still read"
        );
        assert_eq!(mismatches.len(), REFUSED_LABELS + 1);
        assert_eq!(
            mismatches.first().map(String::as_str),
            Some("manifest line 1: refused")
        );
        assert_eq!(
            mismatches.last().map(String::as_str),
            Some("manifest: 5 more lines refused")
        );
        let mut mismatches = Vec::new();
        assert!(
            parse_link_list(junk.replace('x', "/x").as_bytes(), ROOTS, &mut mismatches).is_empty()
        );
        assert_eq!(mismatches.len(), REFUSED_LABELS + 1);
        assert_eq!(
            mismatches.last().map(String::as_str),
            Some("link list: 5 more lines refused")
        );
        let mut mismatches = Vec::new();
        parse_manifest(
            "x\n".repeat(REFUSED_LABELS).as_bytes(),
            ROOTS,
            &mut mismatches,
        );
        assert_eq!(
            mismatches.len(),
            REFUSED_LABELS,
            "no summary line when nothing is left out"
        );
    }

    #[test]
    fn link_lists_are_one_path_per_line_and_checked() {
        let mut mismatches = Vec::new();
        let links = parse_link_list(b"etc/b\netc/a\n/etc/abs\netc/a\n", ROOTS, &mut mismatches);
        assert_eq!(links, ["etc/a", "etc/b"]);
        assert_eq!(mismatches, ["link list line 3: refused"]);
    }

    #[test]
    fn size_reports_sum_kib_into_bytes() {
        assert_eq!(
            parse_size_report(b"612345\thome/root\n7000\tetc\n", ROOTS).unwrap(),
            (612_345 + 7_000) * 1024
        );
        assert_eq!(parse_size_report(b"12 etc\n", ROOTS).unwrap(), 12 * 1024);
        assert_eq!(parse_size_report(b"", ROOTS).unwrap(), 0);
    }

    #[test]
    fn size_reports_that_are_not_about_the_roots_are_refused() {
        for bad in ["12\topt\n", "x\tetc\n", "12\n", "-1\tetc\n"] {
            match parse_size_report(bad.as_bytes(), ROOTS) {
                Err(DeviceError::Io(e)) => {
                    assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{bad:?}")
                }
                other => panic!("{bad:?}: expected InvalidData, got {other:?}"),
            }
        }
        assert!(
            parse_size_report(b"12\t\xff\n", ROOTS).is_err(),
            "not UTF-8"
        );
    }

    #[test]
    fn the_space_check_needs_one_point_two_times_the_estimate() {
        assert!(check_space(1000, 1200).is_ok());
        assert!(matches!(
            check_space(1000, 1199),
            Err(DeviceError::NoSpace {
                need: 1200,
                have: 1199
            })
        ));
        assert!(matches!(
            check_space(1, 1),
            Err(DeviceError::NoSpace { need: 2, have: 1 })
        ));
        assert!(check_space(0, 0).is_ok());
        assert!(matches!(
            check_space(u64::MAX, u64::MAX - 1),
            Err(DeviceError::NoSpace { need: u64::MAX, .. })
        ));
    }

    #[test]
    fn stamps_are_utc() {
        assert_eq!(
            stamps(1_700_000_000),
            Some((
                "20231114-221320".to_owned(),
                "2023-11-14T22:13:20Z".to_owned()
            ))
        );
        assert_eq!(
            stamps(0),
            Some((
                "19700101-000000".to_owned(),
                "1970-01-01T00:00:00Z".to_owned()
            ))
        );
    }

    #[test]
    fn copy_numbers_come_from_the_suffix() {
        assert_eq!(copy_number("rm2-20231114-221320"), 1);
        assert_eq!(copy_number("rm2-20231114-221320-2"), 2);
        assert_eq!(copy_number("rm2-20231114-221320-10"), 10);
        assert_eq!(copy_number("paper-pro-move-20231114-221320-999"), 999);
    }

    #[test]
    fn backup_folder_names_parse() {
        let at = "2023-11-14T22:13:20Z".to_owned();
        assert_eq!(
            parse_dir_name("rm2-20231114-221320"),
            Some(("rm2".to_owned(), at.clone()))
        );
        assert_eq!(
            parse_dir_name("paper-pro-move-20231114-221320-12"),
            Some(("paper-pro-move".to_owned(), at.clone()))
        );
        assert_eq!(
            parse_dir_name("unknown-20231114-221320-2"),
            Some(("unknown".to_owned(), at))
        );
    }

    #[test]
    fn other_folder_names_are_ignored() {
        for name in [
            "photos",
            "rm2",
            "rm2-2023111-221320",
            "rm2-20231114-22132x",
            "rm3-20231114-221320",
            "rm2-20231114-221320-1234",
            "rm2-20231114-221320-x",
            "rm2_20231114-221320",
            "-20231114-221320",
            "rm2-20231399-221320",
            "rm2-20230230-221320",
            "rm2-20231114-246000",
            "rm2-20231114-225960",
        ] {
            assert_eq!(parse_dir_name(name), None, "{name}");
        }
    }

    #[test]
    fn receipts_round_trip_through_toml() {
        let receipt = ReceiptFile {
            format: 1,
            model: "rm2".to_owned(),
            software: "3.29 \"quoted\" \\ text".to_owned(),
            taken: "2023-11-14T22:13:20Z".to_owned(),
            roots: vec!["home/root".to_owned(), "etc".to_owned()],
            files: 3,
            links: 1,
            bytes: 4096,
            verified: false,
            recopied: 2,
            mismatches: vec![
                "manifest line 2: refused".to_owned(),
                "etc/hosts".to_owned(),
            ],
        };
        let text = receipt_text(&receipt).unwrap();
        assert!(text.contains("recopied = 2"), "{text}");
        assert!(
            text.starts_with("# Paperline tablet backup receipt"),
            "{text}"
        );
        assert!(text.contains("verified = false"), "{text}");
        assert_eq!(parse_receipt(&text), Some(receipt.clone()));
        assert_eq!(parse_receipt("not toml ["), None);
        // A receipt written before retry passes existed has no count: it reads as 0.
        let older = text.replace("recopied = 2\n", "");
        assert_ne!(older, text);
        assert_eq!(
            parse_receipt(&older).map(|r| r.recopied),
            Some(0),
            "{older}"
        );
    }

    /// The tablet's own paths, as the first real backup listed them (shapes only, synthetic
    /// ids): the search index and its journals, the document folder's files at any depth, the
    /// settings folders, and the rest.
    #[test]
    fn tablet_paths_have_their_kind() {
        let docs = "home/root/.local/share/remarkable/xochitl";
        let id = "00000000-0000-4000-8000-000000000000";
        for (path, kind) in [
            (format!("{docs}/rm-search-index.db"), FileKind::SearchIndex),
            (
                format!("{docs}/rm-search-index.db-wal"),
                FileKind::SearchIndex,
            ),
            (format!("{docs}/{id}.metadata"), FileKind::Documents),
            (format!("{docs}/{id}/{id}.rm"), FileKind::Documents),
            (
                format!("{docs}/{id}.thumbnails/{id}.png"),
                FileKind::Documents,
            ),
            (
                format!("{docs}/{id}/rm-search-index.db"),
                FileKind::Documents,
            ),
            (format!("{docs}/.tree"), FileKind::Documents),
            (
                "home/root/.config/remarkable/xochitl.conf".to_owned(),
                FileKind::Settings,
            ),
            ("etc/hosts".to_owned(), FileKind::Settings),
            ("etc".to_owned(), FileKind::Settings),
            (
                "usr/local/share/ca-certificates/ca.crt".to_owned(),
                FileKind::Settings,
            ),
            (
                "home/root/.memfault/device_config.json".to_owned(),
                FileKind::Other,
            ),
            (
                "home/root/.cache/remarkable/x.qmlc".to_owned(),
                FileKind::Other,
            ),
            ("home/root/.configuration".to_owned(), FileKind::Other),
            ("etcetera/x".to_owned(), FileKind::Other),
            (
                "home/root/.local/share/remarkable/xochitl".to_owned(),
                FileKind::Other,
            ),
        ] {
            assert_eq!(kind_of(&path), kind, "{path}");
        }
    }

    /// Only a file the tablet changed counts as changed; only what hashing again and copying
    /// again can cure is retried.
    #[test]
    fn problems_say_whether_a_retry_can_cure_them() {
        let retryable = [Problem::Unreadable, Problem::Grew, Problem::Changed];
        for problem in retryable {
            assert!(
                problem.retryable() && problem.changed_on_tablet(),
                "{problem:?}"
            );
        }
        assert!(!Problem::Unlisted.retryable() && Problem::Unlisted.changed_on_tablet());
        assert!(!Problem::Clash.retryable() && !Problem::Clash.changed_on_tablet());
    }

    /// A retry pass reads only the wanted paths' hashes from the new manifest: in both
    /// sha256sum flavours, `None` for a path not listed or listed twice, every other line
    /// skipped (refused ones included).
    #[test]
    fn a_new_manifest_gives_the_hashes_of_the_wanted_paths_only() {
        let other = "f".repeat(64);
        let text = format!(
            "{HASH}  etc/a\nnot a line\n{other}  etc/b\n\\{HASH}  etc/back\\\\slash\n{HASH}  etc/twice\n{other}  etc/twice\n{HASH}  ../escape\n{HASH}  etc/unwanted\n"
        );
        let wanted = ["etc/a", "etc/b", "etc/back\\slash", "etc/gone", "etc/twice"];
        let mut sorted = wanted;
        sorted.sort_unstable();
        assert_eq!(sorted, wanted, "the test's list is sorted");
        let hash = |text: &str| {
            let mut out = [0u8; 32];
            hex::decode_to_slice(text, &mut out).unwrap();
            out
        };
        assert_eq!(
            pick_hashes(text.as_bytes(), ROOTS, &wanted),
            vec![
                Some(hash(HASH)),
                Some(hash(&other)),
                Some(hash(HASH)),
                None,
                None
            ]
        );
        assert_eq!(pick_hashes(b"", ROOTS, &wanted), vec![None; 5]);
        assert!(pick_hashes(text.as_bytes(), ROOTS, &[]).is_empty());
    }

    #[test]
    fn link_targets_are_recorded_only_when_printable() {
        assert_eq!(
            recorded_target("../rmfakecloud-proxy.service"),
            "../rmfakecloud-proxy.service"
        );
        for bad in ["a\tb", "a\nb", ""] {
            assert_eq!(recorded_target(bad), "?", "{bad:?}");
        }
        assert_eq!(recorded_target(&"x".repeat(TARGET_MAX + 1)), "?");
    }

    #[test]
    fn manifest_rows_are_tab_separated() {
        let mut entry = FileEntry::new("etc/hosts".to_owned(), [0xab; 32]);
        entry.mode = 0o644;
        entry.size = 12;
        entry.copied = true;
        entry.local = Some([0xab; 32]);
        let hash = "ab".repeat(32);
        assert_eq!(
            file_row(&entry),
            format!("f\t0644\t12\t{hash}\t{hash}\tetc/hosts\n")
        );
        let missing = FileEntry::new("etc/gone".to_owned(), [0xab; 32]);
        assert_eq!(
            file_row(&missing),
            format!("f\t0000\t0\t{hash}\t-\tetc/gone\n")
        );
        assert_eq!(link_row("etc/l", "../x"), "l\t0777\t0\t-\t-\tetc/l\t../x\n");
        assert_eq!(link_row("etc/l", "a\nb"), "l\t0777\t0\t-\t-\tetc/l\t?\n");
    }
}
