// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tablet colour codes to `0xRRGGBBAA` (research note R3 §2.6, rmc `RM_PALETTE`). Task C5.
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

/// Colour code 9: the real colour is the line's ARGB field.
pub(crate) const ARGB_CODE: u32 = 9;

const PALETTE: [u32; 14] = [
    0x0000_00FF,
    0x9090_90FF,
    0xFFFF_FFFF,
    0xFBF7_19FF,
    0x00FF_00FF,
    0xFFC0_CBFF,
    0x4E69_C9FF,
    0xB33E_39FF,
    0x7D7D_7DFF,
    0xFBF7_19FF,
    0xA1D8_7DFF,
    0x8BD0_E5FF,
    0xB782_CDFF,
    0xF7E8_51FF,
];

/// `0xAARRGGBB` → `0xRRGGBBAA`.
pub(crate) fn argb_to_rgba(argb: u32) -> u32 {
    argb.rotate_left(8)
}

/// The colour of code `code`; code 9 takes `argb` (absent → highlighter yellow), other codes
/// ignore it, unknown codes are black.
pub(crate) fn rgba(code: u32, argb: Option<u32>) -> u32 {
    match (code, argb) {
        (ARGB_CODE, Some(v)) => argb_to_rgba(v),
        _ => usize::try_from(code)
            .ok()
            .and_then(|i| PALETTE.get(i))
            .copied()
            .unwrap_or(0x0000_00FF),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_map_to_rmc_colours_and_code_9_takes_argb() {
        assert_eq!(rgba(0, None), 0x0000_00FF);
        assert_eq!(rgba(6, None), 0x4E69_C9FF);
        assert_eq!(rgba(7, None), 0xB33E_39FF);
        assert_eq!(rgba(13, None), 0xF7E8_51FF);
        assert_eq!(
            rgba(9, Some(0x80FF_0000)),
            0xFF00_0080,
            "ARGB red at half alpha"
        );
        assert_eq!(
            rgba(9, Some(0xFF12_3456)),
            0x1234_56FF,
            "the fixtures' synthetic highlight colour"
        );
        assert_eq!(rgba(9, None), 0xFBF7_19FF);
        assert_eq!(
            rgba(6, Some(0xFF00_FF00)),
            0x4E69_C9FF,
            "only code 9 reads the ARGB field"
        );
        assert_eq!(rgba(99, None), 0x0000_00FF, "unknown codes render black");
    }
}
