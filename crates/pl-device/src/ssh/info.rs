// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet model and software version (spec §11.6), read with fixed `cat` templates from the
//! device files (paths confirmed on a reMarkable 2, research note R6); the default page size for
//! new notebooks (SET-03); and the copy cached in the settings file.

use pl_store::settings::Settings;

use super::SshSession;
use super::templates::Template;
use crate::error::DeviceError;

/// Output caps (phase D Global Constraints).
const MODEL_CAP: usize = 256;
const VERSION_CAP: usize = 256;
const OS_RELEASE_CAP: usize = 16 * 1024;
/// Longest model or version string kept.
const FIELD_MAX: usize = 64;
/// Settings keys of the cached information.
const KEY_MODEL: &str = "tablet.model";
const KEY_SOFTWARE: &str = "tablet.software";
const KEY_READ_MS: &str = "tablet.info_read_ms";
/// Prefix of the cached form of `TabletModel::Unknown`.
const UNKNOWN_PREFIX: &str = "unknown:";

/// What the tablet says about itself, and when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabletInfo {
    /// The device model.
    pub model: TabletModel,
    /// The software version string.
    pub software: String,
    /// When this was read, in milliseconds since the Unix epoch.
    pub read_ms: i64,
}

/// reMarkable tablet models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabletModel {
    /// reMarkable 1.
    Rm1,
    /// reMarkable 2.
    Rm2,
    /// reMarkable Paper Pro.
    PaperPro,
    /// reMarkable Paper Pro Move.
    PaperProMove,
    /// A model string Paperline does not know (ASCII letters, digits, space and `._()+-` only, at
    /// most 64 bytes).
    Unknown(String),
}

impl TabletModel {
    /// A fixed, path-safe token for the model: `rm1`, `rm2`, `paper-pro`, `paper-pro-move` or
    /// `unknown`. Backup folder names (D4) and the settings cache (D3) use it, so it never
    /// contains tablet output.
    pub fn slug(&self) -> &'static str {
        match self {
            TabletModel::Rm1 => "rm1",
            TabletModel::Rm2 => "rm2",
            TabletModel::PaperPro => "paper-pro",
            TabletModel::PaperProMove => "paper-pro-move",
            TabletModel::Unknown(_) => "unknown",
        }
    }

    /// The product name, the cleaned model string of an unknown model, or `""` when the model
    /// file could not be read (the UI shows its own translated label then).
    pub fn display_name(&self) -> &str {
        match self {
            TabletModel::Rm1 => "reMarkable 1",
            TabletModel::Rm2 => "reMarkable 2",
            TabletModel::PaperPro => "reMarkable Paper Pro",
            TabletModel::PaperProMove => "reMarkable Paper Pro Move",
            TabletModel::Unknown(raw) => raw,
        }
    }
}

/// The `notebook.page_size` value for new notebooks on `model` (SET-03).
pub fn default_page_size(model: &TabletModel) -> &'static str {
    match model {
        TabletModel::PaperPro => "rmpp",
        TabletModel::PaperProMove => "rmppm",
        // reMarkable 1 and 2 share 1404 × 1872; an unknown model gets the first size of the list
        // (open decision D-2).
        TabletModel::Rm1 | TabletModel::Rm2 | TabletModel::Unknown(_) => "rm2",
    }
}

/// Stores `info` as the cached tablet information; the caller saves the file (spec §11.6). The
/// strings are cleaned again on the way in (`clean`'s character set), whoever built `info`.
pub fn save_cached(settings: &mut Settings, info: &TabletInfo) {
    settings.set_str(KEY_MODEL, &model_token(&info.model));
    settings.set_str(KEY_SOFTWARE, &clean(info.software.as_bytes(), FIELD_MAX));
    settings.set_i64(KEY_READ_MS, info.read_ms);
}

/// The cached tablet information, or `None` when any key is missing or invalid. The settings
/// file is user-editable, so the strings are cleaned again on load.
pub fn load_cached(settings: &Settings) -> Option<TabletInfo> {
    let model = model_from_token(&settings.get_str(KEY_MODEL)?)?;
    let software = clean(settings.get_str(KEY_SOFTWARE)?.as_bytes(), FIELD_MAX);
    let read_ms = settings.get_i64(KEY_READ_MS).filter(|ms| *ms > 0)?;
    Some(TabletInfo {
        model,
        software,
        read_ms,
    })
}

