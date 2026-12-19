// SPDX-License-Identifier: AGPL-3.0-or-later
//! The freedesktop Secret Service backend (spec §12.2) over zbus 6.5: items in the default
//! collection with attributes `{application: "paperline", kind, scope}`, a "plain" session,
//! unlocking through asynchronous prompts. Calls table and error mapping: Task A13.
//!
//! **Bounds.** What the service sends is bounded before it is deserialized. zbus refuses messages
//! over 128 MiB and reads each into one allocation of its exact length. Every reply whose type
//! holds an array or a variant (`OpenSession`, `SearchItems`, `Unlock`, `GetSecrets`,
//! `Properties.Get`), and every `Completed` signal, is refused when its body is over
//! `MAX_REPLY_BYTES`, before anything in it is deserialized (`call_checked`, `within_limit`).
//! Replies of fixed shape (`o`, `(oo)`, nothing) allocate no more than their own size. On top of
//! that a secret is at most `MAX_SECRET_BYTES` (64 KiB) either way, one `delete` makes at most
//! `MAX_DELETE_ROUNDS` rounds of at most `MAX_ITEMS` items, at most `MAX_COMM_BYTES` of the owner's
//! process name are read, and every call, the connection handshake and an unlock prompt have a
//! timeout.
//!
//! **Copies of a secret that are never zeroed.** Everything Paperline itself holds is
//! `Zeroizing`. What remains is inside zbus and outside the process:
//! - `get`: the reply's message buffer, one copy (zbus reads a message into a single allocation of
//!   its exact length), freed un-zeroed when the reply is dropped at the end of `get_once`. The
//!   value is deserialized borrowed from that buffer and copied once, at its length, into the
//!   returned `Secret`.
//! - `set`: zbus serializes the call's body into a growing buffer, then copies it into the message
//!   buffer. That body buffer, any reallocation of it made after the secret was written (each one
//!   frees the previous copy), and the message buffer are freed un-zeroed. Avoiding them would
//!   need zbus's `unsafe` raw-body builder.
//! - Outside this process the bus daemon and the keyring daemon necessarily see the value, as the
//!   session is "plain" (open decision #17, option (a)).

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::io::AsyncReadExt;
use zbus::{Connection, ObjectPath, OwnedObjectPath, Variant};

use crate::proxies::{CollectionProxy, ItemProxy, PromptProxy, ServiceProxy};
use crate::secret::{Secret, SecretKey};
use crate::store::{BoxFuture, MAX_SECRET_BYTES, SecretError, SecretStore, limits_exceeded};

#[cfg(test)]
mod fake;

const BUS_NAME: &str = "org.freedesktop.secrets";
const COLLECTION_INTERFACE: &str = "org.freedesktop.Secret.Collection";
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const LABEL_PROPERTY: &str = "org.freedesktop.Secret.Item.Label";
const ATTRIBUTES_PROPERTY: &str = "org.freedesktop.Secret.Item.Attributes";
const NO_OBJECT: &str = "/";
const CONTENT_TYPE: &str = "application/octet-stream";
const GENERIC_BACKEND: &str = "Secret Service";
/// One D-Bus reply (activation of a keyring daemon included) and the connection handshake: 10 s;
/// the user's answer to an unlock prompt: 5 minutes.
const TIMEOUTS: Timeouts = Timeouts {
    call: Duration::from_secs(10),
    prompt: Duration::from_secs(300),
};
/// Most items one round of `delete` removes. `CreateItem` with `replace` keeps one item per key,
/// so more than one match means a keyring that kept duplicates.
const MAX_ITEMS: usize = 64;
/// Most rounds of search-then-delete one `delete` makes: up to 1,024 items.
const MAX_DELETE_ROUNDS: usize = 16;
/// Longest reply (or signal) body Paperline deserializes: 256 KiB, four times `MAX_SECRET_BYTES`.
/// The largest legitimate replies are `GetSecrets` for one item (at most `MAX_SECRET_BYTES` plus a
/// few hundred bytes of paths and content type) and `SearchItems` naming `MAX_ITEMS` items (64
/// paths at a generous 1 KiB each, both lists: 128 KiB). With more than about 4,700 duplicates (at
/// 56 bytes per item path on the wire; the count depends on the daemon's path length) the
/// `SearchItems` reply itself exceeds the cap, so `delete` then fails with `LimitsExceeded` every
/// time. A reply under the cap allocates at most a small multiple of its size when deserialized.
const MAX_REPLY_BYTES: usize = 4 * MAX_SECRET_BYTES;
/// Most bytes read from `/proc/<pid>/comm` (the kernel writes at most 16).
const MAX_COMM_BYTES: u64 = 64;

/// A secret on the bus, borrowed from the reply that carries it: (session, parameters, value,
/// content type), signature `(oayays)`.
type WireSecret<'m> = (ObjectPath<'m>, &'m [u8], &'m [u8], &'m str);

