// SPDX-License-Identifier: AGPL-3.0-or-later
//! The bundled typed-text fonts as `pl_render::vector::FontSet` (spec §8.9): one set of files for
//! the screen (Qt loads every file in the directory, `main.cpp`) and for export and thumbnails.
use std::path::Path;

use pl_render::vector::{FontFace, FontSet};

/// Face → file: the upstream static files (decision #26), one file per face, so the screen (Qt picks
/// the file by weight, Task E12) and export draw the same outlines. Spec §8.9's weights map to the
/// nearest static instance: Plex 440 → Text (450), 540 → Medium (500), 680 → Bold (700); Source
/// Serif 4 `opsz` 20 → the static (Text optical size) files. `IBMPlexSans-Regular.ttf` (400),
/// `IBMPlexSans-SemiBold.ttf` (600) and `SourceSerif4-Semibold.ttf` (600, `Theme.serif`) are bundled
/// for the UI only (spec §4.1 weights; Qt loads every file in the directory) and have no face here.
pub(crate) const FACES: &[(FontFace, &str)] = &[
    (FontFace::PlexRegular, "IBMPlexSans-Text.ttf"),
    (FontFace::PlexMedium, "IBMPlexSans-Medium.ttf"),
    (FontFace::PlexMediumItalic, "IBMPlexSans-MediumItalic.ttf"),
    (FontFace::PlexBold, "IBMPlexSans-Bold.ttf"),
    (FontFace::PlexItalic, "IBMPlexSans-TextItalic.ttf"),
    (FontFace::PlexBoldItalic, "IBMPlexSans-BoldItalic.ttf"),
    (FontFace::SerifRegular, "SourceSerif4-Regular.ttf"),
    (FontFace::SerifBold, "SourceSerif4-Bold.ttf"),
    (FontFace::SerifItalic, "SourceSerif4-It.ttf"),
    (FontFace::SerifBoldItalic, "SourceSerif4-BoldIt.ttf"),
];

/// The faces whose file exists in `dir`; a missing face falls back to base-14 in pl-render.
pub(crate) fn font_set(dir: &Path) -> FontSet {
    let files = FACES
        .iter()
        .map(|(face, file)| (*face, dir.join(file)))
        .filter(|(_, path)| path.is_file())
        .collect();
    FontSet { files }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_directory_provides_every_face() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let set = font_set(&dir);
        assert_eq!(
            set.files.len(),
            FACES.len(),
            "every face of FACES has its file in assets/fonts"
        );
    }

    #[test]
    fn every_face_has_its_own_static_file() {
        let mut files: Vec<&str> = FACES.iter().map(|(_, f)| *f).collect();
        files.sort_unstable();
        files.dedup();
        assert_eq!(
            files.len(),
            FACES.len(),
            "static files: no file serves two faces (decision #26)"
        );
    }

    #[test]
    fn a_missing_directory_gives_an_empty_set() {
        assert!(
            font_set(Path::new("/nonexistent-paperline-fonts"))
                .files
                .is_empty()
        );
    }
}