/// The bytes of `raw` that are ASCII letters, digits, space or one of `._()+-`, trimmed, at most
/// `max` bytes; every other byte is dropped. No real model or version needs more, and so a string
/// from the tablet (or a hand-edited settings file) can never carry markup, quotes or a control
/// sequence. A value cut at `max` is trimmed again, so it never ends in a space; only the kept
/// bytes are collected.
pub(crate) fn clean(raw: &[u8], max: usize) -> String {
    let mut text: String = raw
        .iter()
        .filter(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'_' | b'(' | b')' | b'+' | b'-')
        })
        .skip_while(|b| **b == b' ')
        .take(max)
        .map(|b| char::from(*b))
        .collect();
    text.truncate(text.trim_end().len());
    text
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The model named by the contents of the model file.
pub(crate) fn parse_model(raw: &[u8]) -> TabletModel {
    let text = clean(raw, FIELD_MAX);
    match text.as_str() {
        // Confirmed on a reMarkable 2 (research note R6); the others are [I] (R3 §1.1).
        "reMarkable 2.0" => TabletModel::Rm2,
        "reMarkable 1.0" | "reMarkable Prototype 1" => TabletModel::Rm1,
        "reMarkable Ferrari" => TabletModel::PaperPro,
        "reMarkable Chiappa" => TabletModel::PaperProMove,
        _ => TabletModel::Unknown(text),
    }
}

/// The software release from `/etc/os-release`: the first `IMG_VERSION=` value, unquoted.
/// `None` when there is no such line or its cleaned value is empty.
pub(crate) fn software_from_os_release(raw: &[u8]) -> Option<String> {
    let line = raw
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(b"IMG_VERSION=".as_slice()))?;
    // A trailing `\r` (and any blank around the value) is not part of it.
    let value = line.trim_ascii();
    // One matching pair of `"` or `'` around the value is removed; anything else is kept.
    let unquoted = match value {
        [open @ (b'"' | b'\''), inner @ .., close] if open == close => inner,
        _ => value,
    };
    let version = clean(unquoted, FIELD_MAX);
    (!version.is_empty()).then_some(version)
}

/// Reads the model and software version over the session (called once per session by
/// `SshSession::info`). `os-release` first, the build stamp only as a fallback.
pub(crate) async fn read(session: &SshSession) -> Result<TabletInfo, DeviceError> {
    let model = match optional(session.run(Template::ReadModel, MODEL_CAP).await)? {
        Some(raw) => parse_model(&raw),
        None => TabletModel::Unknown(String::new()),
    };
    let release = optional(session.run(Template::ReadOsRelease, OS_RELEASE_CAP).await)?
        .and_then(|raw| software_from_os_release(&raw));
    let software = match release {
        Some(version) => version,
        None => optional(session.run(Template::ReadVersion, VERSION_CAP).await)?
            .map(|raw| clean(&raw, FIELD_MAX))
            .unwrap_or_default(),
    };
    Ok(TabletInfo {
        model,
        software,
        read_ms: now_ms(),
    })
}

