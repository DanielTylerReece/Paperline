// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed text as glyph outlines (spec §8.9; research note R5 §1.2): each [`FontFace`] from its
//! [`FontSet`] file, or a base-14 stand-in. Task C10a.
//!
//! The text layout (Qt, Task E12) decided the line breaks; here each line is laid out from its
//! start along the baseline with the font's own advances. If the bundled files are variable
//! fonts, MuPDF draws their default instance (Open decision OD-C2).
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

use mupdf::{ColorParams, Colorspace, Device, Font, Matrix, Path};

use crate::error::RenderError;
use crate::vector::{COORD_LIMIT, FontFace, FontSet, TextLine};

/// The largest font size drawn, page units (a 64 px title is the largest style).
pub(crate) const MAX_SIZE: f32 = 4096.0;

/// The faces of one call, loaded on first use: from their [`FontSet`] file, or base-14.
pub(crate) struct Fonts<'s> {
    set: &'s FontSet,
    loaded: Vec<(FontFace, Font)>,
}

impl<'s> Fonts<'s> {
    /// Nothing loaded yet.
    pub(crate) fn new(set: &'s FontSet) -> Fonts<'s> {
        Fonts {
            set,
            loaded: Vec::new(),
        }
    }

    /// `face`'s font: its file's, or (no file, unreadable, not a font) its base-14 stand-in, logged
    /// once per call by face name only.
    pub(crate) fn get(&mut self, face: FontFace) -> Result<&Font, RenderError> {
        if let Some(i) = self.loaded.iter().position(|(f, _)| *f == face) {
            return self.loaded.get(i).map(|(_, font)| font).ok_or_else(missing);
        }
        let from_file = self
            .set
            .files
            .iter()
            .find(|(f, _)| *f == face)
            .and_then(|(_, path)| std::fs::read(path).ok())
            .and_then(|bytes| Font::from_bytes(family(face), &bytes).ok());
        let font = match from_file {
            Some(font) => font,
            None => {
                tracing::debug!(face = ?face, "typed-text font unavailable; drawn with a base-14 stand-in");
                Font::new(base14(face))?
            }
        };
        self.loaded.push((face, font));
        self.loaded.last().map(|(_, font)| font).ok_or_else(missing)
    }
}

fn missing() -> RenderError {
    RenderError::MuPdf("font".into())
}

/// The name a face's file is loaded under (MuPDF's label only).
fn family(face: FontFace) -> &'static str {
    match face {
        FontFace::PlexRegular
        | FontFace::PlexBold
        | FontFace::PlexItalic
        | FontFace::PlexBoldItalic
        | FontFace::PlexMedium => "IBM Plex Sans",
        FontFace::SerifRegular
        | FontFace::SerifBold
        | FontFace::SerifItalic
        | FontFace::SerifBoldItalic => "Source Serif 4",
    }
}

/// The base-14 font standing in for a face whose file is missing (the bundled OFL fonts arrive
/// with phase E), so tests and thumbnails always draw.
fn base14(face: FontFace) -> &'static str {
    match face {
        FontFace::PlexRegular | FontFace::PlexMedium => "Helvetica",
        FontFace::PlexBold => "Helvetica-Bold",
        FontFace::PlexItalic => "Helvetica-Oblique",
        FontFace::PlexBoldItalic => "Helvetica-BoldOblique",
        FontFace::SerifRegular => "Times-Roman",
        FontFace::SerifBold => "Times-Bold",
        FontFace::SerifItalic => "Times-Italic",
        FontFace::SerifBoldItalic => "Times-BoldItalic",
    }
}