#[derive(Clone, Copy)]
struct Timeouts {
    /// One D-Bus reply, and the connection handshake.
    call: Duration,
    /// The user's answer to an unlock prompt.
    prompt: Duration,
}

/// How secret values cross the bus (Secret Service API, "Transfer of Secrets"). Only `plain`
/// exists: open decision #17, option (a). An encrypted session (option (b),
/// `dh-ietf1024-sha256-aes128-cbc-pkcs7`) is one more variant holding its key, negotiated in
/// `SecretService::open_session` and applied in `Session::encode` and `Session::decode`; nothing
/// else changes.
#[derive(Clone, Copy)]
enum Transfer {
    /// Values travel as they are over the per-user session bus.
    Plain,
}

impl Transfer {
    /// The `OpenSession` algorithm name.
    fn algorithm(self) -> &'static str {
        match self {
            Transfer::Plain => "plain",
        }
    }
}

/// An open session: its object path and how values travel on it.
#[derive(Clone)]
struct Session {
    path: OwnedObjectPath,
    transfer: Transfer,
}

impl Session {
    /// The `parameters` and `value` fields of the `(oayays)` struct that carries `value`.
    fn encode<'v>(&self, value: &'v Secret) -> (Vec<u8>, Cow<'v, [u8]>) {
        match self.transfer {
            Transfer::Plain => (Vec::new(), Cow::Borrowed(value.expose())),
        }
    }

    /// The secret in the `parameters` and `value` fields of a struct from the service, both still
    /// borrowed from the reply: one copy, allocated at its length, into the `Secret` (`plain` sends
    /// no parameters).
    fn decode(&self, _parameters: &[u8], value: &[u8]) -> Secret {
        match self.transfer {
            Transfer::Plain => Secret::new(value.to_vec()),
        }
    }
}

/// A connection to the Secret Service.
pub(crate) struct SecretService {
    conn: Connection,
    backend: String,
    timeouts: Timeouts,
    state: tokio::sync::Mutex<State>,
}

/// What a connection caches; forgotten when the service has restarted.
#[derive(Default)]
struct State {
    session: Option<Session>,
    collection: Option<OwnedObjectPath>,
}

/// Why one attempt failed. `Stale`: the service forgot a session or object (it restarted).
enum Fail {
    Stale,
    Fatal(SecretError),
}

impl From<zbus::Error> for Fail {
    fn from(e: zbus::Error) -> Fail {
        classify(&e)
    }
}

/// The D-Bus error name of `e`; never its message text.
fn error_name(e: &zbus::Error) -> Option<String> {
    match e {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str().to_owned()),
        zbus::Error::FDO(fdo) => Some(zbus::DBusError::name(fdo.as_ref()).as_str().to_owned()),
        _ => None,
    }
}

fn classify(e: &zbus::Error) -> Fail {
    match error_name(e).as_deref() {
        Some("org.freedesktop.Secret.Error.IsLocked") => Fail::Fatal(SecretError::Locked),
        Some(
            "org.freedesktop.Secret.Error.NoSession"
            | "org.freedesktop.Secret.Error.NoSuchObject"
            | "org.freedesktop.DBus.Error.UnknownObject",
        ) => Fail::Stale,
        Some(
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.NoReply"
            | "org.freedesktop.DBus.Error.TimedOut"
            | "org.freedesktop.DBus.Error.Disconnected",
        )
        | None => Fail::Fatal(SecretError::Unavailable),
        Some(other) => Fail::Fatal(SecretError::Dbus(other.to_owned())),
    }
}

fn fatal(fail: Fail) -> SecretError {
    match fail {
        Fail::Stale => SecretError::Unavailable,
        Fail::Fatal(e) => e,
    }
}

/// Refuses `message` when its body is over `MAX_REPLY_BYTES`; nothing in it has been read.
fn within_limit(message: &zbus::Message) -> Result<(), Fail> {
    if message.body().len() > MAX_REPLY_BYTES {
        Err(Fail::Fatal(limits_exceeded()))
    } else {
        Ok(())
    }
}

/// Calls `method` on `proxy` and returns the reply once `within_limit` has passed it, for every
/// call whose reply holds an array or a variant.
async fn call_checked<B>(
    proxy: &zbus::Proxy<'_>,
    method: &str,
    body: &B,
) -> Result<zbus::Message, Fail>
where
    B: zbus::export::serde::Serialize + zbus::DynamicType,
{
    let reply = proxy.call_method(method, body).await?;
    within_limit(&reply)?;
    Ok(reply)
}

/// The attributes of `key` (spec §12.2).
fn attributes(key: &SecretKey) -> HashMap<&str, &str> {
    HashMap::from([
        ("application", "paperline"),
        ("kind", key.kind.attribute()),
        ("scope", key.scope.as_str()),
    ])
}