/// A missing or oversized device file is "not known" (spec §7.3: an unknown version does not
/// block). A refused command (`DeviceError::Refused`: no later command would run either) and a
/// lost connection stay errors. Nothing is retried.
fn optional(result: Result<Vec<u8>, DeviceError>) -> Result<Option<Vec<u8>>, DeviceError> {
    match result {
        Ok(raw) => Ok(Some(raw)),
        Err(DeviceError::Remote { .. }) => Ok(None),
        Err(DeviceError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData => Ok(None),
        Err(other) => Err(other),
    }
}

/// The settings form of a model: its slug, or `unknown:<string>`.
fn model_token(model: &TabletModel) -> String {
    match model {
        TabletModel::Unknown(raw) => {
            format!("{UNKNOWN_PREFIX}{}", clean(raw.as_bytes(), FIELD_MAX))
        }
        known => known.slug().to_owned(),
    }
}

/// The model a settings token names, or `None` for anything else. An `unknown:` string is read
/// with today's model table, so a string an older version did not know loads as its model.
fn model_from_token(token: &str) -> Option<TabletModel> {
    if let Some(raw) = token.strip_prefix(UNKNOWN_PREFIX) {
        return Some(parse_model(raw.as_bytes()));
    }
    [
        TabletModel::Rm1,
        TabletModel::Rm2,
        TabletModel::PaperPro,
        TabletModel::PaperProMove,
    ]
    .into_iter()
    .find(|model| model.slug() == token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_known_model_strings_map_to_models() {
        for (raw, model) in [
            ("reMarkable 1.0\n", TabletModel::Rm1),
            ("reMarkable Prototype 1", TabletModel::Rm1),
            ("reMarkable 2.0\n", TabletModel::Rm2),
            ("  reMarkable Ferrari  \n", TabletModel::PaperPro),
            ("reMarkable Chiappa\n", TabletModel::PaperProMove),
            (
                "remarkable 2.0\n",
                TabletModel::Unknown("remarkable 2.0".to_owned()),
            ),
            (
                "reMarkable\u{1b}[2J 2.0\u{7}",
                TabletModel::Unknown("reMarkable2J 2.0".to_owned()),
            ),
            (
                "<img src=x onerror=y>",
                TabletModel::Unknown("img srcx onerrory".to_owned()),
            ),
            ("", TabletModel::Unknown(String::new())),
        ] {
            assert_eq!(parse_model(raw.as_bytes()), model, "{raw:?}");
        }
        assert_eq!(
            parse_model(&[b'x'; 100]),
            TabletModel::Unknown("x".repeat(64))
        );
    }

    /// A string cut at the cap is trimmed again, so the kept part never ends in a space (the
    /// settings cache cleans what it loads, and must give back what it stored).
    #[test]
    fn a_value_cut_at_the_cap_does_not_end_in_a_space() {
        let raw = format!("  {} {}\n", "a".repeat(63), "b".repeat(10));
        assert_eq!(clean(raw.as_bytes(), 64), "a".repeat(63));
        assert_eq!(clean(b"\x07 \x1b x y \n", 64), "x y");
        assert_eq!(clean(b"   ", 64), "");
        assert_eq!(clean(b"abc", 0), "");
    }

    /// Only ASCII letters, digits, space and `._()+-` are kept, so a tablet-reported (or
    /// hand-edited) model or version can never carry markup, quotes or a control sequence.
    #[test]
    fn markup_and_quotes_never_survive_cleaning() {
        for raw in [
            "<", ">", "&", "\"", "'", "`", "\\", "/", ";", ":", "=", "#", "%", "[", "]", "{", "}",
            "!", "?", "*", "$", "@", "^", "|", "~", ",", "\u{7f}", "\u{1b}", "\t", "\u{e9}",
        ] {
            assert_eq!(clean(raw.as_bytes(), 64), "", "{raw:?}");
        }
        assert_eq!(
            clean(b"<b>reMarkable</b> &amp; \"2.0\" 'x'", 64),
            "breMarkableb amp 2.0 x"
        );
        assert_eq!(
            clean(b"AZaz09 ._()+-", 64),
            "AZaz09 ._()+-",
            "the whole kept set"
        );
        for byte in 0..=u8::MAX {
            let kept = clean(&[b'a', byte, b'a'], 64);
            let allowed = byte.is_ascii_alphanumeric() || b" ._()+-".contains(&byte);
            assert_eq!(kept.len(), if allowed { 3 } else { 2 }, "byte {byte:#04x}");
        }
    }

    #[test]
    fn the_software_version_is_img_version() {
        for (raw, want) in [
            ("ID=codex\nIMG_VERSION=\"3.29.1.0\"\n", Some("3.29.1.0")),
            ("IMG_VERSION=3.29.1.0", Some("3.29.1.0")),
            ("IMG_VERSION='3.5.2.1807'\r\n", Some("3.5.2.1807")),
            ("IMG_VERSION=\"3.\u{1b}[1m29\"\n", Some("3.1m29")),
            ("IMG_VERSION=\"<i>3.29</i>&lt;\"\n", Some("i3.29ilt")),
            ("IMG_VERSION=\"1\"\nIMG_VERSION=\"2\"\n", Some("1")),
            ("IMG_VERSION=\"3.29.1.0\" \t\r\n", Some("3.29.1.0")),
            // A mismatched pair is not unquoted; cleaning then drops both quote characters.
            ("IMG_VERSION=\"3.29.1.0'\n", Some("3.29.1.0")),
            ("NAME=x\nVERSION_ID=3.29\n", None),
            ("IMG_VERSION=\"\"\n", None),
            ("IMG_VERSION=\" \u{7}\"\n", None),
            ("XIMG_VERSION=1\n", None),
            (" IMG_VERSION=1\n", None),
            ("", None),
        ] {
            assert_eq!(
                software_from_os_release(raw.as_bytes()).as_deref(),
                want,
                "{raw:?}"
            );
        }
        let long = format!("IMG_VERSION={}\n", "9".repeat(100));
        assert_eq!(
            software_from_os_release(long.as_bytes()),
            Some("9".repeat(64))
        );
    }

    #[test]
    fn the_default_page_size_follows_the_model() {
        for (model, size) in [
            (TabletModel::Rm1, "rm2"),
            (TabletModel::Rm2, "rm2"),
            (TabletModel::PaperPro, "rmpp"),
            (TabletModel::PaperProMove, "rmppm"),
            (TabletModel::Unknown("reMarkable 9.0".to_owned()), "rm2"),
            (TabletModel::Unknown(String::new()), "rm2"),
        ] {
            assert_eq!(default_page_size(&model), size, "{model:?}");
        }
    }

    /// Every default is a value A14's settings table accepts for `notebook.page_size`.
    #[test]
    fn every_default_page_size_is_a_valid_setting() {
        let mut settings = Settings::default();
        for model in [
            TabletModel::Rm1,
            TabletModel::Rm2,
            TabletModel::PaperPro,
            TabletModel::PaperProMove,
            TabletModel::Unknown(String::new()),
        ] {
            let size = default_page_size(&model);
            settings.set_str("notebook.page_size", size);
            assert_eq!(
                settings.get_str("notebook.page_size").as_deref(),
                Some(size)
            );
        }
    }

    #[test]
    fn display_names_are_product_names() {
        assert_eq!(TabletModel::Rm1.display_name(), "reMarkable 1");
        assert_eq!(TabletModel::Rm2.display_name(), "reMarkable 2");
        assert_eq!(TabletModel::PaperPro.display_name(), "reMarkable Paper Pro");
        assert_eq!(
            TabletModel::PaperProMove.display_name(),
            "reMarkable Paper Pro Move"
        );
        assert_eq!(
            TabletModel::Unknown("reMarkable 9.0".to_owned()).display_name(),
            "reMarkable 9.0"
        );
        assert_eq!(TabletModel::Unknown(String::new()).display_name(), "");
    }

    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "").unwrap();
        let settings = Settings::load(&path).unwrap();
        (dir, settings)
    }

    #[test]
    fn the_cache_round_trips_through_settings() {
        for model in [
            TabletModel::Rm1,
            TabletModel::Rm2,
            TabletModel::PaperPro,
            TabletModel::PaperProMove,
            TabletModel::Unknown("reMarkable 9.0".to_owned()),
            TabletModel::Unknown(String::new()),
            // A model string cut at the cap (spaces inside, none at the end).
            parse_model(format!("{} {}", "A".repeat(63), "B".repeat(10)).as_bytes()),
        ] {
            let (_dir, mut settings) = settings();
            let info = TabletInfo {
                model,
                software: "3.29.1.0".to_owned(),
                read_ms: 1_700_000_000_000,
            };
            save_cached(&mut settings, &info);
            assert_eq!(load_cached(&settings), Some(info));
        }
    }

    /// The cache survives the settings file being saved and loaded again (every kept character
    /// in the model string).
    #[test]
    fn the_cache_survives_a_save_and_load_of_the_file() {
        let (dir, mut settings) = settings();
        let info = TabletInfo {
            model: TabletModel::Unknown("reMarkable (9) 0+x_y-z.1".to_owned()),
            software: "3.29.1.0".to_owned(),
            read_ms: 1_700_000_000_000,
        };
        save_cached(&mut settings, &info);
        let path = dir.path().join("settings.toml");
        settings.save(&path).unwrap();
        assert_eq!(load_cached(&Settings::load(&path).unwrap()), Some(info));
    }

    /// A hand-edited settings file with markup, quotes and escapes in both strings loads with
    /// them dropped.
    #[test]
    fn a_hand_edited_cache_with_markup_loads_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(
            &path,
            "[tablet]\nmodel = \"unknown:<b>x</b> \\\"q\\\" &amp; \\\\ \\u001b[1m\"\n\
             software = '<img src=x>3.29'\ninfo_read_ms = 1700000000000\n",
        )
        .unwrap();
        let info = load_cached(&Settings::load(&path).unwrap()).unwrap();
        assert_eq!(info.model, TabletModel::Unknown("bxb q amp  1m".to_owned()));
        assert_eq!(info.software, "img srcx3.29");
        assert_eq!(info.read_ms, 1_700_000_000_000);
    }

    #[test]
    fn invalid_cached_values_are_ignored_or_cleaned() {
        let (_dir, mut settings) = settings();
        assert_eq!(load_cached(&settings), None, "nothing stored yet");
        let info = TabletInfo {
            model: TabletModel::Rm2,
            software: "3.29.1.0".to_owned(),
            read_ms: 1_700_000_000_000,
        };
        save_cached(&mut settings, &info);
        settings.set_str(KEY_MODEL, "rm9");
        assert_eq!(load_cached(&settings), None, "unknown slug");
        save_cached(&mut settings, &info);
        settings.set_str(KEY_MODEL, "RM2");
        assert_eq!(load_cached(&settings), None, "slugs are exact");
        save_cached(&mut settings, &info);
        settings.set_i64(KEY_MODEL, 2);
        assert_eq!(load_cached(&settings), None, "model not a string");
        save_cached(&mut settings, &info);
        settings.set_i64(KEY_READ_MS, 0);
        assert_eq!(load_cached(&settings), None, "no timestamp");
        save_cached(&mut settings, &info);
        settings.set_i64(KEY_READ_MS, -5);
        assert_eq!(load_cached(&settings), None, "negative timestamp");
        save_cached(&mut settings, &info);
        settings.set_str(KEY_READ_MS, "1700000000000");
        assert_eq!(load_cached(&settings), None, "timestamp not an integer");
        save_cached(&mut settings, &info);
        settings.set_i64(KEY_SOFTWARE, 3);
        assert_eq!(load_cached(&settings), None, "software not a string");
        save_cached(&mut settings, &info);
        settings.set_str(KEY_SOFTWARE, "3.29\u{1b}[1m");
        assert_eq!(
            load_cached(&settings).map(|i| i.software),
            Some("3.291m".to_owned())
        );
        settings.set_str(KEY_SOFTWARE, &"7".repeat(500));
        assert_eq!(
            load_cached(&settings).map(|i| i.software),
            Some("7".repeat(64))
        );
        settings.set_str(KEY_MODEL, &format!("unknown:\u{7}{}", "m".repeat(500)));
        assert_eq!(
            load_cached(&settings).map(|i| i.model),
            Some(TabletModel::Unknown("m".repeat(64)))
        );
    }

    /// A model string cached as unknown by an older version is read with today's table.
    #[test]
    fn a_cached_unknown_string_that_is_now_known_loads_as_its_model() {
        let (_dir, mut settings) = settings();
        save_cached(
            &mut settings,
            &TabletInfo {
                model: TabletModel::Rm2,
                software: "3.29.1.0".to_owned(),
                read_ms: 1_700_000_000_000,
            },
        );
        settings.set_str(KEY_MODEL, "unknown:reMarkable Ferrari");
        assert_eq!(
            load_cached(&settings).map(|i| i.model),
            Some(TabletModel::PaperPro)
        );
    }

    /// `TabletInfo`'s fields are public, so a caller can build one by hand: what reaches the
    /// settings file is cleaned all the same.
    #[test]
    fn save_cached_writes_cleaned_values_only() {
        let (_dir, mut settings) = settings();
        save_cached(
            &mut settings,
            &TabletInfo {
                model: TabletModel::Unknown("<b>x\u{7}y</b>\n".to_owned()),
                software: format!("3.29\u{1b}[1m{}", "9".repeat(100)),
                read_ms: 1_700_000_000_000,
            },
        );
        assert_eq!(settings.get_str(KEY_MODEL).as_deref(), Some("unknown:bxyb"));
        let software = settings.get_str(KEY_SOFTWARE).unwrap();
        assert_eq!(software.len(), 64);
        assert!(software.starts_with("3.291m999"), "{software:?}");
        assert_eq!(settings.get_i64(KEY_READ_MS), Some(1_700_000_000_000));
    }
}
