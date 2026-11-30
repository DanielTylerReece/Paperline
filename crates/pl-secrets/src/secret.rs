// SPDX-License-Identifier: AGPL-3.0-or-later
//! Secret values and their keys (spec §12.2). A `Secret` zeroes its bytes when dropped and has no
//! `Debug`, `Display` or `Clone`, so it cannot be printed, logged or copied by accident.

use zeroize::Zeroizing;

/// A secret value: a device token, an SSH password. Zeroed on drop.
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    /// Wraps `bytes`; the vector is moved, not copied.
    pub fn new(bytes: Vec<u8>) -> Secret {
        Secret(Zeroizing::new(bytes))
    }

    /// The bytes, for the one call that needs them (an HTTP header, an SSH authentication).
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

/// What a secret is for; stored as the Secret Service attribute `kind` (spec §12.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    /// The rmfakecloud or reMarkable cloud device token.
    DeviceToken,
    /// The tablet's root password for SSH.
    SshPassword,
}

/// Which secret: its kind and scope (an `AccountKey` hex string, or the tablet's host-key
/// fingerprint). The scope is not secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretKey {
    /// What the secret is for.
    pub kind: SecretKind,
    /// Which account or tablet it belongs to.
    pub scope: String,
}

impl SecretKind {
    /// The `kind` attribute value.
    pub(crate) fn attribute(self) -> &'static str {
        match self {
            SecretKind::DeviceToken => "device-token",
            SecretKind::SshPassword => "ssh-password",
        }
    }

    fn purpose(self) -> &'static str {
        match self {
            SecretKind::DeviceToken => "sync server device token",
            SecretKind::SshPassword => "tablet SSH password",
        }
    }
}

impl SecretKey {
    /// A label for the keyring's own UI, with no secret in it.
    pub(crate) fn label(&self) -> String {
        let short: String = self.scope.chars().take(16).collect();
        format!("Paperline {} ({short})", self.kind.purpose())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::{Debug, Display};
    use std::marker::PhantomData;

    // Inherent associated consts win over trait consts when their bounds hold, so `IMPLS` is true
    // exactly when `T` implements the trait (the pattern of the `impls` crate).
    trait NotImplemented {
        const IMPLS: bool = false;
    }
    impl<T: ?Sized> NotImplemented for T {}
    struct IsDebug<T: ?Sized>(PhantomData<T>);
    impl<T: ?Sized + Debug> IsDebug<T> {
        const IMPLS: bool = true;
    }
    struct IsDisplay<T: ?Sized>(PhantomData<T>);
    impl<T: ?Sized + Display> IsDisplay<T> {
        const IMPLS: bool = true;
    }
    struct IsClone<T>(PhantomData<T>);
    impl<T: Clone> IsClone<T> {
        const IMPLS: bool = true;
    }

    #[test]
    fn a_secret_cannot_be_printed_or_copied() {
        // Checked at compile time: this test stops compiling if `Secret` gains one of the traits.
        const {
            assert!(!IsDebug::<Secret>::IMPLS);
            assert!(!IsDisplay::<Secret>::IMPLS);
            assert!(!IsClone::<Secret>::IMPLS);
            // Each check can see its trait (and the inherent consts are used, not dead code).
            assert!(IsDebug::<SecretKey>::IMPLS, "the check itself works");
            assert!(IsDisplay::<str>::IMPLS, "the check itself works");
            assert!(IsClone::<SecretKey>::IMPLS, "the check itself works");
        }
    }

    #[test]
    fn a_secret_exposes_exactly_its_bytes() {
        let s = Secret::new(b"fake device token".to_vec());
        assert_eq!(s.expose(), b"fake device token");
    }

    #[test]
    fn kinds_map_to_the_spec_attributes_and_labels_hold_no_secret() {
        assert_eq!(SecretKind::DeviceToken.attribute(), "device-token");
        assert_eq!(SecretKind::SshPassword.attribute(), "ssh-password");
        let key = SecretKey {
            kind: SecretKind::DeviceToken,
            scope: "bd0af14d90fe22c38bb756b5daac25ff".to_owned(),
        };
        assert_eq!(
            key.label(),
            "Paperline sync server device token (bd0af14d90fe22c3)"
        );
        let ssh = SecretKey {
            kind: SecretKind::SshPassword,
            scope: "SHA256:abc".to_owned(),
        };
        assert_eq!(ssh.label(), "Paperline tablet SSH password (SHA256:abc)");
    }
}
