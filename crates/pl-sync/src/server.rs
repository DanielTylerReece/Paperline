// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which server Paperline talks to and how its URLs are built (spec §5.3, R2 §1.1, §7).
//! rmfakecloud: one base URL that every path hangs off; discovery answers are never followed
//! (R2 §1.2). Official cloud: an auth host and a sync host (Task B8 adds the fixed defaults,
//! overrides and the official-only rules).

use pl_format::ids::FormatError;
use url::Url;

use crate::error::SyncError;

/// The configured server. `Debug` names the variant only: a URL can carry a private host name, and a `?server`
/// log field must not leak it (spec §13.3).
#[derive(Clone, PartialEq, Eq)]
pub enum ServerKind {
    /// A self-hosted rmfakecloud: one origin, path-routed.
    RmFakeCloud {
        /// Base URL, always ending in `/`.
        base: Url,
    },
    /// The official reMarkable cloud.
    Official {
        /// Token host.
        auth: Url,
        /// Root, blob and notification host.
        sync: Url,
    },
}

impl std::fmt::Debug for ServerKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerKind::RmFakeCloud { .. } => f.write_str("RmFakeCloud { base: <redacted> }"),
            ServerKind::Official { .. } => {
                f.write_str("Official { auth: <redacted>, sync: <redacted> }")
            }
        }
    }
}

fn bad_url(what: &'static str) -> SyncError {
    SyncError::Format(FormatError::Unsupported(what))
}