/// Draws `lines` (page units) in black through `ctm` (page units → the device): per character its
/// glyph (`encode_character`) outlined at `size_px` from the line's start along the baseline,
/// advancing by the glyph's advance × size; a struck line gets a 0.05 × size bar centred
/// 0.3 × size above the baseline, as long as the line. A line whose start, baseline or size is not
/// finite, or is beyond [`COORD_LIMIT`] (size: beyond 4,096 units or not positive), is left out.
pub(crate) fn draw_lines(
    dev: &Device,
    lines: &[TextLine],
    ctm: &Matrix,
    fonts: &mut Fonts<'_>,
) -> Result<(), RenderError> {
    let rgb = Colorspace::device_rgb();
    let black = [0.0_f32; 3];
    let cp = ColorParams::default();
    let mut skipped = 0_u32;
    for line in lines {
        let near = |v: f32| v.is_finite() && f64::from(v.abs()) <= COORD_LIMIT;
        let size = line.size_px;
        if !(near(line.x) && near(line.baseline_y) && size > 0.0 && size <= MAX_SIZE) {
            skipped += 1;
            continue;
        }
        let font = fonts.get(line.font)?;
        let mut pen_x = line.x;
        for c in line.text.chars() {
            let gid = font.encode_character(c as i32)?;
            let glyph = Matrix::new(size, 0.0, 0.0, -size, pen_x, line.baseline_y);
            if let Some(path) = font.outline_glyph_with_ctm(gid, &glyph)? {
                dev.fill_path(&path, false, ctm, &rgb, &black, 1.0, cp)?;
            }
            let advance = font.advance_glyph(gid)? * size;
            if advance.is_finite() {
                pen_x += advance;
            }
        }
        if line.strike && pen_x > line.x {
            let mut bar = Path::new()?;
            let (mid, half) = (line.baseline_y - 0.3 * size, 0.025 * size);
            bar.rect(line.x, mid - half, pen_x, mid + half)?;
            dev.fill_path(&bar, false, ctm, &rgb, &black, 1.0, cp)?;
        }
    }
    if skipped > 0 {
        tracing::debug!(
            skipped,
            "typed-text lines outside the drawable range left out"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_broken_font_file_falls_back_to_base14() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.ttf");
        std::fs::write(&broken, b"not a font").unwrap();
        let set = FontSet {
            files: vec![
                (FontFace::SerifBold, broken),
                (FontFace::PlexRegular, dir.path().join("missing.ttf")),
            ],
        };
        let mut fonts = Fonts::new(&set);
        for face in [
            FontFace::SerifBold,
            FontFace::PlexRegular,
            FontFace::PlexMedium,
            FontFace::SerifBoldItalic,
        ] {
            let font = fonts.get(face).unwrap();
            let gid = font.encode_character('M' as i32).unwrap();
            assert!(gid > 0, "{face:?} has an M");
            assert!(font.advance_glyph(gid).unwrap() > 0.5);
        }
        assert_eq!(fonts.loaded.len(), 4);
        fonts.get(FontFace::SerifBold).unwrap();
        assert_eq!(fonts.loaded.len(), 4, "loaded once per call");
    }

    /// The font file MuPDF embeds for base-14 font `name` (its built-in data, written into a
    /// throwaway PDF and read back): a real font file for tests that does not depend on the host.
    fn embedded_font_file(name: &str) -> Vec<u8> {
        let mut doc = mupdf::pdf::PdfDocument::new();
        let font = doc.add_font(&Font::new(name).unwrap()).unwrap();
        let descriptor = font
            .get_dict("DescendantFonts")
            .unwrap()
            .unwrap()
            .get_array(0)
            .unwrap()
            .unwrap()
            .get_dict("FontDescriptor")
            .unwrap()
            .unwrap();
        ["FontFile3", "FontFile2", "FontFile"]
            .iter()
            .find_map(|key| descriptor.get_dict(*key).unwrap())
            .unwrap()
            .read_stream()
            .unwrap()
    }

    #[test]
    fn a_font_file_that_loads_is_used() {
        // Courier's file standing in for a bundled face: its fixed 0.6 em advances, not
        // Helvetica's (review Minor: no longer depends on a system font).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("face.cff");
        std::fs::write(&path, embedded_font_file("Courier")).unwrap();
        let set = FontSet {
            files: vec![(FontFace::PlexRegular, path)],
        };
        let mut fonts = Fonts::new(&set);
        let font = fonts.get(FontFace::PlexRegular).unwrap();
        let w = font.encode_character('W' as i32).unwrap();
        let i = font.encode_character('i' as i32).unwrap();
        assert!((font.advance_glyph(w).unwrap() - 0.6).abs() < 1e-3);
        assert_eq!(
            font.advance_glyph(w).unwrap(),
            font.advance_glyph(i).unwrap(),
            "monospaced"
        );
        let helvetica = Font::new("Helvetica").unwrap();
        let hw = helvetica.encode_character('W' as i32).unwrap();
        assert!(
            helvetica.advance_glyph(hw).unwrap() > 0.9,
            "Helvetica's W is wide"
        );
    }
}
