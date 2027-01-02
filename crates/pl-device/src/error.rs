// SPDX-License-Identifier: AGPL-3.0-or-later
//! Errors of tablet operations. No variant carries command output, a file name or a secret.

/// Why a tablet operation failed.
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    /// No TCP or SSH connection could be made.
    #[error("the tablet cannot be reached")]
    Unreachable,
    /// The tablet refused the password.
    #[error("authentication failed")]
    AuthFailed,
    /// No fingerprint is stored for this tablet yet; the user must confirm this one.
    #[error("the tablet's host key is not known yet")]
    HostKeyUnknown {
        /// `SHA256:…` fingerprint the tablet presented.
        fingerprint: String,
    },
    /// The tablet presented a different key from the stored one (after every tablet software
    /// update, research note R6). The user confirms `found` before anything connects again.
    #[error("the tablet's host key has changed")]
    HostKeyChanged {
        /// The stored fingerprint.
        expected: String,
        /// The fingerprint presented now.
        found: String,
    },
    /// The backup destination has less than 1.2 × the tablet's reported size free.
    #[error("not enough free space: need {need} bytes, have {have}")]
    NoSpace {
        /// Bytes required (1.2 × the tablet's reported size).
        need: u64,
        /// Bytes available at the destination.
        have: u64,
    },
    /// The connection was lost, or the user cancelled, before the operation finished.
    #[error("the operation was interrupted")]
    Interrupted,
    /// A fixed command template exited with a non-zero status.
    #[error("tablet command {template} exited with status {exit}")]
    Remote {
        /// Template name (never the command output).
        template: &'static str,
        /// Exit status.
        exit: u32,
    },
    /// The tablet refused to run a fixed command template (its SSH server answered the exec
    /// request with a failure). Not an unknown value: no later command would run either.
    #[error("the tablet refused the command {template}")]
    Refused {
        /// Template name (never the command output).
        template: &'static str,
    },
    /// A local I/O error, or tablet output that is not in the expected form (`InvalidData`).
    #[error("I/O error: {}", .0.kind())]
    Io(#[from] std::io::Error),
}

impl DeviceError {
    /// Tablet output that is not in the expected form. The text is a fixed label, never the data.
    pub(crate) fn invalid(what: &'static str) -> DeviceError {
        DeviceError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, what))
    }
}
