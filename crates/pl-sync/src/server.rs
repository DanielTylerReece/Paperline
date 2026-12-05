// SPDX-License-Identifier: AGPL-3.0-or-later
//! Which server Paperline talks to and how its URLs are built (spec §5.3, R2 §1.1, §7).
//! rmfakecloud: one base URL that every path hangs off; discovery answers are never followed
//! (R2 §1.2). Official cloud: an auth host and a sync host (Task B8 adds the fixed defaults,
//! overrides and the official-only rules).

use pl_format::ids::FormatError;
use url::Url;

use crate::error::SyncError;

/// The configured server. `Debug` names the variant only: a URL can carry a private host name, and a `?server`
/// log field must not leak it (spec §13.3). Both variants are `#[non_exhaustive]`: outside this crate a value
/// can only come from the checked constructors ([`ServerKind::rmfakecloud`], [`ServerKind::official_default`],
/// [`ServerKind::official_with_overrides`]), which every path relies on for the trailing `/`, the scheme rules
/// and the refusal of credentials.
#[derive(Clone, PartialEq, Eq)]
pub enum ServerKind {
    /// A self-hosted rmfakecloud: one origin, path-routed.
    #[non_exhaustive]
    RmFakeCloud {
        /// Base URL, always ending in `/`.
        base: Url,
    },
    /// The official reMarkable cloud.
    #[non_exhaustive]
    Official {
        /// Token host, always ending in `/`.
        auth: Url,
        /// Root, blob and notification host, always ending in `/`.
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
    /// port and base path (of both hosts on the official cloud); never an account name.
    pub fn origin(&self) -> String {
        let with_path = |url: &Url| {
            format!(
                "{}{}",
                url.origin().ascii_serialization(),
                url.path().trim_end_matches('/')
            )
        };
        match self {
            ServerKind::RmFakeCloud { base } => with_path(base),
            ServerKind::Official { auth, sync } => {
                format!("official {} {}", with_path(auth), with_path(sync))
            }
        }
    }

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

use pl_store::catalogue::DocState;

use crate::auth::AccountInfo;

/// Official token host (R2 §1.1).
const OFFICIAL_AUTH: &str = "https://webapp-prod.cloud.remarkable.engineering/";
/// Official sync host (R2 §1.1; region `eu`).
const OFFICIAL_SYNC: &str = "https://eu.tectonic.remarkable.com/";

impl ServerKind {
    /// The official reMarkable cloud with its fixed hosts (R2 §1.1), built through the same checks as an
    /// override: every path hangs off a base that ends in `/`.
    #[allow(
        clippy::expect_used,
        reason = "two constant URLs; the_official_hosts_are_fixed_and_overridable parses them"
    )]
    pub fn official_default() -> ServerKind {
        ServerKind::Official {
            auth: official_host(OFFICIAL_AUTH).expect("constant official auth URL"),
            sync: official_host(OFFICIAL_SYNC).expect("constant official sync URL"),
        }
    }

    /// The official cloud with either host replaced (ACC-10; settings `server.auth_url`, `server.sync_url`).
    /// `None` or a blank value keeps the fixed host. An override passes the checks of an rmfakecloud base
    /// (http or https, no credentials, query or fragment; a trailing `/` is added, so `https://h/api` serves
    /// `https://h/api/token/…`, not `https://h/token/…`) and must be https, except to a loopback host
    /// (`127.0.0.0/8`, `::1`, `localhost`), which tests use to stand in for the cloud. The sync host also
    /// serves the notifications.
    pub fn official_with_overrides(
        auth: Option<&str>,
        sync: Option<&str>,
    ) -> Result<ServerKind, SyncError> {
        let pick = |raw: Option<&str>, fixed: &'static str| {
            official_host(raw.filter(|raw| !raw.trim().is_empty()).unwrap_or(fixed))
        };
        Ok(ServerKind::Official {
            auth: pick(auth, OFFICIAL_AUTH)?,
            sync: pick(sync, OFFICIAL_SYNC)?,
        })
    }

    /// What a 404 for a blob the root lists means: `Incomplete` on rmfakecloud (spec §13.1); on the official
    /// cloud "cloud-only", `Archived` (VIEW-13). **\[I\]**: how the official cloud signals an archived document
    /// is not in R2; the manual checklist (`docs/validation/official-cloud-checklist.md`) records it.
    #[allow(dead_code)] // B6 (engine) passes it to `Mirror::with_missing_state`
    pub(crate) fn missing_blob_state(&self) -> DocState {
        match self {
            ServerKind::RmFakeCloud { .. } => DocState::Incomplete,
            ServerKind::Official { .. } => DocState::Archived,
        }
    }
}

