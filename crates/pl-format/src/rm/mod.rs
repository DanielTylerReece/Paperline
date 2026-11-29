// SPDX-License-Identifier: AGPL-3.0-or-later
//! The `.rm` v6 scene file (R3 §2): lossless container, typed block views, ordered scene.
pub mod blocks;
pub mod file;
pub mod scene;
pub(crate) mod wire;