/// The Settings label for the daemon whose process name is `comm` (`/proc/<pid>/comm`, cut to
/// 15 characters by the kernel).
pub(crate) fn backend_label(comm: &str) -> &str {
    match comm {
        "ksecretd" | "kwalletd5" | "kwalletd6" => "KWallet",
        "gnome-keyring-d" | "gnome-keyring-daemon" => "GNOME Keyring",
        "keepassxc" => "KeePassXC",
        // Any process can rename itself: control characters never reach the UI.
        other if other.is_empty() || other.chars().any(char::is_control) => GENERIC_BACKEND,
        other => other,
    }
}

/// Names the process that owns `org.freedesktop.secrets` on this bus.
async fn backend_name(conn: &Connection) -> String {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else {
        return GENERIC_BACKEND.to_owned();
    };
    let Ok(name) = zbus::names::BusName::try_from(BUS_NAME) else {
        return GENERIC_BACKEND.to_owned();
    };
    let Ok(owner) = dbus.get_name_owner(name).await else {
        return GENERIC_BACKEND.to_owned();
    };
    let Ok(pid) = dbus
        .get_connection_unix_process_id(zbus::names::BusName::from(&owner))
        .await
    else {
        return GENERIC_BACKEND.to_owned();
    };
    backend_label(read_comm(pid).await.trim()).to_owned()
}

