// SPDX-License-Identifier: AGPL-3.0-or-later
//! Test support only (`#[cfg(test)]`): a private `dbus-daemon` and a fake Secret Service on it.
//! The daemon's configuration has no service directories, so a name the fake does not own fails
//! with `ServiceUnknown` instead of starting a real keyring daemon. Never the user's session bus.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

use zbus::object_server::SignalEmitter;
use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=@SOCKET@</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

/// The default collection the fake serves.
pub(super) const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";

/// A `dbus-daemon` owned by one test; killed when dropped.
pub(super) struct TestBus {
    child: Child,
    /// The bus address (`unix:path=…,guid=…`).
    pub(super) address: String,
    // Kept open so the daemon never writes into a closed pipe.
    _stdout: BufReader<ChildStdout>,
    _dir: tempfile::TempDir,
}

impl TestBus {
    pub(super) fn start() -> TestBus {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("bus");
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            CONFIG.replace("@SOCKET@", &socket.display().to_string()),
        )
        .expect("write bus config");
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("dbus-daemon not found: install the `dbus` package (it provides /usr/bin/dbus-daemon)");
        let mut stdout = BufReader::new(child.stdout.take().expect("daemon stdout"));
        let mut line = String::new();
        stdout.read_line(&mut line).expect("bus address");
        assert!(
            line.starts_with("unix:path="),
            "unexpected bus address {line:?}"
        );
        TestBus {
            child,
            address: line.trim().to_owned(),
            _stdout: stdout,
            _dir: dir,
        }
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How the fake answers an unlock prompt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptAnswer {
    Accept,
    Dismiss,
    /// Never answers (no `Completed` signal), as a user who walks away.
    Ignore,
}

pub(super) struct FakeItem {
    pub(super) path: String,
    pub(super) attributes: HashMap<String, String>,
    pub(super) label: String,
    pub(super) secret: Vec<u8>,
}

pub(super) struct FakeState {
    pub(super) items: Vec<FakeItem>,
    pub(super) locked: bool,
    /// While locked, `SearchItems` finds nothing at all, as KeePassXC answers for a database that is
    /// not unlocked (also after the user cancelled its unlock dialog), instead of listing the
    /// matches as locked items (KWallet, GNOME Keyring).
    pub(super) hide_locked: bool,
    pub(super) answer: PromptAnswer,
    pub(super) default_alias: bool,
    pub(super) sessions: Vec<String>,
    pub(super) algorithms: Vec<String>,
    pub(super) prompts_shown: u32,
    pub(super) prompts_dismissed: u32,
    /// `CreateItem` fails with an error whose message echoes the secret it was given.
    pub(super) reject_create: bool,
    /// `SearchItems` appends this many junk paths to its second list (oversized replies).
    pub(super) pad_search: usize,
    /// `GetSecrets` adds this many unasked entries of 1 KiB each (oversized replies).
    pub(super) pad_secrets: usize,
    /// `Completed` carries a result of this many bytes instead of an empty string.
    pub(super) pad_completed: usize,
    /// `OpenSession` answers with an output of this many bytes instead of an empty string.
    pub(super) pad_open_session: usize,
    /// When not 0 (read once, by `serve`), the collection's `Locked` property is a byte array of
    /// this many bytes instead of a boolean.
    pub(super) pad_locked: usize,
    /// `Unlock` adds this many junk paths to its list of unlocked objects.
    pub(super) pad_unlock: usize,
    // Visible because the tests build states with `..FakeState::default()`, which needs every
    // field in scope.
    pub(super) next: u32,
}

impl Default for FakeState {
    fn default() -> FakeState {
        FakeState {
            items: Vec::new(),
            locked: false,
            hide_locked: false,
            answer: PromptAnswer::Accept,
            default_alias: true,
            sessions: Vec::new(),
            algorithms: Vec::new(),
            prompts_shown: 0,
            prompts_dismissed: 0,
            reject_create: false,
            pad_search: 0,
            pad_secrets: 0,
            pad_completed: 0,
            pad_open_session: 0,
            pad_locked: 0,
            pad_unlock: 0,
            next: 0,
        }
    }
}

pub(super) type Shared = Arc<Mutex<FakeState>>;

/// Adds an item and serves its `Item` object, as `CreateItem` without `replace` would: for tests
/// that need duplicates, which the client itself never creates.
pub(super) async fn insert_served(
    server: &zbus::Connection,
    state: &Shared,
    attributes: HashMap<String, String>,
    secret: Vec<u8>,
) {
    let item = {
        let mut s = state.lock().unwrap();
        s.next += 1;
        let item = format!("{COLLECTION}/i{}", s.next);
        s.items.push(FakeItem {
            path: item.clone(),
            attributes,
            label: String::new(),
            secret,
        });
        item
    };
    let served = Item {
        state: Arc::clone(state),
        path: item.clone(),
    };
    let _ = server
        .object_server()
        .at(item.as_str(), served)
        .await
        .expect("serve the item");
}

/// `n` junk object paths, about 50 bytes each on the wire.
fn junk(n: usize) -> impl Iterator<Item = OwnedObjectPath> {
    (0..n).map(|i| path(&format!("{COLLECTION}/junk{i:06}")))
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.Secret.Error")]
enum FakeError {
    #[zbus(error)]
    ZBus(zbus::Error),
    IsLocked(String),
    NoSession(String),
    NotSupported(String),
}

fn path(s: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(s.to_owned()).expect("object path")
}

fn matches(item: &FakeItem, wanted: &HashMap<String, String>) -> bool {
    wanted
        .iter()
        .all(|(k, v)| item.attributes.get(k) == Some(v))
}

struct Service(Shared);
struct Collection(Shared);
struct Item {
    state: Shared,
    path: String,
}
struct Prompt {
    state: Shared,
}

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    async fn open_session(
        &self,
        algorithm: String,
        _input: OwnedVariant,
    ) -> Result<(OwnedVariant, OwnedObjectPath), FakeError> {
        let mut s = self.0.lock().unwrap();
        s.algorithms.push(algorithm.clone());
        if algorithm != "plain" {
            return Err(FakeError::NotSupported("only plain".into()));
        }
        s.next += 1;
        let session = format!("/org/freedesktop/secrets/session/s{}", s.next);
        s.sessions.push(session.clone());
        let output = if s.pad_open_session == 0 {
            Variant::from("")
        } else {
            Variant::from(vec![0u8; s.pad_open_session])
        };
        Ok((
            output.try_to_owned().map_err(FakeError::ZBus)?,
            path(&session),
        ))
    }

    async fn search_items(
        &self,
        attributes: HashMap<String, String>,
    ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
        let s = self.0.lock().unwrap();
        let found: Vec<OwnedObjectPath> = s
            .items
            .iter()
            .filter(|i| matches(i, &attributes) && !(s.locked && s.hide_locked))
            .map(|i| path(&i.path))
            .collect();
        if s.locked {
            (
                Vec::new(),
                found.into_iter().chain(junk(s.pad_search)).collect(),
            )
        } else {
            (found, junk(s.pad_search).collect())
        }
    }

    async fn unlock(
        &self,
        objects: Vec<OwnedObjectPath>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<(Vec<OwnedObjectPath>, OwnedObjectPath), FakeError> {
        let (prompt, pad) = {
            let mut s = self.0.lock().unwrap();
            if !s.locked {
                let unlocked = objects.into_iter().chain(junk(s.pad_unlock)).collect();
                return Ok((unlocked, path("/")));
            }
            s.next += 1;
            (
                format!("/org/freedesktop/secrets/prompt/p{}", s.next),
                s.pad_unlock,
            )
        };
        server
            .at(
                prompt.as_str(),
                Prompt {
                    state: Arc::clone(&self.0),
                },
            )
            .await
            .map_err(FakeError::ZBus)?;
        Ok((junk(pad).collect(), path(&prompt)))
    }

    async fn get_secrets(
        &self,
        items: Vec<OwnedObjectPath>,
        session: OwnedObjectPath,
    ) -> Result<HashMap<OwnedObjectPath, (OwnedObjectPath, Vec<u8>, Vec<u8>, String)>, FakeError>
    {
        let s = self.0.lock().unwrap();
        if !s.sessions.iter().any(|p| p == session.as_str()) {
            return Err(FakeError::NoSession("unknown session".into()));
        }
        if s.locked {
            return Err(FakeError::IsLocked("collection is locked".into()));
        }
        Ok(items
            .into_iter()
            .filter_map(|wanted| {
                s.items.iter().find(|i| i.path == wanted.as_str()).map(|i| {
                    (
                        wanted.clone(),
                        (
                            session.clone(),
                            Vec::new(),
                            i.secret.clone(),
                            "application/octet-stream".to_owned(),
                        ),
                    )
                })
            })
            .chain(junk(s.pad_secrets).map(|unasked| {
                (
                    unasked,
                    (
                        session.clone(),
                        Vec::new(),
                        vec![0u8; 1024],
                        "application/octet-stream".to_owned(),
                    ),
                )
            }))
            .collect())
    }

    async fn read_alias(&self, name: String) -> OwnedObjectPath {
        let s = self.0.lock().unwrap();
        if name == "default" && s.default_alias {
            path(COLLECTION)
        } else {
            path("/")
        }
    }
}

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedVariant>,
        secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        replace: bool,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> Result<(OwnedObjectPath, OwnedObjectPath), FakeError> {
        let label = properties
            .get("org.freedesktop.Secret.Item.Label")
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        let attributes = properties
            .get("org.freedesktop.Secret.Item.Attributes")
            .and_then(|v| HashMap::<String, String>::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default();
        let (session, _parameters, value, _content_type) = secret;
        let item = {
            let mut s = self.0.lock().unwrap();
            if s.reject_create {
                return Err(FakeError::NotSupported(format!(
                    "refused {}",
                    String::from_utf8_lossy(&value)
                )));
            }
            if s.locked {
                return Err(FakeError::IsLocked("collection is locked".into()));
            }
            if !s.sessions.iter().any(|p| p == session.as_str()) {
                return Err(FakeError::NoSession("unknown session".into()));
            }
            if replace
                && let Some(existing) = s.items.iter_mut().find(|i| i.attributes == attributes)
            {
                existing.secret = value;
                existing.label = label;
                return Ok((path(&existing.path), path("/")));
            }
            s.next += 1;
            let item = format!("{COLLECTION}/i{}", s.next);
            s.items.push(FakeItem {
                path: item.clone(),
                attributes,
                label,
                secret: value,
            });
            item
        };
        server
            .at(
                item.as_str(),
                Item {
                    state: Arc::clone(&self.0),
                    path: item.clone(),
                },
            )
            .await
            .map_err(FakeError::ZBus)?;
        Ok((path(&item), path("/")))
    }

    #[zbus(property)]
    async fn locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }
}

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    async fn delete(&self) -> OwnedObjectPath {
        self.state
            .lock()
            .unwrap()
            .items
            .retain(|i| i.path != self.path);
        path("/")
    }
}

