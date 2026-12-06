// SPDX-License-Identifier: AGPL-3.0-or-later
//! Every command Paperline can run on the tablet. The set is closed and every command line is a
//! compile-time constant: nothing is ever built from user input, settings or tablet output
//! (spec §11.1). All of them only read.

// readonly-gate rule R5 scans every line between the two markers, comments included, so the
// comments there use no shell punctuation (no backquote, no angle bracket).
// BEGIN COMMAND LINES
/// The device model string (path confirmed on a reMarkable 2, research note R6).
const READ_MODEL: &str = "cat /sys/devices/soc0/machine";
/// The software build stamp (path confirmed on a reMarkable 2, research note R6).
const READ_VERSION: &str = "cat /etc/version";
/// The software release, the IMG_VERSION= line (path confirmed on a reMarkable 2, research note R6).
const READ_OS_RELEASE: &str = "cat /etc/os-release";
// END COMMAND LINES

/// One fixed, read-only command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::enum_variant_names,
    reason = "temporary: Task D4's Backup variants end the shared Read prefix; D4 deletes this attribute"
)]
pub(crate) enum Template {
    /// Reads the device model file.
    ReadModel,
    /// Reads the software build stamp.
    ReadVersion,
    /// Reads the OS release file.
    #[cfg_attr(not(test), allow(dead_code))] // used by tablet info (Task D3)
    ReadOsRelease,
}

impl Template {
    /// Every template. Only tests iterate over all of them, so it exists only in test builds
    /// (a lib-build item no product code uses fails `clippy -D warnings` as dead code).
    #[cfg(test)]
    pub(crate) const ALL: &'static [Template] = &[
        Template::ReadModel,
        Template::ReadVersion,
        Template::ReadOsRelease,
    ];

    /// The name used in logs and in `DeviceError::Remote` (never the output).
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Template::ReadModel => "model",
            Template::ReadVersion => "version",
            Template::ReadOsRelease => "os-release",
        }
    }

    /// The exact command line sent to the tablet.
    pub(crate) const fn command_line(self) -> &'static str {
        match self {
            Template::ReadModel => READ_MODEL,
            Template::ReadVersion => READ_VERSION,
            Template::ReadOsRelease => READ_OS_RELEASE,
        }
    }
}

/// Words a command line may contain, besides paths listed in `allowed_paths`.
#[cfg(test)]
pub(crate) const ALLOWED_WORDS: &[&str] = &["cat"];

/// Paths a command line may name.
#[cfg(test)]
pub(crate) fn allowed_paths() -> Vec<&'static str> {
    vec![
        "/sys/devices/soc0/machine",
        "/etc/version",
        "/etc/os-release",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_short() {
        let mut names: Vec<&str> = Template::ALL.iter().map(|t| t.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Template::ALL.len());
        assert!(names.iter().all(|n| !n.is_empty() && n.len() <= 16));
    }

    #[test]
    fn the_read_templates_are_the_documented_lines() {
        assert_eq!(
            Template::ReadModel.command_line(),
            "cat /sys/devices/soc0/machine"
        );
        assert_eq!(Template::ReadVersion.command_line(), "cat /etc/version");
        assert_eq!(
            Template::ReadOsRelease.command_line(),
            "cat /etc/os-release"
        );
    }

    /// Allow-list: a command line is made only of known read-only words and known paths.
    /// Adding a template means adding its words here, in view of the reviewer.
    #[test]
    fn every_command_line_uses_only_allowed_words() {
        let paths = allowed_paths();
        for template in Template::ALL {
            let line = template.command_line().replace(';', " ; ");
            assert!(
                !line.trim().is_empty(),
                "{} has no command",
                template.name()
            );
            for word in line.split_whitespace() {
                assert!(
                    ALLOWED_WORDS.contains(&word) || paths.contains(&word),
                    "template {} uses {word:?}, which is not on the allow-list",
                    template.name()
                );
            }
        }
    }
}
