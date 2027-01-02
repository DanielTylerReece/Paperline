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
const MAX_SIZE: f32 = 4096.0;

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
        | FontFace::PlexMedium
        | FontFace::PlexMediumItalic => "IBM Plex Sans",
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
        FontFace::PlexMediumItalic => "Helvetica-Oblique",
        FontFace::PlexBoldItalic => "Helvetica-BoldOblique",
        FontFace::SerifRegular => "Times-Roman",
        FontFace::SerifBold => "Times-Bold",
        FontFace::SerifItalic => "Times-Italic",
        FontFace::SerifBoldItalic => "Times-BoldItalic",
    }
}

/// Where a strike bar's centre sits above the baseline, in units of the font size. Public (through
/// `vector`) because the screen's typed-text layout (E12) draws its strike bars from the same
/// numbers.
pub const STRIKE_CENTRE: f32 = 0.3;
/// Half a strike bar's thickness, in units of the font size (public: see [`STRIKE_CENTRE`]).
pub const STRIKE_HALF: f32 = 0.025;

/// One glyph of a laid-out line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Glyph {
    /// The font's glyph id (`encode_character`).
    pub(crate) gid: i32,
    /// The pen position along the baseline, page units.
    pub(crate) x: f32,
    /// The glyph's advance in ems; `None` when the font reports one that is not finite (the pen
    /// does not move on).
    pub(crate) advance: Option<f32>,
}

/// One line of typed text laid out as every backend draws it (the device path's glyph outlines,
/// the PDF writer's real text), so the two cannot drift apart.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineLayout {
    /// The glyphs, one per character.
    pub(crate) glyphs: Vec<Glyph>,
    /// Where the pen ends, page units.
    pub(crate) end_x: f32,
    /// The strike bar `[x0, y0, x1, y1]` (page units) of a struck line: 0.05 × size thick,
    /// centred 0.3 × size above the baseline, as long as the line; `None` otherwise.
    pub(crate) strike: Option<[f32; 4]>,
}

/// True when `line` is drawn: its start and baseline are finite and within [`COORD_LIMIT`], its
/// size positive and at most [`MAX_SIZE`].
pub(crate) fn drawable(line: &TextLine) -> bool {
    let near = |v: f32| v.is_finite() && f64::from(v.abs()) <= COORD_LIMIT;
    near(line.x) && near(line.baseline_y) && line.size_px > 0.0 && line.size_px <= MAX_SIZE
}

/// `line` laid out in `font`: per character its glyph from the line's start along the baseline,
/// the pen advancing by the glyph's advance × size.
///
/// # Errors
///
/// `MuPdf` when MuPDF fails to encode a character or read an advance.
pub(crate) fn layout(font: &Font, line: &TextLine) -> Result<LineLayout, RenderError> {
    let size = line.size_px;
    let mut pen_x = line.x;
    let mut glyphs = Vec::with_capacity(line.text.len());
    for c in line.text.chars() {
        let gid = font.encode_character(c as i32)?;
        let em = font.advance_glyph(gid)?;
        let step = em * size;
        let advance = step.is_finite().then_some(em);
        glyphs.push(Glyph {
            gid,
            x: pen_x,
            advance,
        });
        if advance.is_some() {
            pen_x += step;
        }
    }
    let strike = (line.strike && pen_x > line.x).then(|| {
        let (mid, half) = (line.baseline_y - STRIKE_CENTRE * size, STRIKE_HALF * size);
        [line.x, mid - half, pen_x, mid + half]
    });
    Ok(LineLayout {
        glyphs,
        end_x: pen_x,
        strike,
    })
}

/// Draws `lines` (page units) in black through `ctm` (page units → the device): each glyph of its
/// [`layout`] outlined at `size_px`, and its strike bar. A line that is not [`drawable`] is left
/// out.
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
        if !drawable(line) {
            skipped += 1;
            continue;
        }
        let size = line.size_px;
        let font = fonts.get(line.font)?;
        let laid = layout(font, line)?;
        for g in &laid.glyphs {
            let glyph = Matrix::new(size, 0.0, 0.0, -size, g.x, line.baseline_y);
            if let Some(path) = font.outline_glyph_with_ctm(g.gid, &glyph)? {
                dev.fill_path(&path, false, ctm, &rgb, &black, 1.0, cp)?;
            }
        }
        if let Some([x0, y0, x1, y1]) = laid.strike {
            let mut bar = Path::new()?;
            bar.rect(x0, y0, x1, y1)?;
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

    #[test]
    fn the_medium_italic_face_is_plex_with_an_oblique_stand_in() {
        assert_eq!(family(FontFace::PlexMediumItalic), "IBM Plex Sans");
        assert_eq!(base14(FontFace::PlexMediumItalic), "Helvetica-Oblique");
        let set = FontSet::default();
        let mut fonts = Fonts::new(&set);
        let font = fonts.get(FontFace::PlexMediumItalic).unwrap();
        assert!(font.encode_character('M' as i32).unwrap() > 0);
    }

    #[test]
    fn every_bundled_font_file_loads_in_mupdf() {
        // The files phase E bundles (assets/fonts, decision #26): a file MuPDF cannot read would
        // silently draw its face with the base-14 stand-in in exports and thumbnails.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let mut loaded = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "ttf") {
                let font = Font::from_bytes("bundled", &std::fs::read(&path).unwrap()).unwrap();
                let gid = font.encode_character('M' as i32).unwrap();
                assert!(gid > 0, "{} has an M", path.display());
                assert!(font.advance_glyph(gid).unwrap() > 0.5, "{}", path.display());
                loaded += 1;
            }
        }
        assert!(loaded > 0, "assets/fonts holds the bundled .ttf files");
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

    fn line(text: &str, size: f32, strike: bool) -> TextLine {
        TextLine {
            x: -100.0,
            baseline_y: 500.0,
            size_px: size,
            font: FontFace::PlexRegular,
            text: text.to_owned(),
            strike,
        }
    }

    #[test]
    fn a_line_is_laid_out_glyph_by_glyph_with_its_strike_bar() {
        let font = Font::new("Courier").unwrap();
        let laid = layout(&font, &line("Abc", 50.0, true)).unwrap();
        // Courier advances 0.6 em per glyph: 30 units at size 50.
        let near = |a: f32, b: f32| (a - b).abs() < 1e-2;
        for (g, x) in laid.glyphs.iter().zip([-100.0, -70.0, -40.0]) {
            assert!(near(g.x, x), "{g:?}");
            assert!(near(g.advance.unwrap(), 0.6), "{g:?}");
        }
        assert_eq!(laid.glyphs.len(), 3);
        assert_eq!(
            laid.glyphs[0].gid,
            font.encode_character('A' as i32).unwrap()
        );
        assert!(near(laid.end_x, -10.0));
        // 0.05 × size thick, centred 0.3 × size above the baseline, as long as the line.
        let bar = laid.strike.unwrap();
        for (v, want) in bar.iter().zip([-100.0, 483.75, laid.end_x, 486.25]) {
            assert!(near(*v, want), "{bar:?}");
        }
        assert_eq!(
            layout(&font, &line("Abc", 50.0, false)).unwrap().strike,
            None
        );
        assert_eq!(
            layout(&font, &line("", 50.0, true)).unwrap().strike,
            None,
            "an empty line"
        );
        assert!(drawable(&line("x", 4096.0, false)));
        for bad in [0.0, -1.0, 4096.5, f32::NAN] {
            assert!(!drawable(&line("x", bad, false)), "size {bad}");
        }
        let mut far = line("x", 10.0, false);
        far.x = 2.0e6;
        assert!(!drawable(&far));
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
