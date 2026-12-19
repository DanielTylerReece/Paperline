// SPDX-License-Identifier: AGPL-3.0-or-later
//! Image assets decoded for the screen (E11, controller ruling 2026-12-08): the page canvas draws
//! the same pixels the CPU raster draws, because both come from MuPDF the same way.
//!
//! [`decode_asset`] reads the asset's size from its header first (MuPDF's images decode lazily),
//! refuses one past the caller's bound or pl-render's per-image cap (`MAX_IMAGE_PX`, as the raster
//! does), and then draws the image 1:1 with `fill_image` into a DeviceRGB pixmap with alpha: the
//! draw device converts the image's own colour space (an ICC profile, CMYK, 16 bits per
//! component) to DeviceRGB exactly as it does when the raster draws the image on a page.
//!
//! Only PNG and JPEG reach MuPDF (G52). A notebook's assets come from the tablet or the cloud, so
//! they are hostile input, and MuPDF picks its decoder by an image's first bytes, whatever the
//! caller expects: besides PNG and JPEG it reads JPEG 2000, JBIG2, TIFF, PSD, BMP, GIF, JPEG XR and
//! PNM. The tablet writes only PNG and JPEG assets, so an asset that does not begin with the PNG
//! signature or the JPEG start (`is_png_or_jpeg`) is refused by its first bytes and never decoded:
//! not here, not by the export's damage check (`damaged`), and not where the CPU raster, the SVG
//! and the PDF export draw it (they count it as an image that does not decode, so an export says it
//! is incomplete).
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

use mupdf::{ColorParams, Colorspace, Device, Image, Matrix, Pixmap};

use super::RgbaImage;
use crate::vector::device::MAX_IMAGE_PX;

/// The most pixels one asset may have (pl-render's per-image cap: the raster leaves a larger one
/// out).
pub const MAX_ASSET_PIXELS: u64 = MAX_IMAGE_PX;

/// The PNG signature: the first 8 bytes of every PNG.
pub(crate) const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The first 3 bytes of every JPEG: its start-of-image marker `FF D8` and the `FF` of the marker
/// that follows.
const JPEG_START: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Whether `bytes` begin with the whole PNG signature or the JPEG start: the only image assets the
/// tablet writes, and the only bytes Paperline hands to MuPDF's image decoders (G52). Anything
/// else, however MuPDF would read it, is refused by these bytes and never decoded.
pub(crate) fn is_png_or_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&PNG_SIGNATURE) || bytes.starts_with(&JPEG_START)
}

/// What [`decode_asset`] made of an image asset.
#[derive(Debug)]
pub enum DecodedAsset {
    /// The pixels: premultiplied RGBA in DeviceRGB, `width × height × 4` bytes, row-major.
    Image(RgbaImage),
    /// It declares more pixels than the bound (its size, read from its header; nothing decoded).
    TooLarge {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
    },
    /// It is not a PNG or JPEG by its first bytes (never decoded), MuPDF does not read it as an
    /// image, or drawing it failed.
    NotAnImage,
}

/// Decodes an image asset to premultiplied RGBA, at most `max_pixels` pixels (held to
/// [`MAX_ASSET_PIXELS`]). Only a PNG or JPEG is decoded: an asset that does not begin with the PNG
/// signature or the JPEG start is refused by its first bytes and never reaches MuPDF
/// (`NotAnImage`). Runs on the caller's thread with MuPDF's per-thread context: call it on a worker
/// pool, never on the GUI or render thread.
pub fn decode_asset(bytes: &[u8], max_pixels: u64) -> DecodedAsset {
    if !is_png_or_jpeg(bytes) {
        tracing::debug!("image asset is neither PNG nor JPEG; not decoded");
        return DecodedAsset::NotAnImage;
    }
    let Ok(image) = Image::from_bytes(bytes) else {
        return DecodedAsset::NotAnImage;
    };
    let (width, height) = (image.width(), image.height());
    if width == 0 || height == 0 {
        return DecodedAsset::NotAnImage;
    }
    if u64::from(width) * u64::from(height) > max_pixels.min(MAX_ASSET_PIXELS) {
        return DecodedAsset::TooLarge { width, height };
    }
    match draw(&image, width, height) {
        Some(image) => DecodedAsset::Image(image),
        None => {
            tracing::debug!("image asset does not draw; left out");
            DecodedAsset::NotAnImage
        }
    }
}

