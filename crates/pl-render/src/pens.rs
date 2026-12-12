// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pen models (spec §8.5): width, colour, opacity and grain per tool from the versioned
//! `pen-models.toml`, and the palette of tablet colour codes. Task C5.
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

pub(crate) mod config;
pub(crate) mod models;
pub(crate) mod palette;

use pl_format::rm::blocks::Line;
use pl_format::rm::scene::LineView;

use crate::error::RenderError;
use crate::ink::MeshBuilder;
use config::PenConfig;
use models::{Pens, StrokeGeom};

/// How a pen's strokes are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InkClass {
    /// Round-capped segments drawn as SDF quads (ballpoint, fineliner, marker, mechanical pencil,
    /// calligraphy).
    Capsule,
    /// One filled outline per stroke, so a stroke never darkens where it crosses itself (pencil,
    /// paintbrush, highlighter, shader).
    Translucent,
    /// Removes ink of its own layer (eraser, erase area).
    Eraser,
}

/// One pen: turns a `.rm` line into ink geometry.
pub trait PenModel: Send + Sync {
    /// How this pen's strokes are drawn.
    fn class(&self) -> InkClass;
    /// Adds `line`'s geometry to `out`: capsule quads at once, translucent outlines and erase
    /// areas when their run closes. A line with no finite point adds nothing.
    fn emit(&self, line: &LineView<'_>, out: &mut MeshBuilder);
}

/// Every pen model, from one parameter file.
#[derive(Debug)]
pub struct PenRegistry {
    pens: Pens,
}

impl PenRegistry {
    /// The models of the bundled `pen-models.toml` (embedded at build time and parsed here: the
    /// file is the only copy of the bundled values).
    pub fn builtin() -> PenRegistry {
        PenRegistry::from_toml(config::BUILTIN).unwrap_or_else(|e| {
            // Unreachable while the bundled file parses, which a unit test checks on every run
            // (and the calibration fit writes only files `from_toml` accepts). Drawing must not
            // panic, so an invalid file draws with no pens, and says so.
            tracing::error!(error = %e, "bundled pen-models.toml is invalid; drawing no ink");
            PenRegistry {
                pens: Pens::new(&PenConfig::default()),
            }
        })
    }

    /// Models from the text of a `pen-models.toml` (Task C11b writes calibrated ones).
    ///
    /// # Errors
    ///
    /// [`RenderError::BadPenFile`] naming the field, tool or line that is wrong.
    pub fn from_toml(s: &str) -> Result<PenRegistry, RenderError> {
        let cfg = PenConfig::parse(s).map_err(RenderError::BadPenFile)?;
        Ok(PenRegistry {
            pens: Pens::new(&cfg),
        })
    }

    /// The model for tool id `tool`; `None` for ids that are not pens.
    pub fn model(&self, tool: u32) -> Option<&dyn PenModel> {
        self.pens.pen(tool).map(|p| p as &dyn PenModel)
    }

    /// The parameter file's version: caches built with another version are stale.
    pub fn version(&self) -> u32 {
        self.pens.version()
    }

    /// `line` as geometry, by its tool's model; `None` when nothing is drawn.
    pub(crate) fn geometry(&self, line: &Line) -> Option<StrokeGeom> {
        self.pens.geometry(line)
    }

    /// The colour of a GlyphRange highlight (spec §8.1): [`color_rgba`] of `code` and `argb` with
    /// the highlighter model's opacity applied to its alpha [I: the tablet's GlyphRange opacity is
    /// not documented; calibrated with the highlighter]. Task C6.
    pub(crate) fn highlight_rgba(&self, code: u32, argb: Option<u32>) -> u32 {
        self.pens.highlight_rgba(code, argb)
    }
}

/// The colour of tablet colour code `code` as `0xRRGGBBAA`, straight alpha: code 9 takes the
/// line's ARGB field `argb` (absent → highlighter yellow), other codes ignore it, unknown codes
/// are black.
pub fn color_rgba(code: u32, argb: Option<u32>) -> u32 {
    palette::rgba(code, argb)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send_sync<T: Send + Sync>() {}

    #[test]
    fn the_builtin_registry_knows_every_pen_tool_and_nothing_else() {
        send_sync::<PenRegistry>();
        let r = PenRegistry::builtin();
        // The version the bundled file states (each calibration raises it).
        assert_eq!(
            r.version(),
            PenConfig::parse(config::BUILTIN).unwrap().version
        );
        for tool in [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 13, 14, 15, 16, 17, 18, 21, 23,
        ] {
            assert!(r.model(tool).is_some(), "tool {tool}");
        }
        for tool in [9, 10, 11, 19, 20, 22, 24, u32::MAX] {
            assert!(r.model(tool).is_none(), "tool {tool}");
        }
        assert_eq!(r.model(15).map(|m| m.class()), Some(InkClass::Capsule));
        assert_eq!(r.model(18).map(|m| m.class()), Some(InkClass::Translucent));
        assert_eq!(r.model(8).map(|m| m.class()), Some(InkClass::Eraser));
    }

    #[test]
    fn from_toml_takes_new_parameters_and_reports_bad_files() {
        let text = config::RMC
            .replace("version = 1", "version = 2")
            .replace("k = 1.8", "k = 2.5");
        let r = PenRegistry::from_toml(&text).unwrap();
        assert_eq!(r.version(), 2);
        let line = Line {
            tool: 17,
            color: 0,
            thickness_scale: 2.0,
            starting_length: 0.0,
            points: vec![pl_format::rm::blocks::Point {
                x: 0.0,
                y: 0.0,
                speed: 0,
                width: 0,
                direction: 0,
                pressure: 0,
            }],
            argb: None,
            move_id: None,
        };
        assert_eq!(
            r.geometry(&line).map(|g| g.segs[0].r0),
            Some(2.5),
            "fineliner 2.5 × 2.0 wide"
        );
        let bad = config::RMC.replace("tools = [4, 17]", "tools = [4, 15]");
        match PenRegistry::from_toml(&bad) {
            Err(RenderError::BadPenFile(m)) => assert!(m.contains("tool 15"), "{m}"),
            other => panic!("expected BadPenFile, got {other:?}"),
        }
    }

    #[test]
    fn color_rgba_is_the_palette() {
        assert_eq!(color_rgba(9, Some(0xFF12_3456)), 0x1234_56FF);
        assert_eq!(color_rgba(7, None), 0xB33E_39FF);
        assert_eq!(color_rgba(14, None), 0x0000_00FF);
    }
}
