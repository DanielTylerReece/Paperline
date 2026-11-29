// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AppInfo`: a QML singleton exposing build facts from Rust.
use cxx_qt_lib::QString;

/// The bridge definition for `AppInfo`.
#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        /// Qt's string type.
        type QString = cxx_qt_lib::QString;
    }

    #[namespace = "paperline::bridge"]
    extern "RustQt" {
        /// Read-only application facts.
        #[qobject]
        #[qml_element]
        #[qml_singleton]
        #[qproperty(QString, version, READ, CONSTANT, FINAL)]
        type AppInfo = super::AppInfoRust;
    }
}

/// Rust state behind the `AppInfo` QObject.
pub struct AppInfoRust {
    version: QString,
}

impl Default for AppInfoRust {
    fn default() -> Self {
        Self {
            version: QString::from(env!("CARGO_PKG_VERSION")),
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
}
