// SPDX-License-Identifier: AGPL-3.0-or-later
//! zbus client proxies for the four Secret Service interfaces Paperline calls (freedesktop
//! Secret Service API 0.2). Crate-private (`mod proxies;` in lib.rs).
//!
//! Only calls whose replies have a fixed shape (`o`, `(oo)`, nothing) are typed here: such a reply
//! allocates no more than its own size. Every call whose reply holds an array or a variant
//! (`OpenSession`, `SearchItems`, `Unlock`, `GetSecrets`, `Properties.Get`) goes through
//! `call_checked` in service.rs on the proxy's `inner()`, so its size is checked before anything in
//! it is deserialized. Do not add such methods here.
// The proxy macro also generates property caches, change streams and builders Paperline never
// calls; they are not dead code of ours.
#![allow(dead_code)]

use std::collections::HashMap;

use zbus::{ObjectPath, OwnedObjectPath, Variant};

#[zbus::proxy(
    interface = "org.freedesktop.Secret.Service",
    default_service = "org.freedesktop.secrets",
    default_path = "/org/freedesktop/secrets"
)]
pub(crate) trait Service {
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
    /// `Completed(b dismissed, v result)`. Its size is checked before `args()` reads it.
    #[zbus(signal)]
    fn completed(&self, dismissed: bool, result: Variant<'_>) -> zbus::Result<()>;
}
