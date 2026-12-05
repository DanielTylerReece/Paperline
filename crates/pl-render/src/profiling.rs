// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opt-in Tracy profiling (spec §16.4; index Tracy rule): span names for `tracing` zones in the
//! render pool and tessellation, and, only with the `profiling` feature, the Tracy layer that turns
//! them into Tracy zones. Default and release builds contain no Tracy client. Task C13a.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

/// One rendered tile (pool worker).
pub const SPAN_TILE: &str = "pl_render::tile";
/// Recording a page's display list (pool worker).
pub const SPAN_DISPLAY_LIST: &str = "pl_render::display_list";
/// Structured-text extraction, search and links (pool worker).
pub const SPAN_TEXT: &str = "pl_render::text";
/// A whole-page tessellation (interactive rayon pool).
pub const SPAN_TESSELLATE_PAGE: &str = "pl_render::tessellate_page";
/// One 256-line tessellation chunk.
pub const SPAN_TESSELLATE_CHUNK: &str = "pl_render::tessellate_chunk";

/// The layer that forwards `tracing` spans to the process's single Tracy client (owned by Rust;
/// C++ uses `TracyC.h` against the same client). The bridge installs it into its subscriber.
#[cfg(feature = "profiling")]
pub fn tracy_layer() -> tracing_tracy::TracyLayer<tracing_tracy::DefaultConfig> {
    tracing_tracy::TracyLayer::new(tracing_tracy::DefaultConfig::default())
}