/// Parses a server URL: http or https, no userinfo, query or fragment; adds a trailing `/`.
pub(crate) fn checked_base(raw: &str) -> Result<Url, SyncError> {
    let mut url = Url::parse(raw.trim()).map_err(|_| bad_url("the server address is not a URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(bad_url(
            "the server address must start with http:// or https://",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return Err(bad_url(
            "the server address may not hold credentials, a query or a fragment",
        ));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

fn join(base: &Url, path: &str) -> Result<Url, SyncError> {
    base.join(path.trim_start_matches('/'))
        .map_err(|_| bad_url("cannot build a server URL"))
}

impl ServerKind {
    /// A user-entered rmfakecloud base URL ("no credentials in URLs", spec §12.1).
    pub fn rmfakecloud(base: &str) -> Result<ServerKind, SyncError> {
        Ok(ServerKind::RmFakeCloud {
            base: checked_base(base)?,
        })
    }

    /// A stable identity for keys and directories (`AccountKey::derive` input): scheme, host,
    /// port and base path; never an account name.
    pub fn origin(&self) -> String {
        match self {
            ServerKind::RmFakeCloud { base } => format!(
                "{}{}",
                base.origin().ascii_serialization(),
                base.path().trim_end_matches('/')
            ),
            ServerKind::Official { auth, sync } => format!(
                "official {} {}",
                auth.origin().ascii_serialization(),
                sync.origin().ascii_serialization()
            ),
        }
    }

    #[allow(dead_code)] // B3 (auth) builds the token URLs with it
    pub(crate) fn auth_url(&self, path: &str) -> Result<Url, SyncError> {
        match self {
            ServerKind::RmFakeCloud { base } => join(base, path),
            ServerKind::Official { auth, .. } => join(auth, path),
        }
    }

    pub(crate) fn sync_url(&self, path: &str) -> Result<Url, SyncError> {
        match self {
            ServerKind::RmFakeCloud { base } => join(base, path),
            ServerKind::Official { sync, .. } => join(sync, path),
        }
    }

    #[allow(dead_code)] // B5 (notifications) opens the websocket at it
    pub(crate) fn notifications_url(&self) -> Result<Url, SyncError> {
        let mut url = self.sync_url("notifications/ws/json/1")?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme)
            .map_err(|()| bad_url("cannot build the notifications URL"))?;
        Ok(url)
    }

    /// What the Sync card shows as the server (host and port, or "reMarkable cloud").
    #[allow(dead_code)] // B6 (engine) publishes it in the status snapshot
    pub(crate) fn label(&self) -> String {
        match self {
            ServerKind::RmFakeCloud { base } => match (base.host_str(), base.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_owned(),
                (None, _) => String::new(),
            },
            ServerKind::Official { .. } => "reMarkable cloud".to_owned(),
        }
    }

    pub(crate) fn is_rmfakecloud(&self) -> bool {
        matches!(self, ServerKind::RmFakeCloud { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rmfakecloud_base_gets_a_trailing_slash_and_paths_hang_off_it() {
        let server = ServerKind::rmfakecloud("https://rm.example.invalid/rm").unwrap();
        assert_eq!(
            server.sync_url("sync/v4/root").unwrap().as_str(),
            "https://rm.example.invalid/rm/sync/v4/root"
        );
        assert_eq!(
            server.auth_url("token/json/2/user/new").unwrap().as_str(),
            "https://rm.example.invalid/rm/token/json/2/user/new"
        );
        let root = ServerKind::rmfakecloud("http://192.0.2.2:3000").unwrap();
        assert_eq!(
            root.sync_url("/sync/v3/files/ab").unwrap().as_str(),
            "http://192.0.2.2:3000/sync/v3/files/ab"
        );
    }

    #[test]
    fn refuses_credentials_queries_fragments_and_other_schemes() {
        for raw in [
            "https://u:p@rm.example.invalid/",
            "https://rm.example.invalid/?a=1",
            "https://rm.example.invalid/#x",
            "ftp://rm.example.invalid/",
            "not a url",
        ] {
            assert!(
                matches!(ServerKind::rmfakecloud(raw), Err(SyncError::Format(_))),
                "{raw}"
            );
        }
    }

    #[test]
    fn notifications_use_ws_or_wss() {
        let plain = ServerKind::rmfakecloud("http://192.0.2.2:3000/").unwrap();
        assert_eq!(
            plain.notifications_url().unwrap().as_str(),
            "ws://192.0.2.2:3000/notifications/ws/json/1"
        );
        let tls = ServerKind::Official {
            auth: Url::parse("https://a.example.invalid/").unwrap(),
            sync: Url::parse("https://s.example.invalid/").unwrap(),
        };
        assert_eq!(
            tls.notifications_url().unwrap().as_str(),
            "wss://s.example.invalid/notifications/ws/json/1"
        );
        assert_eq!(
            tls.sync_url("sync/v4/root").unwrap().host_str(),
            Some("s.example.invalid")
        );
        assert_eq!(
            tls.auth_url("token/json/2/user/new").unwrap().host_str(),
            Some("a.example.invalid")
        );
    }

    #[test]
    fn origin_names_scheme_host_port_and_base_path_only() {
        let a = ServerKind::rmfakecloud("https://rm.example.invalid/").unwrap();
        let b = ServerKind::rmfakecloud("https://rm.example.invalid/other/").unwrap();
        assert_eq!(a.origin(), "https://rm.example.invalid");
        assert_eq!(b.origin(), "https://rm.example.invalid/other");
        let c = ServerKind::rmfakecloud("https://rm.example.invalid:8443/").unwrap();
        assert_eq!(c.origin(), "https://rm.example.invalid:8443");
    }

    #[test]
    fn label_is_host_and_port() {
        assert_eq!(
            ServerKind::rmfakecloud("https://rm.example.invalid:8443/x")
                .unwrap()
                .label(),
            "rm.example.invalid:8443"
        );
        assert_eq!(
            ServerKind::rmfakecloud("https://rm.example.invalid/")
                .unwrap()
                .label(),
            "rm.example.invalid"
        );
        let official = ServerKind::Official {
            auth: Url::parse("https://a.example.invalid/").unwrap(),
            sync: Url::parse("https://s.example.invalid/").unwrap(),
        };
        assert_eq!(official.label(), "reMarkable cloud");
    }

    #[test]
    fn debug_shows_no_url() {
        let private = ServerKind::RmFakeCloud {
            base: Url::parse("http://private-host.example.invalid:3000/sub/").unwrap(),
        };
        let official = ServerKind::Official {
            auth: Url::parse("https://a.example.invalid/").unwrap(),
            sync: Url::parse("https://s.example.invalid/").unwrap(),
        };
        for (server, variant) in [(&private, "RmFakeCloud"), (&official, "Official")] {
            let text = format!("{server:?}");
            assert!(
                text.starts_with(variant) && !text.contains("example.invalid"),
                "{text}"
            );
        }
    }
}
