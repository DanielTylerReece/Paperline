// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AppInfo`: build facts for About (SET-05). Constant data, so a default-constructed singleton.
use cxx_qt_lib::QString;

/// The repository the AGPL "corresponding source" link points at (spec SET-05): the workspace's `repository` key.
pub const SOURCE_REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

/// The bridge definition for `AppInfo`.
#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
        include!("paperline/qt_helpers.h");
        /// The runtime Qt version.
        #[namespace = "paperline"]
        fn qt_runtime_version() -> QString;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        /// Read-only application facts.
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, version, READ, CONSTANT, FINAL)]
        #[qproperty(QString, commit, READ, CONSTANT, FINAL)]
        #[qproperty(QString, qt_version, cxx_name = "qtVersion", READ, CONSTANT, FINAL)]
        #[qproperty(QString, source_url, cxx_name = "sourceUrl", READ, CONSTANT, FINAL)]
        type AppInfo = super::AppInfoRust;
    }
}

/// Rust state behind the `AppInfo` QObject.
pub struct AppInfoRust {
    version: QString,
    commit: QString,
    qt_version: QString,
    source_url: QString,
}

impl Default for AppInfoRust {
    fn default() -> Self {
        let commit = env!("PAPERLINE_COMMIT");
        let source = if commit == "unknown" {
            SOURCE_REPOSITORY.to_owned()
        } else {
            format!("{SOURCE_REPOSITORY}/tree/{commit}")
        };
        Self {
            version: QString::from(env!("CARGO_PKG_VERSION")),
            commit: QString::from(commit),
            qt_version: qobject::qt_runtime_version(),
            source_url: QString::from(source.as_str()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_the_crate_version() {
        assert_eq!(
            AppInfoRust::default().version.to_string(),
            env!("CARGO_PKG_VERSION")
        );
    }

    #[test]
    fn source_url_points_at_the_repository() {
        assert!(SOURCE_REPOSITORY.starts_with("https://github.com/"));
        assert!(
            AppInfoRust::default()
                .source_url
                .to_string()
                .starts_with(SOURCE_REPOSITORY)
        );
    }
}