/// Whether an image asset has the header of an image but not all of its pixels: MuPDF cannot decode
/// it, or it ends early and MuPDF draws the part that is there without an error (E15 round 3 review
/// M3). Only a PNG or JPEG is decoded here: one that is not one by its first bytes (`false`, never
/// decoded), one without even a header, or one over the per-image cap is counted by the drawing
/// instead (`ReplayStats`).
///
/// Not found: pixels damaged inside a JPEG that has its end marker (its decoder guesses them and
/// only warns, and MuPDF's Rust interface does not pass warnings on).
pub(crate) fn damaged(bytes: &[u8]) -> bool {
    is_png_or_jpeg(bytes)
        && Image::from_bytes(bytes).is_ok_and(|image| {
            u64::from(image.width()) * u64::from(image.height()) <= MAX_ASSET_PIXELS
                && (image.to_pixmap().is_err() || ends_early(bytes))
        })
}

/// Whether a PNG has fewer rows than its header says, or a JPEG no end marker.
fn ends_early(bytes: &[u8]) -> bool {
    if bytes.starts_with(&PNG_SIGNATURE) {
        png_ends_early(bytes)
    } else if bytes.starts_with(&JPEG_START) {
        jpeg_ends_early(bytes)
    } else {
        false
    }
}

/// Reads every row of a PNG, one at a time. A wrong checksum alone costs no pixel and does not count.
fn png_ends_early(bytes: &[u8]) -> bool {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.ignore_checksums(true);
    let Ok(mut reader) = decoder.read_info() else {
        return true;
    };
    loop {
        match reader.next_interlaced_row() {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

/// Walks a JPEG from marker to marker to its end marker. Segments are skipped by their length, so the
/// end marker of a preview inside one does not count.
fn jpeg_ends_early(bytes: &[u8]) -> bool {
    let mut rest = bytes.get(2..).unwrap_or_default();
    while let Some(marker) = rest.iter().position(|b| *b == 0xFF) {
        rest = rest.get(marker..).unwrap_or_default();
        let skip = match rest.get(1) {
            Some(0xD9) => return false,
            // A fill byte before a marker.
            Some(0xFF) => 1,
            // Inside pixel data: a byte FF, a restart marker.
            Some(0x00 | 0x01 | 0xD0..=0xD7) => 2,
            Some(_) => match rest.get(2..4) {
                Some(&[high, low]) => 2 + usize::from(u16::from_be_bytes([high, low])),
                _ => return true,
            },
            None => return true,
        };
        rest = rest.get(skip..).unwrap_or_default();
    }
    true
}

/// `image` drawn 1:1 into a transparent DeviceRGB pixmap with alpha, as RGBA.
fn draw(image: &Image, width: u32, height: u32) -> Option<RgbaImage> {
    let (w, h) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    let mut pix = Pixmap::new_with_w_h(&Colorspace::device_rgb(), w, h, true).ok()?;
    pix.clear().ok()?;
    {
        let dev = Device::from_pixmap(&pix).ok()?;
        // The unit square onto the pixmap's pixels; the raster uses the same colour params.
        let ctm = Matrix::new(width as f32, 0.0, 0.0, height as f32, 0.0, 0.0);
        dev.fill_image(image, &ctm, 1.0, ColorParams::default())
            .ok()?;
    }
    if pix.n() != 4 || !pix.alpha() || pix.width() != width || pix.height() != height {
        return None;
    }
    let stride = usize::try_from(pix.stride()).ok()?;
    let row = width as usize * 4;
    let samples = pix.samples();
    let mut data = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = y.checked_mul(stride)?;
        data.extend_from_slice(samples.get(start..start.checked_add(row)?)?);
    }
    Some(RgbaImage {
        width,
        height,
        data,
        approximated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{ExportPage, render_page_cpu};
    use crate::geom::{Background, DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry};
    use crate::ink::tessellate_page;
    use crate::pens::PenRegistry;
    use crate::vector::FontSet;
    use pl_format::ids::PageId;
    use pl_format::rm::blocks::{BlockView, LineItem, Point, encode_block};
    use pl_format::rm::file::RmFile;
    use std::sync::Arc;

    #[test]
    fn a_jpeg_ends_at_its_own_end_marker() {
        let segment = |marker: u8, data: &[u8]| {
            let mut out = vec![0xFF, marker];
            out.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
            out.extend(data);
            out
        };
        // A preview with an end marker of its own in an APP1 segment, two scans, restart markers and
        // a stuffed FF in their data, a fill byte before the end marker.
        let mut whole = vec![0xFF, 0xD8];
        whole.extend(segment(0xE1, &[1, 2, 0xFF, 0xD8, 3, 0xFF, 0xD9]));
        for scan in 0..2 {
            whole.extend(segment(0xDA, &[scan; 10]));
            whole.extend([7, 0xFF, 0x00, 8, 0xFF, 0xD0, 9]);
        }
        whole.extend([0xFF, 0xFF, 0xD9]);
        assert!(!jpeg_ends_early(&whole));
        let mut padded = whole.clone();
        padded.extend([0; 4]);
        assert!(!jpeg_ends_early(&padded), "bytes after the end");
        for end in 0..whole.len() {
            assert!(jpeg_ends_early(&whole[..end]), "cut to {end} bytes");
        }
    }

    // --- synthetic fixtures

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFF_u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// `data` as a zlib stream of stored (uncompressed) deflate blocks.
    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01];
        let chunks: Vec<&[u8]> = if data.is_empty() {
            vec![&[]]
        } else {
            data.chunks(65_535).collect()
        };
        for (i, c) in chunks.iter().enumerate() {
            out.push(u8::from(i + 1 == chunks.len()));
            let len = u16::try_from(c.len()).unwrap();
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(c);
        }
        let (mut a, mut b) = (1_u32, 0_u32);
        for &x in data {
            a = (a + u32::from(x)) % 65_521;
            b = (b + a) % 65_521;
        }
        out.extend_from_slice(&((b << 16) | a).to_be_bytes());
        out
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }

    /// A PNG of `w × h`: `depth` bits, colour type `colour` (2 RGB, 6 RGBA), pixels from `px(x, y)`
    /// (one sample per channel, big-endian at 16 bits), `extra` chunks before the image data.
    fn png(
        w: u32,
        h: u32,
        depth: u8,
        colour: u8,
        extra: &[(&[u8; 4], Vec<u8>)],
        px: impl Fn(u32, u32) -> Vec<u16>,
    ) -> Vec<u8> {
        let mut raw = Vec::new();
        for y in 0..h {
            raw.push(0); // filter: none
            for x in 0..w {
                for s in px(x, y) {
                    if depth == 16 {
                        raw.extend_from_slice(&s.to_be_bytes());
                    } else {
                        raw.push(u8::try_from(s).unwrap());
                    }
                }
            }
        }
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth, colour, 0, 0, 0]);
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut out, b"IHDR", &ihdr);
        for (kind, data) in extra {
            chunk(&mut out, kind, data);
        }
        chunk(&mut out, b"IDAT", &zlib(&raw));
        chunk(&mut out, b"IEND", &[]);
        out
    }

    /// A binary PPM (`P6`) of `w × h` pixels from `px(x, y)`: an image MuPDF reads that is neither
    /// PNG nor JPEG.
    fn ppm(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for y in 0..h {
            for x in 0..w {
                out.extend(px(x, y));
            }
        }
        out
    }

    /// A Windows BMP (`BITMAPINFOHEADER`) of `w × h` pixels: `bits` per pixel, `compression`, and
    /// `data` as its pixel data (rows bottom-up, each padded to 4 bytes).
    fn bmp(w: i32, h: i32, bits: u16, compression: u32, data: &[u8]) -> Vec<u8> {
        let size = |n: usize| u32::try_from(n).unwrap().to_le_bytes();
        let mut out = b"BM".to_vec();
        out.extend(size(54 + data.len())); // file size
        out.extend([0; 4]); // reserved
        out.extend(54_u32.to_le_bytes()); // pixel data offset
        out.extend(40_u32.to_le_bytes()); // info header size
        out.extend(w.to_le_bytes());
        out.extend(h.to_le_bytes());
        out.extend(1_u16.to_le_bytes()); // planes
        out.extend(bits.to_le_bytes());
        out.extend(compression.to_le_bytes());
        out.extend(size(data.len()));
        out.extend([0; 16]); // resolution and palette counts
        out.extend(data);
        out
    }

    /// A 24-bit BMP of `w × h` pixels from `px(x, y)`.
    fn bmp24(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut data = Vec::new();
        for y in (0..h).rev() {
            for x in 0..w {
                let [r, g, b] = px(x, y);
                data.extend([b, g, r]);
            }
            data.resize(data.len().next_multiple_of(4), 0);
        }
        bmp(
            i32::try_from(w).unwrap(),
            i32::try_from(h).unwrap(),
            24,
            0,
            &data,
        )
    }

    /// A v2 display RGB profile: sRGB's D50 primaries and a gamma 1.0 curve on every channel, so a
    /// stored 128 means half the light, not sRGB's 22 %.
    fn linear_icc() -> Vec<u8> {
        let s15 = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
        let xyz = |x: f64, y: f64, z: f64| {
            let mut t = b"XYZ \0\0\0\0".to_vec();
            for v in [x, y, z] {
                t.extend_from_slice(&s15(v));
            }
            t
        };
        let curv = {
            let mut t = b"curv\0\0\0\0".to_vec();
            t.extend_from_slice(&1_u32.to_be_bytes());
            t.extend_from_slice(&[1, 0, 0, 0]); // u8Fixed8 1.0, padded to 4 bytes
            t
        };
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
            (b"rXYZ", xyz(0.4361, 0.2225, 0.0139)),
            (b"gXYZ", xyz(0.3851, 0.7169, 0.0971)),
            (b"bXYZ", xyz(0.1431, 0.0606, 0.7141)),
            (b"rTRC", curv.clone()),
            (b"gTRC", curv.clone()),
            (b"bTRC", curv),
        ];
        let table = 4 + 12 * tags.len();
        let mut offset = 128 + table;
        let mut entries = Vec::new();
        let mut data = Vec::new();
        for (sig, t) in &tags {
            entries.extend_from_slice(*sig);
            entries.extend_from_slice(&u32::try_from(offset).unwrap().to_be_bytes());
            entries.extend_from_slice(&u32::try_from(t.len()).unwrap().to_be_bytes());
            data.extend_from_slice(t);
            offset += t.len();
        }
        let size = u32::try_from(offset).unwrap();
        let mut head = vec![0_u8; 128];
        head[0..4].copy_from_slice(&size.to_be_bytes());
        head[8..12].copy_from_slice(&[0x02, 0x10, 0, 0]);
        head[12..16].copy_from_slice(b"mntr");
        head[16..20].copy_from_slice(b"RGB ");
        head[20..24].copy_from_slice(b"XYZ ");
        head[36..40].copy_from_slice(b"acsp");
        for (i, v) in [0.9642, 1.0, 0.8249].into_iter().enumerate() {
            head[68 + 4 * i..72 + 4 * i].copy_from_slice(&s15(v));
        }
        let mut out = head;
        out.extend_from_slice(&u32::try_from(tags.len()).unwrap().to_be_bytes());
        out.extend_from_slice(&entries);
        out.extend_from_slice(&data);
        out
    }

    /// Four 16 × 16 blocks (32 × 32 pixels) of `colours`, top-left, top-right, bottom-left,
    /// bottom-right.
    fn block_of(colours: &[[u16; 3]; 4]) -> impl Fn(u32, u32) -> Vec<u16> + '_ {
        move |x, y| colours[(y / 16 * 2 + x / 16) as usize].to_vec()
    }

    /// The image page fixture with its two strokes moved to the page's bottom-right corner, far
    /// from the image (-300..300 × 400..800).
    fn image_page_rm() -> Vec<u8> {
        let rm = RmFile::parse(&pl_format::fixtures::image_page(11)).unwrap();
        let mut out = pl_format::rm::file::HEADER.to_vec();
        for b in rm.blocks() {
            if let Some(BlockView::Line(item)) = b.view()
                && let Some(line) = &item.line
            {
                let mut moved = line.clone();
                moved.points = (0..4)
                    .map(|k| Point {
                        x: 650.0,
                        y: 1800.0 + 5.0 * k as f32,
                        ..line.points[0]
                    })
                    .collect();
                let view = BlockView::Line(LineItem {
                    envelope: item.envelope,
                    line: Some(moved),
                });
                out.extend(encode_block(&view, 0x05, 2, 2).unwrap());
                continue;
            }
            let h = b.header();
            out.extend_from_slice(&h.len.to_le_bytes());
            out.extend_from_slice(&[0, h.min_version, h.cur_version, h.kind]);
            out.extend_from_slice(b.raw());
        }
        out
    }

    /// The CPU raster (one pixel per page unit) of the image page with `asset` as its image, and
    /// the page points of the four block centres (the image fills -300..300 × 400..800).
    fn raster_with(asset: &[u8]) -> (RgbaImage, [[f32; 2]; 4]) {
        let rm = image_page_rm();
        let parsed = RmFile::parse(&rm).unwrap();
        let ink = tessellate_page(&parsed.scene().unwrap(), &PenRegistry::builtin(), 0.25, 1);
        assert_eq!(ink.images.len(), 1);
        let page = ExportPage {
            desc: PageDescriptor {
                doc: DocKey(1),
                page: PageId(uuid::Uuid::nil()),
                number: 1,
                geometry: PageGeometry::note(NOTE_W, NOTE_H),
                rm: None,
                template: None,
                background: Background::None,
            },
            rm_bytes: Some(Arc::from(rm)),
            template: None,
            text: Vec::new(),
            hide_template: false,
            anchors: Vec::new(),
            images: vec![(ink.images[0].asset, Arc::from(asset.to_vec()))],
        };
        let fonts = FontSet { files: Vec::new() };
        let img =
            render_page_cpu(&page, &PenRegistry::builtin(), &fonts, None, NOTE_W as u32).unwrap();
        let centre = |bx: f32, by: f32| [-300.0 + (bx + 0.5) * 300.0, 400.0 + (by + 0.5) * 200.0];
        (
            img,
            [
                centre(0.0, 0.0),
                centre(1.0, 0.0),
                centre(0.0, 1.0),
                centre(1.0, 1.0),
            ],
        )
    }

    fn raster_at(img: &RgbaImage, p: [f32; 2]) -> [u8; 3] {
        let i = (p[0] + NOTE_W / 2.0) as usize;
        let k = (p[1] as usize * img.width as usize + i) * 4;
        [img.data[k], img.data[k + 1], img.data[k + 2]]
    }

    fn decoded_at(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        let k = ((y * img.width + x) * 4) as usize;
        [
            img.data[k],
            img.data[k + 1],
            img.data[k + 2],
            img.data[k + 3],
        ]
    }

    fn decoded(bytes: &[u8]) -> RgbaImage {
        match decode_asset(bytes, MAX_ASSET_PIXELS) {
            DecodedAsset::Image(img) => img,
            other => panic!("not decoded: {other:?}"),
        }
    }

    /// The decoded block centres equal the CPU raster's (opaque assets drawn on white).
    fn assert_parity(bytes: &[u8]) -> [[u8; 3]; 4] {
        let dec = decoded(bytes);
        assert_eq!((dec.width, dec.height), (32, 32));
        let (raster, centres) = raster_with(bytes);
        let mut out = [[0; 3]; 4];
        for (k, (bx, by)) in [(0, 0), (1, 0), (0, 1), (1, 1)].into_iter().enumerate() {
            let d = decoded_at(&dec, bx * 16 + 8, by * 16 + 8);
            assert_eq!(d[3], 255, "opaque");
            let r = raster_at(&raster, centres[k]);
            for c in 0..3 {
                assert!(
                    d[c].abs_diff(r[c]) <= 1,
                    "block {k}: decoded {d:?}, CPU raster {r:?}"
                );
            }
            out[k] = [d[0], d[1], d[2]];
        }
        out
    }

    const COLOURS: [[u16; 3]; 4] = [[128, 128, 128], [200, 40, 40], [40, 160, 60], [30, 60, 220]];

    #[test]
    fn an_icc_tagged_png_is_colour_managed_as_the_raster_does() {
        let mut iccp = b"linear\0\0".to_vec(); // name, separator, compression method 0
        iccp.extend(zlib(&linear_icc()));
        let tagged = png(32, 32, 8, 2, &[(b"iCCP", iccp)], block_of(&COLOURS));
        let got = assert_parity(&tagged);
        // The profile is applied: a stored 128 of a linear profile is much lighter in DeviceRGB.
        assert!(
            got[0].iter().all(|&v| v > 160),
            "linear 128 in DeviceRGB: {:?}",
            got[0]
        );
        // Positive control: the same pixels untagged decode as stored.
        let plain = assert_parity(&png(32, 32, 8, 2, &[], block_of(&COLOURS)));
        assert_eq!(plain[0], [128, 128, 128]);
        assert_eq!(plain[1], [200, 40, 40]);
    }

    #[test]
    fn a_gama_tagged_png_is_drawn_unchanged_as_the_raster_does() {
        // MuPDF reads iCCP, not gAMA: a gamma 1.0 gAMA chunk changes nothing, here as in the
        // export (the "unchanged" case).
        let gama = png(
            32,
            32,
            8,
            2,
            &[(b"gAMA", 100_000_u32.to_be_bytes().to_vec())],
            block_of(&COLOURS),
        );
        let got = assert_parity(&gama);
        assert_eq!(got[0], [128, 128, 128]);
        assert_eq!(got[3], [30, 60, 220]);
    }

    #[test]
    fn a_cmyk_jpeg_is_converted_as_the_raster_does() {
        let mut cmyk = Pixmap::new_with_w_h(&Colorspace::device_cmyk(), 32, 32, false).unwrap();
        let inks: [[u8; 4]; 4] = [
            [0, 0, 0, 128],
            [0, 200, 200, 30],
            [200, 0, 200, 40],
            [220, 160, 0, 20],
        ];
        {
            let stride = usize::try_from(cmyk.stride()).unwrap();
            let s = cmyk.samples_mut();
            for y in 0..32_usize {
                for x in 0..32_usize {
                    let k = y * stride + x * 4;
                    s[k..k + 4].copy_from_slice(&inks[y / 16 * 2 + x / 16]);
                }
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cmyk.jpg");
        cmyk.save_as_jpeg(path.to_str().unwrap(), 95).unwrap();
        let jpeg = std::fs::read(&path).unwrap();
        let image = Image::from_bytes(&jpeg).unwrap();
        assert_eq!(image.n(), 4, "the fixture is a CMYK JPEG");
        let got = assert_parity(&jpeg);
        // Converted, not read as RGB: the cyan-free, magenta-yellow block comes out red.
        assert!(
            got[1][0] > got[1][1] + 60 && got[1][0] > got[1][2] + 60,
            "{:?}",
            got[1]
        );
    }

    #[test]
    fn a_16_bit_png_is_drawn_as_the_raster_does() {
        let wide: [[u16; 3]; 4] = [
            [0x8000, 0x8000, 0x8000],
            [0xC8FF, 0x2800, 0x2800],
            [0x2800, 0xA000, 0x3C00],
            [0x1E00, 0x3C00, 0xDC00],
        ];
        let deep = png(32, 32, 16, 2, &[], block_of(&wide));
        let got = assert_parity(&deep);
        assert_eq!(got[0], [128, 128, 128]);
    }

    #[test]
    fn translucent_pixels_come_out_premultiplied() {
        let rgba = png(32, 32, 8, 6, &[], |_, _| vec![200, 100, 50, 128]);
        let got = decoded_at(&decoded(&rgba), 5, 5);
        assert_eq!(got[3], 128);
        for (c, straight) in [200_u16, 100, 50].into_iter().enumerate() {
            let premultiplied = (straight * 128 + 127) / 255;
            assert!(u16::from(got[c]).abs_diff(premultiplied) <= 1, "{got:?}");
        }
    }

    #[test]
    fn an_asset_past_its_bound_is_refused_from_its_header() {
        // A header that declares 8193 × 8192 (one row past MAX_ASSET_PIXELS) and data that would
        // not decode: refused before any decoding.
        let mut ihdr = 8193_u32.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&8192_u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut huge = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut huge, b"IHDR", &ihdr);
        chunk(&mut huge, b"IDAT", &zlib(&[0; 16]));
        chunk(&mut huge, b"IEND", &[]);
        assert!(matches!(
            decode_asset(&huge, u64::MAX),
            DecodedAsset::TooLarge {
                width: 8193,
                height: 8192
            }
        ));
        // The caller's bound: 32 × 32 is 1,024 pixels.
        let small = png(32, 32, 8, 2, &[], block_of(&COLOURS));
        assert!(matches!(
            decode_asset(&small, 1_023),
            DecodedAsset::TooLarge {
                width: 32,
                height: 32
            }
        ));
        // Positive control: exactly the bound decodes.
        assert!(matches!(
            decode_asset(&small, 1_024),
            DecodedAsset::Image(_)
        ));
        assert!(matches!(
            decode_asset(b"not an image", u64::MAX),
            DecodedAsset::NotAnImage
        ));
    }

    /// The block colours of [`COLOURS`] as 8-bit pixels.
    fn block_rgb(x: u32, y: u32) -> [u8; 3] {
        COLOURS[(y / 16 * 2 + x / 16) as usize].map(|v| u8::try_from(v).unwrap())
    }

    #[test]
    fn an_asset_neither_png_nor_jpeg_is_never_decoded() {
        for (what, bytes) in [
            ("PPM", ppm(32, 32, block_rgb)),
            ("BMP", bmp24(32, 32, block_rgb)),
        ] {
            // MuPDF reads it: it picks its decoder by the first bytes.
            let image = Image::from_bytes(&bytes).unwrap();
            assert_eq!((image.width(), image.height()), (32, 32), "{what}");
            let got = decode_asset(&bytes, MAX_ASSET_PIXELS);
            assert!(matches!(got, DecodedAsset::NotAnImage), "{what}: {got:?}");
        }
        // Positive control: the same pixels as a PNG decode.
        let png = png(32, 32, 8, 2, &[], block_of(&COLOURS));
        assert_eq!(decoded_at(&decoded(&png), 24, 8), [200, 40, 40, 255]);
    }

    #[test]
    fn damaged_never_decodes_an_image_neither_png_nor_jpeg() {
        // A BMP that wraps a "PNG" that is not one: MuPDF reads its header, then fails its pixels.
        // `damaged` would say so if it decoded it.
        let wrapped = bmp(2, 2, 0, 5, b"no PNG in here, only bytes");
        let image = Image::from_bytes(&wrapped).unwrap();
        assert_eq!((image.width(), image.height()), (2, 2));
        assert!(image.to_pixmap().is_err(), "MuPDF fails its pixels");
        assert!(!damaged(&wrapped), "never decoded");
        assert!(!damaged(&ppm(2, 2, |_, _| [9, 9, 9])));
        // Positive control: a PNG whose header promises 32 rows and whose data holds 16 is damaged.
        let mut ihdr = 32_u32.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&32_u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut short = PNG_SIGNATURE.to_vec();
        chunk(&mut short, b"IHDR", &ihdr);
        chunk(&mut short, b"IDAT", &zlib(&[0; 16 * (1 + 32 * 3)]));
        chunk(&mut short, b"IEND", &[]);
        assert!(Image::from_bytes(&short).is_ok(), "its header reads");
        assert!(damaged(&short));
        assert!(!damaged(&png(32, 32, 8, 2, &[], block_of(&COLOURS))));
    }

    #[test]
    fn only_a_png_signature_or_a_jpeg_start_passes() {
        let png = b"\x89PNG\r\n\x1a\n";
        for (what, bytes, passes) in [
            ("PNG signature", &png[..], true),
            (
                "PNG signature and more",
                &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..],
                true,
            ),
            ("JPEG start", &[0xFF, 0xD8, 0xFF][..], true),
            (
                "JPEG start and more",
                &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10][..],
                true,
            ),
            ("empty", &[][..], false),
            ("1 byte", &[0x89][..], false),
            ("4 bytes of a PNG signature", &png[..4], false),
            ("7 bytes of a PNG signature", &png[..7], false),
            (
                "a PNG signature's last byte wrong",
                &b"\x89PNG\r\n\x1a\r"[..],
                false,
            ),
            ("FF D8 without its third byte", &[0xFF, 0xD8][..], false),
            ("FF D8 then not FF", &[0xFF, 0xD8, 0x00, 0xE0][..], false),
            ("BMP", &b"BM\x36\0\0\0\0\0"[..], false),
            ("GIF", &b"GIF89a"[..], false),
            ("TIFF, little-endian", &b"II*\0"[..], false),
            ("TIFF, big-endian", &b"MM\0*"[..], false),
            (
                "JPEG 2000",
                &[0x00, 0x00, 0x00, 0x0C, 0x6A, 0x50, 0x20, 0x20][..],
                false,
            ),
            ("JPEG 2000 codestream", &[0xFF, 0x4F, 0xFF, 0x51][..], false),
            ("JBIG2", &[0x97, 0x4A, 0x42, 0x32][..], false),
            ("PSD", &b"8BPS"[..], false),
            ("PNM", &b"P6"[..], false),
            ("JPEG XR", &b"II\xBC"[..], false),
        ] {
            assert_eq!(is_png_or_jpeg(bytes), passes, "{what}");
        }
    }
}
