// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed views of the `.rm` v6 blocks (R3 §2.3, §2.4). Filled by Task A3.

/// Typed view of one block. A3 defines the variants.
pub enum BlockView {
    /// A block type outside the catalogue (kept verbatim).
    Unknown,
}
