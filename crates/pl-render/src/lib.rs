// SPDX-License-Identifier: AGPL-3.0-or-later
//! Paperline rendering: the MuPDF worker pool, tiles, ink tessellation, templates, thumbnails and
//! export.
pub mod error;
pub mod export;
pub mod geom;
pub mod golden;
pub mod ink;
pub mod pens;
pub mod pool;
pub mod profiling;
pub mod template_draw;
pub mod text;
pub mod thumbs;
pub mod vector;