/// The process name of `pid`, read up to `MAX_COMM_BYTES`; empty when it cannot be read.
async fn read_comm(pid: u32) -> String {
    let Ok(file) = tokio::fs::File::open(format!("/proc/{pid}/comm")).await else {
        return String::new();
    };
    let mut bytes = Vec::new();
    match file.take(MAX_COMM_BYTES).read_to_end(&mut bytes).await {
        Ok(_) => String::from_utf8(bytes).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

impl SecretService {
    /// Connects to the session bus (`None`) or to `address`, and checks that a Secret Service with a
    /// default collection answers.
    pub(crate) async fn connect(address: Option<&str>) -> Result<SecretService, SecretError> {
        SecretService::connect_with(address, TIMEOUTS).await
    }

    async fn connect_with(
        address: Option<&str>,
        timeouts: Timeouts,
    ) -> Result<SecretService, SecretError> {
        let builder = match address {
            Some(a) => zbus::connection::Builder::address(a),
            None => zbus::connection::Builder::session(),
        };
        // zbus bounds each method call (`method_timeout`) but not the handshake: bound that too, so
        // a bus that accepts the connection and never answers cannot hang `open_default`.
        let conn =
            tokio::time::timeout(timeouts.call, builder.method_timeout(timeouts.call).build())
                .await
                .map_err(|_| SecretError::Unavailable)?
                .map_err(|e| fatal(classify(&e)))?;
        let collection = ServiceProxy::new(&conn)
            .await
            .map_err(|e| fatal(classify(&e)))?
            .read_alias("default")
            .await
            .map_err(|e| fatal(classify(&e)))?;
        if collection.as_str() == NO_OBJECT {
            return Err(SecretError::Unavailable);
        }
        let backend = backend_name(&conn).await;
        Ok(SecretService {
            conn,
            backend,
            timeouts,
            state: tokio::sync::Mutex::new(State {
                session: None,
                collection: Some(collection),
            }),
        })
    }

    /// Opens a session (`OpenSession`); the one place a session's transfer is negotiated.
    async fn open_session(&self) -> Result<Session, Fail> {
        let transfer = Transfer::Plain;
        let service = ServiceProxy::new(&self.conn).await?;
        let input = (transfer.algorithm(), Variant::from(""));
        let reply = call_checked(service.inner(), "OpenSession", &input).await?;
        let body = reply.body();
        // `plain` answers with an empty output; only the session path is kept.
        let (_output, path): (Variant<'_>, OwnedObjectPath) = body.deserialize()?;
        Ok(Session { path, transfer })
    }

    async fn session(&self, state: &mut State) -> Result<Session, Fail> {
        if let Some(session) = &state.session {
            return Ok(session.clone());
        }
        let session = self.open_session().await?;
        state.session = Some(session.clone());
        Ok(session)
    }

    async fn collection(&self, state: &mut State) -> Result<OwnedObjectPath, Fail> {
        if let Some(path) = &state.collection {
            return Ok(path.clone());
        }
        let path = ServiceProxy::new(&self.conn)
            .await?
            .read_alias("default")
            .await?;
        if path.as_str() == NO_OBJECT {
            return Err(Fail::Fatal(SecretError::Unavailable));
        }
        state.collection = Some(path.clone());
        Ok(path)
    }

    /// The collection's `Locked` property, read uncached through `Properties.Get`.
    async fn collection_locked(&self, path: &OwnedObjectPath) -> Result<bool, Fail> {
        let properties =
            zbus::Proxy::new(&self.conn, BUS_NAME, path.as_ref(), PROPERTIES_INTERFACE).await?;
        let reply = call_checked(&properties, "Get", &(COLLECTION_INTERFACE, "Locked")).await?;
        let body = reply.body();
        let locked: Variant<'_> = body.deserialize()?;
        Ok(bool::try_from(&locked)?)
    }

    /// `SearchItems` for `key`: the unlocked and the locked matching items.
    async fn search(
        &self,
        key: &SecretKey,
    ) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), Fail> {
        let service = ServiceProxy::new(&self.conn).await?;
        let reply = call_checked(service.inner(), "SearchItems", &attributes(key)).await?;
        Ok(reply.body().deserialize()?)
    }

    /// Shows a prompt and waits for its `Completed` signal without blocking a thread.
    async fn run_prompt(&self, path: OwnedObjectPath) -> Result<(), Fail> {
        let prompt = PromptProxy::new(&self.conn, path).await?;
        // Subscribe before showing the prompt, so a fast answer cannot be missed.
        let mut completed = prompt.receive_completed().await?;
        // No parent window id: there is none to give on Wayland.
        prompt.prompt("").await?;
        let Ok(signal) = tokio::time::timeout(self.timeouts.prompt, completed.next()).await else {
            // Nobody answered: take the dialog away rather than leave one that nothing waits for.
            // The caller is told the keyring is locked whether or not this succeeds.
            let _ = prompt.dismiss().await;
            return Err(Fail::Fatal(SecretError::Locked));
        };
        let signal = signal.ok_or(Fail::Fatal(SecretError::Unavailable))?;
        within_limit(signal.message())?;
        if *signal.args()?.dismissed() {
            Err(Fail::Fatal(SecretError::Locked))
        } else {
            Ok(())
        }
    }

    async fn unlock(&self, objects: &[OwnedObjectPath]) -> Result<(), Fail> {
        let refs: Vec<ObjectPath<'_>> = objects.iter().map(|p| p.as_ref()).collect();
        let service = ServiceProxy::new(&self.conn).await?;
        let prompt = {
            let reply = call_checked(service.inner(), "Unlock", &refs).await?;
            let body = reply.body();
            let (_unlocked, prompt): (Vec<ObjectPath<'_>>, OwnedObjectPath) = body.deserialize()?;
            prompt
        };
        if prompt.as_str() == NO_OBJECT {
            Ok(())
        } else {
            self.run_prompt(prompt).await
        }
    }

    async fn get_once(&self, state: &mut State, key: &SecretKey) -> Result<Option<Secret>, Fail> {
        let (unlocked, locked) = self.search(key).await?;
        let item = match (unlocked.into_iter().next(), locked.into_iter().next()) {
            (Some(item), _) => item,
            (None, Some(item)) => {
                self.unlock(std::slice::from_ref(&item)).await?;
                item
            }
            (None, None) => return Ok(None),
        };
        let session = self.session(state).await?;
        let service = ServiceProxy::new(&self.conn).await?;
        let request = (vec![item.as_ref()], session.path.as_ref());
        let reply = call_checked(service.inner(), "GetSecrets", &request).await?;
        let body = reply.body();
        // Borrowed from the reply's buffer: values the service sent unasked are never copied, and
        // the wanted one is copied only into the `Secret`.
        let secrets: HashMap<ObjectPath<'_>, WireSecret<'_>> = body.deserialize()?;
        let wanted = secrets
            .iter()
            .find(|(path, _)| path.as_str() == item.as_str());
        match wanted {
            None => Ok(None),
            Some((_, (_, _, value, _))) if value.len() > MAX_SECRET_BYTES => {
                Err(Fail::Fatal(limits_exceeded()))
            }
            Some((_, (_session, parameters, value, _content_type))) => {
                Ok(Some(session.decode(parameters, value)))
            }
        }
    }

    async fn set_once(
        &self,
        state: &mut State,
        key: &SecretKey,
        value: &Secret,
    ) -> Result<(), Fail> {
        let path = self.collection(state).await?;
        if self.collection_locked(&path).await? {
            self.unlock(std::slice::from_ref(&path)).await?;
        }
        let collection = CollectionProxy::new(&self.conn, path.as_ref()).await?;
        let session = self.session(state).await?;
        let label = key.label();
        let mut properties: HashMap<&str, Variant<'_>> = HashMap::new();
        properties.insert(LABEL_PROPERTY, Variant::from(label.as_str()));
        properties.insert(ATTRIBUTES_PROPERTY, Variant::from(attributes(key)));
        let (parameters, bytes) = session.encode(value);
        let secret = (
            session.path.as_ref(),
            parameters.as_slice(),
            &*bytes,
            CONTENT_TYPE,
        );
        let (item, prompt) = collection.create_item(properties, &secret, true).await?;
        if item.as_str() == NO_OBJECT && prompt.as_str() != NO_OBJECT {
            self.run_prompt(prompt).await?;
        }
        Ok(())
    }

    /// Deletes every item matching `key`, in rounds: search, then delete up to `MAX_ITEMS` of what
    /// was found, until a search finds nothing. More than one item matches only on a keyring that
    /// kept duplicates. A search that finds nothing proves nothing while the default collection is
    /// locked: a locked database may hide its items from a search (KeePassXC answers so, also after
    /// the user cancelled its unlock dialog). So the collection is then unlocked (`may_hide_items`)
    /// and searched again. After `MAX_DELETE_ROUNDS` rounds (1,024 items) a key that still matches
    /// is `LimitsExceeded`: the call stays bounded, and `Ok` always means no matching item remains
    /// in an unlocked collection.
    async fn delete_once(&self, state: &mut State, key: &SecretKey) -> Result<(), Fail> {
        let mut unlocked_once = false;
        for _ in 0..MAX_DELETE_ROUNDS {
            let (unlocked, locked) = self.search(key).await?;
            if unlocked.is_empty() && locked.is_empty() {
                if self.may_hide_items(state, &mut unlocked_once).await? {
                    continue;
                }
                return Ok(());
            }
            self.delete_batch(unlocked, locked).await?;
        }
        let (unlocked, locked) = self.search(key).await?;
        if !unlocked.is_empty() || !locked.is_empty() {
            return Err(Fail::Fatal(limits_exceeded()));
        }
        let path = self.collection(state).await?;
        if self.collection_locked(&path).await? {
            Err(Fail::Fatal(SecretError::Locked))
        } else {
            Ok(())
        }
    }

    /// After a search that found nothing: `false` when the default collection is unlocked (nothing
    /// matches); when it is locked, it is unlocked through a prompt, once per `delete`, and `true`
    /// (search again). A prompt dismissed or unanswered, or a collection still locked after one, is
    /// `Locked`, never "nothing there".
    async fn may_hide_items(
        &self,
        state: &mut State,
        unlocked_once: &mut bool,
    ) -> Result<bool, Fail> {
        let path = self.collection(state).await?;
        if !self.collection_locked(&path).await? {
            return Ok(false);
        }
        if *unlocked_once {
            return Err(Fail::Fatal(SecretError::Locked));
        }
        *unlocked_once = true;
        self.unlock(std::slice::from_ref(&path)).await?;
        Ok(true)
    }

    /// Deletes up to `MAX_ITEMS` of the found items, unlocking the locked ones among them first.
    async fn delete_batch(
        &self,
        unlocked: Vec<OwnedObjectPath>,
        locked: Vec<OwnedObjectPath>,
    ) -> Result<(), Fail> {
        let unlocked: Vec<OwnedObjectPath> = unlocked.into_iter().take(MAX_ITEMS).collect();
        let locked: Vec<OwnedObjectPath> = locked
            .into_iter()
            .take(MAX_ITEMS.saturating_sub(unlocked.len()))
            .collect();
        if !locked.is_empty() {
            self.unlock(&locked).await?;
        }
        for path in unlocked.iter().chain(locked.iter()) {
            let prompt = ItemProxy::new(&self.conn, path.as_ref())
                .await?
                .delete()
                .await?;
            if prompt.as_str() != NO_OBJECT {
                self.run_prompt(prompt).await?;
            }
        }
        Ok(())
    }
}

impl SecretStore for SecretService {
    fn get<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<Option<Secret>, SecretError>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            match self.get_once(&mut state, key).await {
                Err(Fail::Stale) => {
                    *state = State::default();
                    self.get_once(&mut state, key).await.map_err(fatal)
                }
                other => other.map_err(fatal),
            }
        })
    }

    fn set<'a>(
        &'a self,
        key: &'a SecretKey,
        value: Secret,
    ) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move {
            if value.expose().len() > MAX_SECRET_BYTES {
                return Err(limits_exceeded());
            }
            let mut state = self.state.lock().await;
            match self.set_once(&mut state, key, &value).await {
                Err(Fail::Stale) => {
                    *state = State::default();
                    self.set_once(&mut state, key, &value).await.map_err(fatal)
                }
                other => other.map_err(fatal),
            }
        })
    }

    fn delete<'a>(&'a self, key: &'a SecretKey) -> BoxFuture<'a, Result<(), SecretError>> {
        Box::pin(async move {
            let mut state = self.state.lock().await;
            match self.delete_once(&mut state, key).await {
                Err(Fail::Stale) => {
                    *state = State::default();
                    self.delete_once(&mut state, key).await.map_err(fatal)
                }
                other => other.map_err(fatal),
            }
        })
    }

    fn backend_name(&self) -> &str {
        &self.backend
    }

    fn persistent(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeState, PromptAnswer, Shared, TestBus};
    use super::*;
    use crate::secret::SecretKind;
    use std::sync::{Arc, Mutex};

    const SCOPE: &str = "bd0af14d90fe22c38bb756b5daac25ff";

    /// A private bus with the fake serving on it; keep all three alive for the test.
    async fn fake(state: FakeState) -> (TestBus, zbus::Connection, Shared) {
        let bus = TestBus::start();
        let shared: Shared = Arc::new(Mutex::new(state));
        let server = fake::serve(&bus.address, Arc::clone(&shared)).await;
        (bus, server, shared)
    }

    fn key(kind: SecretKind, scope: &str) -> SecretKey {
        SecretKey {
            kind,
            scope: scope.to_owned(),
        }
    }

    fn own_comm() -> String {
        std::fs::read_to_string("/proc/self/comm")
            .unwrap()
            .trim()
            .to_owned()
    }

    fn limits_exceeded() -> SecretError {
        SecretError::Dbus("org.freedesktop.DBus.Error.LimitsExceeded".to_owned())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_then_get_round_trips_through_the_service() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::DeviceToken, SCOPE);
        store
            .set(&k, Secret::new(b"fake device token".to_vec()))
            .await
            .unwrap();
        assert_eq!(
            store.get(&k).await.unwrap().unwrap().expose(),
            b"fake device token"
        );
        let s = state.lock().unwrap();
        assert_eq!(s.items.len(), 1);
        let item = &s.items[0];
        assert_eq!(
            item.attributes,
            HashMap::from([
                ("application".to_owned(), "paperline".to_owned()),
                ("kind".to_owned(), "device-token".to_owned()),
                ("scope".to_owned(), SCOPE.to_owned()),
            ])
        );
        assert_eq!(
            item.label,
            "Paperline sync server device token (bd0af14d90fe22c3)"
        );
        assert!(!item.label.contains("fake device token"));
        assert_eq!(
            s.algorithms,
            vec!["plain".to_owned()],
            "one plain session, reused"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_of_a_missing_item_is_none() {
        let (bus, _server, _state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        assert!(
            store
                .get(&key(SecretKind::DeviceToken, SCOPE))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn set_replaces_the_item_with_the_same_attributes() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::DeviceToken, SCOPE);
        store.set(&k, Secret::new(b"old".to_vec())).await.unwrap();
        store.set(&k, Secret::new(b"new".to_vec())).await.unwrap();
        assert_eq!(state.lock().unwrap().items.len(), 1);
        assert_eq!(store.get(&k).await.unwrap().unwrap().expose(), b"new");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_removes_only_the_matching_item() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::SshPassword, "SHA256:abc"),
                Secret::new(b"password".to_vec()),
            )
            .await
            .unwrap();
        store
            .delete(&key(SecretKind::SshPassword, "SHA256:abc"))
            .await
            .unwrap();
        assert_eq!(state.lock().unwrap().items.len(), 1);
        assert!(
            store
                .get(&key(SecretKind::SshPassword, "SHA256:abc"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .get(&key(SecretKind::DeviceToken, SCOPE))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_locked_collection_is_unlocked_through_the_prompt() {
        let (bus, _server, state) = fake(FakeState {
            locked: true,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap();
        assert_eq!(state.lock().unwrap().prompts_shown, 1);
        assert_eq!(
            store
                .get(&key(SecretKind::DeviceToken, SCOPE))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            b"token"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_dismissed_prompt_leaves_the_keyring_locked() {
        let (bus, _server, state) = fake(FakeState {
            locked: true,
            answer: PromptAnswer::Dismiss,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, SecretError::Locked);
        let s = state.lock().unwrap();
        assert!(s.items.is_empty());
        assert_eq!(s.prompts_shown, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_locked_item_is_unlocked_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap();
        state.lock().unwrap().locked = true;
        assert_eq!(
            store
                .get(&key(SecretKind::DeviceToken, SCOPE))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            b"token"
        );
        assert_eq!(state.lock().unwrap().prompts_shown, 1);
    }

    /// I3 (G29 fix round 1): a locked database that hides its items from a search (KeePassXC) is
    /// not taken for one that holds nothing: the delete asks for it to be unlocked, and refuses
    /// while it stays locked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_delete_in_a_locked_database_that_hides_its_items_is_refused() {
        let (bus, _server, state) = fake(FakeState {
            hide_locked: true,
            answer: PromptAnswer::Dismiss,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::SshPassword, "SHA256:abc");
        store
            .set(&k, Secret::new(b"password".to_vec()))
            .await
            .unwrap();
        state.lock().unwrap().locked = true;
        assert_eq!(store.delete(&k).await.unwrap_err(), SecretError::Locked);
        let s = state.lock().unwrap();
        assert_eq!(s.items.len(), 1, "nothing was deleted");
        assert_eq!(s.prompts_shown, 1, "the user was asked to unlock it once");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hidden_item_is_deleted_once_its_database_is_unlocked() {
        let (bus, _server, state) = fake(FakeState {
            hide_locked: true,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::SshPassword, "SHA256:abc");
        store
            .set(&k, Secret::new(b"password".to_vec()))
            .await
            .unwrap();
        state.lock().unwrap().locked = true;
        store.delete(&k).await.unwrap();
        let s = state.lock().unwrap();
        assert!(s.items.is_empty());
        assert_eq!(s.prompts_shown, 1);
    }

    /// Nothing found in a locked collection is no proof either: the answer waits for the unlock.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_nothing_in_a_locked_collection_needs_it_unlocked() {
        for (answer, expected, prompts) in [
            (PromptAnswer::Dismiss, Err(SecretError::Locked), 1),
            (PromptAnswer::Accept, Ok(()), 1),
        ] {
            let (bus, _server, state) = fake(FakeState {
                locked: true,
                answer,
                ..FakeState::default()
            })
            .await;
            let store = SecretService::connect(Some(bus.address.as_str()))
                .await
                .unwrap();
            let deleted = store
                .delete(&key(SecretKind::SshPassword, "SHA256:abc"))
                .await;
            assert_eq!(deleted, expected);
            assert_eq!(state.lock().unwrap().prompts_shown, prompts);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_nothing_in_an_unlocked_collection_is_ok_without_a_prompt() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        store
            .delete(&key(SecretKind::SshPassword, "SHA256:abc"))
            .await
            .unwrap();
        assert_eq!(state.lock().unwrap().prompts_shown, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_service_gets_a_new_session() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap();
        state.lock().unwrap().sessions.clear();
        assert_eq!(
            store
                .get(&key(SecretKind::DeviceToken, SCOPE))
                .await
                .unwrap()
                .unwrap()
                .expose(),
            b"token"
        );
        assert_eq!(
            state.lock().unwrap().algorithms.len(),
            2,
            "the stale session was replaced once"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_default_collection_falls_back_to_memory() {
        let (bus, _server, _state) = fake(FakeState {
            default_alias: false,
            ..FakeState::default()
        })
        .await;
        let store = crate::store::open_at(Some(bus.address.as_str())).await;
        assert_eq!(store.backend_name(), "memory (not saved)");
        assert!(!store.persistent());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_bus_falls_back_to_memory() {
        let dir = tempfile::tempdir().unwrap();
        let absent = format!("unix:path={}", dir.path().join("no-bus").display());
        let store = crate::store::open_at(Some(absent.as_str())).await;
        assert_eq!(store.backend_name(), "memory (not saved)");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bus_without_a_secret_service_falls_back_to_memory() {
        // Nobody owns org.freedesktop.secrets and the bus can activate nothing, so it answers
        // ServiceUnknown: a desktop whose keyring API is turned off looks the same.
        let bus = TestBus::start();
        let store = crate::store::open_at(Some(bus.address.as_str())).await;
        assert_eq!(store.backend_name(), "memory (not saved)");
        assert!(!store.persistent());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bus_that_never_answers_is_unavailable_in_bounded_time() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("silent");
        // Connections land in the listen backlog and the handshake is never answered.
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let address = format!("unix:path={}", socket.display());
        let timeouts = Timeouts {
            call: Duration::from_millis(300),
            prompt: Duration::from_secs(300),
        };
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            SecretService::connect_with(Some(address.as_str()), timeouts),
        )
        .await
        .expect("connect gives up by itself");
        assert_eq!(result.err(), Some(SecretError::Unavailable));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "bounded by the call timeout"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unanswered_prompt_times_out_as_locked_and_is_dismissed() {
        let (bus, _server, state) = fake(FakeState {
            locked: true,
            answer: PromptAnswer::Ignore,
            ..FakeState::default()
        })
        .await;
        let timeouts = Timeouts {
            call: Duration::from_secs(10),
            prompt: Duration::from_millis(300),
        };
        let store = SecretService::connect_with(Some(bus.address.as_str()), timeouts)
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, SecretError::Locked);
        let s = state.lock().unwrap();
        assert!(s.items.is_empty());
        assert_eq!((s.prompts_shown, s.prompts_dismissed), (1, 1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn secrets_above_the_limit_are_refused_both_ways() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::DeviceToken, SCOPE);
        store
            .set(&k, Secret::new(vec![7; MAX_SECRET_BYTES]))
            .await
            .unwrap();
        assert_eq!(
            store.get(&k).await.unwrap().unwrap().expose().len(),
            MAX_SECRET_BYTES,
            "the limit itself is allowed"
        );
        let refused = store
            .set(&k, Secret::new(vec![7; MAX_SECRET_BYTES + 1]))
            .await
            .unwrap_err();
        assert_eq!(refused, limits_exceeded());
        assert_eq!(
            state.lock().unwrap().items[0].secret.len(),
            MAX_SECRET_BYTES,
            "nothing was sent"
        );
        state.lock().unwrap().items[0].secret = vec![7; MAX_SECRET_BYTES + 1];
        assert_eq!(
            store.get(&k).await.err(),
            Some(limits_exceeded()),
            "an oversized value from the service is refused"
        );
    }

    /// `n` served duplicates of `k`, as a keyring that ignored `replace` would keep them.
    async fn duplicates(server: &zbus::Connection, state: &Shared, k: &SecretKey, n: usize) {
        let owned: HashMap<String, String> = attributes(k)
            .into_iter()
            .map(|(a, v)| (a.to_owned(), v.to_owned()))
            .collect();
        for _ in 0..n {
            fake::insert_served(server, state, owned.clone(), b"password".to_vec()).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_delete_removes_every_duplicate() {
        let (bus, server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::SshPassword, "SHA256:abc");
        duplicates(&server, &state, &k, MAX_ITEMS + 5).await;
        store.delete(&k).await.unwrap();
        assert!(
            store.get(&k).await.unwrap().is_none(),
            "Ok means none remains"
        );
        assert!(state.lock().unwrap().items.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn duplicates_beyond_the_delete_bound_are_reported_not_hidden() {
        let (bus, server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::SshPassword, "SHA256:abc");
        duplicates(&server, &state, &k, MAX_DELETE_ROUNDS * MAX_ITEMS + 1).await;
        assert_eq!(store.delete(&k).await.unwrap_err(), limits_exceeded());
        assert_eq!(
            state.lock().unwrap().items.len(),
            1,
            "the bound was used in full, and the error is true: one item remains"
        );
        assert!(store.get(&k).await.unwrap().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_open_session_reply_is_refused_before_it_is_read() {
        let (bus, _server, _state) = fake(FakeState {
            pad_open_session: 300 * 1024,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, limits_exceeded());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_locked_property_is_refused_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState {
            pad_locked: 300 * 1024,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, limits_exceeded());
        assert!(state.lock().unwrap().items.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_unlock_reply_is_refused_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState {
            locked: true,
            pad_unlock: 6_000,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, limits_exceeded());
        let s = state.lock().unwrap();
        assert!(s.items.is_empty());
        assert_eq!(
            s.prompts_shown, 0,
            "refused before the prompt it names was shown"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_search_reply_is_refused_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::DeviceToken, SCOPE);
        store.set(&k, Secret::new(b"token".to_vec())).await.unwrap();
        // About 330 KiB of junk paths after the real item, well over the reply cap. Read without
        // the cap, the reply would still name the real item first and `get` would succeed.
        state.lock().unwrap().pad_search = 6_000;
        assert_eq!(store.get(&k).await.err(), Some(limits_exceeded()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_secrets_reply_is_refused_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState::default()).await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let k = key(SecretKind::DeviceToken, SCOPE);
        store.set(&k, Secret::new(b"token".to_vec())).await.unwrap();
        // 300 unasked 1 KiB entries beside the real one, well over the reply cap.
        state.lock().unwrap().pad_secrets = 300;
        assert_eq!(store.get(&k).await.err(), Some(limits_exceeded()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_oversized_prompt_result_is_refused_before_it_is_read() {
        let (bus, _server, state) = fake(FakeState {
            locked: true,
            pad_completed: 300 * 1024,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(err, limits_exceeded());
        assert!(state.lock().unwrap().items.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_test_bus_can_start_no_service() {
        // No service directories in its configuration: nothing outside the test, a keyring
        // daemon least of all, can be activated on the private bus.
        let bus = TestBus::start();
        let conn = zbus::connection::Builder::address(bus.address.as_str())
            .build()
            .await
            .unwrap();
        let names: Vec<String> = zbus::fdo::DBusProxy::new(&conn)
            .await
            .unwrap()
            .list_activatable_names()
            .await
            .unwrap()
            .iter()
            .map(|n| n.as_str().to_owned())
            .collect();
        assert_eq!(names, vec!["org.freedesktop.DBus".to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_service_error_keeps_its_name_and_drops_its_text() {
        let (bus, _server, _state) = fake(FakeState {
            reject_create: true,
            ..FakeState::default()
        })
        .await;
        let store = SecretService::connect(Some(bus.address.as_str()))
            .await
            .unwrap();
        let err = store
            .set(
                &key(SecretKind::DeviceToken, SCOPE),
                Secret::new(b"fake device token".to_vec()),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err,
            SecretError::Dbus("org.freedesktop.Secret.Error.NotSupported".to_owned())
        );
        assert!(
            !err.to_string().contains("fake device token"),
            "Display carries no message text"
        );
        assert!(
            !format!("{err:?}").contains("fake device token"),
            "Debug carries no message text"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn backend_name_names_the_bus_owner() {
        let (bus, _server, _state) = fake(FakeState::default()).await;
        let store = crate::store::open_at(Some(bus.address.as_str())).await;
        assert!(store.persistent());
        assert_eq!(
            store.backend_name(),
            backend_label(&own_comm()),
            "the fake runs in this test process"
        );
    }

    #[test]
    fn backend_labels_for_known_daemons() {
        assert_eq!(backend_label("ksecretd"), "KWallet");
        assert_eq!(backend_label("kwalletd6"), "KWallet");
        assert_eq!(backend_label("kwalletd5"), "KWallet");
        assert_eq!(
            backend_label("gnome-keyring-d"),
            "GNOME Keyring",
            "comm is cut to 15 characters"
        );
        assert_eq!(backend_label("keepassxc"), "KeePassXC");
        assert_eq!(backend_label(""), "Secret Service");
        assert_eq!(backend_label("oo7-daemon"), "oo7-daemon");
        assert_eq!(
            backend_label("odd\u{1b}[2Jname"),
            "Secret Service",
            "control characters never reach the UI"
        );
    }
}
