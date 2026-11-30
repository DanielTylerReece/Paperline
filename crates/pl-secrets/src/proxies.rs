// SPDX-License-Identifier: AGPL-3.0-or-later
//! zbus client proxies for the four Secret Service interfaces Paperline calls (freedesktop
//! Secret Service API 0.2). Crate-private (`mod proxies;` in lib.rs).
// The proxy macro also generates property caches, change streams and builders Paperline never
// calls; they are not dead code of ours.
#![allow(dead_code)]

use std::collections::HashMap;

use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

/// A secret on the bus: (session, parameters, value, content type), signature `(oayays)`.
pub(crate) type WireSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Service",
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets"
)]
pub(crate) trait Service {
    /// `OpenSession(s algorithm, v input) -> (v output, o result)`.
    fn open_session(
        &self,
        algorithm: &str,
        input: &Variant<'_>,
    ) -> zbus::Result<(OwnedVariant, OwnedObjectPath)>;
    /// `SearchItems(a{ss}) -> (ao unlocked, ao locked)`.
    fn search_items(
        &self,
        attributes: HashMap<&str, &str>,
    ) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>;
    /// `Unlock(ao) -> (ao unlocked, o prompt)`.
    fn unlock(
        &self,
        objects: &[ObjectPath<'_>],
    ) -> zbus::Result<(Vec<OwnedObjectPath>, OwnedObjectPath)>;
    /// `GetSecrets(ao items, o session) -> a{o(oayays)}`: one return value, so no struct-unwrapping question.
    fn get_secrets(
        &self,
        items: &[ObjectPath<'_>],
        session: &ObjectPath<'_>,
    ) -> zbus::Result<HashMap<OwnedObjectPath, WireSecret>>;
    /// `ReadAlias(s) -> o` ("/" when the alias is unset).
    fn read_alias(&self, name: &str) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Collection",
    default_service = "org.freedesktop.secrets"
)]
pub(crate) trait Collection {
    /// `CreateItem(a{sv} properties, (oayays) secret, b replace) -> (o item, o prompt)`.
    fn create_item(
        &self,
        properties: HashMap<&str, Variant<'_>>,
        secret: &(ObjectPath<'_>, &[u8], &[u8], &str),
        replace: bool,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    /// `Locked` property.
    #[zbus(property)]
    fn locked(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Item",
    default_service = "org.freedesktop.secrets"
)]
pub(crate) trait Item {
    /// `Delete() -> o prompt`.
    fn delete(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Prompt",
    default_service = "org.freedesktop.secrets"
)]
pub(crate) trait Prompt {
    /// `Prompt(s window-id)`.
    fn prompt(&self, window_id: &str) -> zbus::Result<()>;
    /// `Dismiss()`: takes away a prompt nobody answered.
    fn dismiss(&self) -> zbus::Result<()>;
    /// `Completed(b dismissed, v result)`.
    #[zbus(signal)]
    fn completed(&self, dismissed: bool, result: Variant<'_>) -> zbus::Result<()>;
}