/// An official-cloud host: [`checked_base`], then https, or plain http to a loopback host only (a real
/// override never downgrades the official cloud to plain http).
fn official_host(raw: &str) -> Result<Url, SyncError> {
    let url = checked_base(raw)?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost",
        None => false,
    };
    if url.scheme() != "https" && !loopback {
        return Err(bad_url(
            "an official-cloud address must use https (plain http only for a loopback test server)",
        ));
    }
    Ok(url)
}

/// Whether the library shows the official cloud-limit warning for this account (LIB-14 input; the text and
/// its dismissal are E6's). The warning is for accounts **without Connect** (spec LIB-14), so a `level` claim
/// of `connect` (compared without case or surrounding spaces) always vetoes it. Otherwise **\[I\]**: on the
/// official cloud only, when the token carries `sync:fox` (R2 §2.4: "sync 1.5 with cloud-limit messages") or a
/// non-blank `level` other than `connect` (a blank one counts as absent). The official cloud's `level` values
/// and scopes are unverified: the manual checklist records them.
pub fn cloud_limit_warning(server: &ServerKind, info: &AccountInfo) -> bool {
    let level = info
        .level
        .as_deref()
        .map(str::trim)
        .filter(|level| !level.is_empty());
    let connect = level.is_some_and(|level| level.eq_ignore_ascii_case("connect"));
    matches!(server, ServerKind::Official { .. })
        && !connect
        && (level.is_some() || info.scopes.iter().any(|scope| scope == "sync:fox"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AccountInfo;
    use pl_store::catalogue::DocState;

    fn info(scopes: &[&str], level: Option<&str>) -> AccountInfo {
        AccountInfo {
            account_id: "a".to_owned(),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            sync15: true,
            level: level.map(str::to_owned),
            expires_ms: 0,
        }
    }

    #[test]
    fn the_official_hosts_are_fixed_and_overridable() {
        let default = ServerKind::official_default();
        assert_eq!(
            default.auth_url("token/json/2/user/new").unwrap().as_str(),
            "https://webapp-prod.cloud.remarkable.engineering/token/json/2/user/new"
        );
        assert_eq!(
            default.sync_url("sync/v4/root").unwrap().as_str(),
            "https://eu.tectonic.remarkable.com/sync/v4/root"
        );
        assert_eq!(
            default.notifications_url().unwrap().as_str(),
            "wss://eu.tectonic.remarkable.com/notifications/ws/json/1"
        );
        assert_eq!(
            ServerKind::official_with_overrides(None, None).unwrap(),
            default
        );
        let both = ServerKind::official_with_overrides(
            Some("http://127.0.0.1:1234"),
            Some("https://sync.example.invalid/x"),
        )
        .unwrap();
        assert_eq!(
            both.auth_url("health").unwrap().as_str(),
            "http://127.0.0.1:1234/health"
        );
        assert_eq!(
            both.sync_url("sync/v4/root").unwrap().as_str(),
            "https://sync.example.invalid/x/sync/v4/root"
        );
        assert!(matches!(
            ServerKind::official_with_overrides(Some("https://u:p@a.example.invalid/"), None),
            Err(SyncError::Format(_))
        ));
        assert!(
            matches!(
                ServerKind::official_with_overrides(None, Some("http://sync.example.invalid/")),
                Err(SyncError::Format(_))
            ),
            "plain http only for a loopback test server"
        );
        assert!(
            ServerKind::official_with_overrides(
                Some("http://localhost:1234"),
                Some("http://[::1]:1234")
            )
            .is_ok()
        );
        assert_ne!(
            default.origin(),
            ServerKind::rmfakecloud("https://eu.tectonic.remarkable.com/")
                .unwrap()
                .origin()
        );
        assert_eq!(default.label(), "reMarkable cloud");
    }

    #[test]
    fn a_missing_blob_is_archived_on_the_official_cloud_only() {
        assert_eq!(
            ServerKind::official_default().missing_blob_state(),
            DocState::Archived
        );
        assert_eq!(
            ServerKind::rmfakecloud("http://127.0.0.1:3000")
                .unwrap()
                .missing_blob_state(),
            DocState::Incomplete
        );
    }

    #[test]
    fn the_cloud_limit_warning_needs_the_official_cloud_and_no_connect() {
        let official = ServerKind::official_default();
        let rmfc = ServerKind::rmfakecloud("http://127.0.0.1:3000").unwrap();
        assert!(cloud_limit_warning(&official, &info(&["sync:fox"], None)));
        assert!(cloud_limit_warning(
            &official,
            &info(&["sync:tortoise"], Some("free"))
        ));
        assert!(!cloud_limit_warning(
            &official,
            &info(&["sync:tortoise"], Some("connect"))
        ));
        assert!(!cloud_limit_warning(&official, &info(&["sync:hare"], None)));
        assert!(
            !cloud_limit_warning(&rmfc, &info(&["sync:fox"], Some("free"))),
            "rmfakecloud has no cloud limit"
        );
    }

    // --- B8 additions beyond the brief's three tests ---

    #[test]
    fn overrides_are_normalised_and_refused_exactly_as_rmfakecloud_bases() {
        // B2 re-review: a base without a trailing slash would resolve against its parent (`https://h/api` would
        // post to `/token/...`); an override gets the same trailing slash as an rmfakecloud base.
        let api = ServerKind::official_with_overrides(
            Some("https://a.example.invalid/api"),
            Some("  https://s.example.invalid/v  "),
        )
        .unwrap();
        assert_eq!(
            api.auth_url("token/json/2/user/new").unwrap().as_str(),
            "https://a.example.invalid/api/token/json/2/user/new"
        );
        assert_eq!(
            api.notifications_url().unwrap().as_str(),
            "wss://s.example.invalid/v/notifications/ws/json/1"
        );
        let ServerKind::Official { auth, sync } = &api else {
            panic!("an override builds the official kind");
        };
        assert!(auth.path().ends_with('/') && sync.path().ends_with('/'));
        // Every base rmfakecloud refuses is refused as either override.
        for raw in [
            "https://u:p@rm.example.invalid/",
            "https://u@rm.example.invalid/",
            "https://rm.example.invalid/?a=1",
            "https://rm.example.invalid/#x",
            "ftp://rm.example.invalid/",
            "wss://rm.example.invalid/",
            "not a url",
        ] {
            assert!(
                matches!(ServerKind::rmfakecloud(raw), Err(SyncError::Format(_))),
                "{raw}"
            );
            assert!(
                matches!(
                    ServerKind::official_with_overrides(Some(raw), None),
                    Err(SyncError::Format(_))
                ),
                "auth {raw}"
            );
            assert!(
                matches!(
                    ServerKind::official_with_overrides(None, Some(raw)),
                    Err(SyncError::Format(_))
                ),
                "sync {raw}"
            );
        }
    }

    #[test]
    fn plain_http_overrides_reach_loopback_only() {
        for loopback in [
            "http://127.0.0.1:1234/",
            "http://127.1.2.3/",
            "http://localhost/",
            "http://LOCALHOST:8080/x",
            "http://[::1]:1234/",
        ] {
            assert!(
                ServerKind::official_with_overrides(Some(loopback), Some(loopback)).is_ok(),
                "{loopback}"
            );
        }
        for remote in [
            "http://192.0.2.1/",
            "http://[2001:db8::1]/",
            "http://localhost.example.invalid/",
            "http://example.invalid/localhost",
            "http://[::ffff:127.0.0.1]/",
            "http://0.0.0.0/",
        ] {
            assert!(
                matches!(
                    ServerKind::official_with_overrides(Some(remote), None),
                    Err(SyncError::Format(_))
                ),
                "auth {remote}"
            );
            assert!(
                matches!(
                    ServerKind::official_with_overrides(None, Some(remote)),
                    Err(SyncError::Format(_))
                ),
                "sync {remote}"
            );
        }
        assert!(
            ServerKind::official_with_overrides(Some("https://192.0.2.1:8443/"), None).is_ok(),
            "https to any host"
        );
    }

    #[test]
    fn a_blank_override_keeps_the_fixed_host() {
        let default = ServerKind::official_default();
        assert_eq!(
            ServerKind::official_with_overrides(Some(""), Some("   ")).unwrap(),
            default
        );
        let sync_only =
            ServerKind::official_with_overrides(Some(""), Some("https://s.example.invalid/"))
                .unwrap();
        assert_eq!(
            sync_only
                .auth_url("token/json/2/device/new")
                .unwrap()
                .as_str(),
            "https://webapp-prod.cloud.remarkable.engineering/token/json/2/device/new"
        );
    }

    #[test]
    fn a_connect_level_is_read_leniently_and_a_blank_one_is_absent() {
        let official = ServerKind::official_default();
        for connect in ["Connect", " connect ", "CONNECT"] {
            assert!(
                !cloud_limit_warning(&official, &info(&["sync:tortoise"], Some(connect))),
                "{connect:?} is Connect"
            );
        }
        for blank in ["", "  "] {
            assert!(
                !cloud_limit_warning(&official, &info(&["sync:tortoise"], Some(blank))),
                "a blank level {blank:?} says nothing"
            );
        }
        assert!(
            !cloud_limit_warning(&official, &info(&["sync:foxy", "fox"], None)),
            "only the exact scope"
        );
        let overridden =
            ServerKind::official_with_overrides(None, Some("https://s.example.invalid/")).unwrap();
        assert!(
            cloud_limit_warning(&overridden, &info(&["sync:fox"], None)),
            "an overridden host is still the official cloud"
        );
    }

    #[test]
    fn an_explicit_connect_level_vetoes_the_warning_even_with_sync_fox() {
        // Spec LIB-14: the warning is for accounts WITHOUT Connect; `sync:fox` is an official sync 1.5 scope a Connect
        // account may carry too (R2 §2.4).
        let official = ServerKind::official_default();
        for connect in ["connect", "Connect", " CONNECT "] {
            assert!(
                !cloud_limit_warning(
                    &official,
                    &info(&["intgr", "docedit", "sync:fox"], Some(connect))
                ),
                "{connect:?} with sync:fox is Connect"
            );
        }
        for no_connect in [None, Some(""), Some(" "), Some("free")] {
            assert!(
                cloud_limit_warning(&official, &info(&["intgr", "sync:fox"], no_connect)),
                "sync:fox without a Connect level ({no_connect:?}) shows it"
            );
        }
        assert!(
            cloud_limit_warning(&official, &info(&["sync:hare"], Some("free"))),
            "a level other than connect shows it without sync:fox"
        );
    }

    #[test]
    fn an_override_path_is_part_of_the_official_origin() {
        let a = ServerKind::official_with_overrides(
            Some("https://proxy.example.invalid/a"),
            Some("https://proxy.example.invalid/s/"),
        )
        .unwrap();
        let b = ServerKind::official_with_overrides(
            Some("https://proxy.example.invalid/b/"),
            Some("https://proxy.example.invalid/s"),
        )
        .unwrap();
        let c = ServerKind::official_with_overrides(
            Some("https://proxy.example.invalid/a/"),
            Some("https://proxy.example.invalid/t"),
        )
        .unwrap();
        assert_eq!(
            a.origin(),
            "official https://proxy.example.invalid/a https://proxy.example.invalid/s"
        );
        assert_ne!(a.origin(), b.origin(), "auth paths differ");
        assert_ne!(a.origin(), c.origin(), "sync paths differ");
        assert_eq!(
            ServerKind::official_default().origin(),
            "official https://webapp-prod.cloud.remarkable.engineering https://eu.tectonic.remarkable.com",
            "the default origin is unchanged"
        );
    }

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
