// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet model and software version (spec §11.6). Seed version: reads the raw strings.

use super::SshSession;
use super::templates::Template;
use crate::error::DeviceError;

/// What the tablet says about itself, and when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabletInfo {
    /// The device model.
    pub model: TabletModel,
    /// The software version string.
    pub software: String,
    /// When this was read, in milliseconds since the Unix epoch.
    pub read_ms: i64,
}

/// reMarkable tablet models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabletModel {
    /// reMarkable 1.
    Rm1,
    /// reMarkable 2.
    Rm2,
    /// reMarkable Paper Pro.
    PaperPro,
    /// reMarkable Paper Pro Move.
    PaperProMove,
    /// A model string Paperline does not know (printable ASCII, at most 64 bytes).
    Unknown(String),
}

impl TabletModel {
    /// A fixed, path-safe token for the model: `rm1`, `rm2`, `paper-pro`, `paper-pro-move` or
    /// `unknown`. Backup folder names (D4) and the settings cache (D3) use it, so it never
    /// contains tablet output.
    pub fn slug(&self) -> &'static str {
        match self {
            TabletModel::Rm1 => "rm1",
            TabletModel::Rm2 => "rm2",
            TabletModel::PaperPro => "paper-pro",
            TabletModel::PaperProMove => "paper-pro-move",
            TabletModel::Unknown(_) => "unknown",
        }
    }
}

/// Printable ASCII of `raw`, trimmed, at most `max` bytes.
pub(crate) fn clean(raw: &[u8], max: usize) -> String {
    let text: String = raw
        .iter()
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| char::from(*b))
        .collect();
    text.trim().chars().take(max).collect()
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Reads the model and version files over the session.
pub(crate) async fn read(session: &SshSession) -> Result<TabletInfo, DeviceError> {
    let machine = session.run(Template::ReadModel, 256).await?;
    let version = session.run(Template::ReadVersion, 256).await?;
    Ok(TabletInfo {
        model: TabletModel::Unknown(clean(&machine, 64)),
        software: clean(&version, 64),
        read_ms: now_ms(),
    })
}
