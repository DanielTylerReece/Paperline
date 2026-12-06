// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opt-in Tracy profiling (spec §16.4; index Tracy rule): span names for `tracing` zones in the
//! render pool and tessellation, and, only with the `profiling` feature, the Tracy layer that turns
//! them into Tracy zones. Default and release builds contain no Tracy client. Task C13a.
//!
//! A `.tracy` capture embeds Tracy's host information (`user@hostname` and the executable path)
//! whatever the zones carry: check a capture before sharing one, for example in an issue.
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
pub fn tracy_layer() -> tracing_tracy::TracyLayer<ZoneConfig> {
    tracing_tracy::TracyLayer::new(ZoneConfig::default())
}

/// [`tracy_layer`]'s configuration: tracing-tracy's defaults, except that a zone is named by its
/// span name alone and the span's fields (ids and counts) go into the zone text. Tracy keeps one
/// statistic per zone name, so every tile is one `pl_render::tile` zone whatever its document,
/// page or level; fields in the name would split the statistics per value and could pass Tracy's
/// limit of 32,767 source locations in a long session.
#[cfg(feature = "profiling")]
#[derive(Default)]
pub struct ZoneConfig(tracing_tracy::DefaultConfig);

#[cfg(feature = "profiling")]
impl tracing_tracy::Config for ZoneConfig {
    type Formatter = <tracing_tracy::DefaultConfig as tracing_tracy::Config>::Formatter;

    fn formatter(&self) -> &Self::Formatter {
        tracing_tracy::Config::formatter(&self.0)
    }

    fn format_fields_in_zone_name(&self) -> bool {
        false
    }
}

#[cfg(all(test, feature = "profiling"))]
mod tests {
    use tracing_tracy::{Config, DefaultConfig};

    use super::*;

    #[test]
    fn zones_are_named_by_the_span_and_carry_their_fields_as_text() {
        // tracing-tracy 0.12 `on_enter`: with this false the zone name is the span's
        // `metadata.name()` and the formatted fields are the zone text (`emit_text`).
        assert!(!ZoneConfig::default().format_fields_in_zone_name());
        assert!(
            DefaultConfig::default().format_fields_in_zone_name(),
            "the default this replaces names zones by their field values"
        );
        // The fields are formatted as the default formats them, and no call stacks are taken.
        let _: &<DefaultConfig as Config>::Formatter = ZoneConfig::default().formatter();
        let callsite =
            tracing::callsite!(name: SPAN_TILE, kind: tracing::metadata::Kind::SPAN, fields: doc);
        let metadata = tracing::callsite::Callsite::metadata(callsite);
        assert_eq!(ZoneConfig::default().stack_depth(metadata), 0);
    }
}