#[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(
        &self,
        _window_id: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> Result<(), FakeError> {
        let (dismissed, pad) = {
            let mut s = self.state.lock().unwrap();
            s.prompts_shown += 1;
            let dismissed = match s.answer {
                PromptAnswer::Accept => {
                    s.locked = false;
                    false
                }
                PromptAnswer::Dismiss => true,
                PromptAnswer::Ignore => return Ok(()),
            };
            (dismissed, s.pad_completed)
        };
        let result = if pad == 0 {
            Variant::from("")
        } else {
            Variant::from(vec![0u8; pad])
        };
        Self::completed(&emitter, dismissed, result)
            .await
            .map_err(FakeError::ZBus)
    }

    async fn dismiss(&self) {
        self.state.lock().unwrap().prompts_dismissed += 1;
    }

    #[zbus(signal)]
    async fn completed(
        emitter: &SignalEmitter<'_>,
        dismissed: bool,
        result: Variant<'_>,
    ) -> zbus::Result<()>;
}

/// A collection whose `Locked` property is an oversized byte array instead of a boolean (a
/// property's type is fixed per interface, so this replaces `Collection` when `pad_locked` is set).
struct OversizedLocked(usize);

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl OversizedLocked {
    #[zbus(property)]
    async fn locked(&self) -> Vec<u8> {
        vec![0u8; self.0]
    }
}

/// Serves the fake on the test bus as `org.freedesktop.secrets`; keep the returned connection.
pub(super) async fn serve(address: &str, state: Shared) -> zbus::Connection {
    let pad_locked = state.lock().unwrap().pad_locked;
    let builder = zbus::connection::Builder::address(address)
        .name("org.freedesktop.secrets")
        .serve_at("/org/freedesktop/secrets", Service(Arc::clone(&state)));
    let builder = if pad_locked == 0 {
        builder.serve_at(COLLECTION, Collection(Arc::clone(&state)))
    } else {
        builder.serve_at(COLLECTION, OversizedLocked(pad_locked))
    };
    builder
        .build()
        .await
        .expect("serve the fake Secret Service")
}
