// SPDX-License-Identifier: AGPL-3.0-or-later
//! `open_default` with no reachable session bus keeps secrets in memory. This file holds exactly
//! one test, so its thread is the only one that reads the environment when it sets the address.

use pl_secrets::secret::{Secret, SecretKey, SecretKind};

#[test]
fn open_default_without_a_bus_keeps_secrets_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let absent = format!("unix:path={}", dir.path().join("no-bus").display());
    // SAFETY: this binary contains one test, and the variable is set before any other thread
    // exists (the runtime is built afterwards), so nothing reads the environment concurrently.
    // The address names a socket that does not exist, so the user's session bus and keyring are
    // never contacted.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", absent) };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let store = rt.block_on(pl_secrets::store::open_default());
    assert_eq!(store.backend_name(), "memory (not saved)");
    assert!(!store.persistent());
    let key = SecretKey {
        kind: SecretKind::DeviceToken,
        scope: "bd0af14d90fe22c38bb756b5daac25ff".to_owned(),
    };
    rt.block_on(store.set(&key, Secret::new(b"fake device token".to_vec())))
        .unwrap();
    assert_eq!(
        rt.block_on(store.get(&key)).unwrap().unwrap().expose(),
        b"fake device token"
    );
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "nothing was written"
    );
}
