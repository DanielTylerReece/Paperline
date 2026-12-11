// SPDX-License-Identifier: AGPL-3.0-or-later
//! Calibration capture (Task F5a; spec §8.5 calibration plan step 4, §20 Q32): turns the tablet's
//! own rendering of a calibration page into the calibration PNG of its pair (`page-NN.png` beside
//! `page-NN.rm`), one pixel per page unit, 1404 × 1872.
//!
//! ```text
//! cargo run -p pl-render --example calib_fb -- <in.raw|in.png> <out.png> \
//!     --format <gray8|gray16le|gray16be|rgb565le|bgra8888|rgba8888|png> \
//!     [--width 1404] [--height 1872] [--stride <bytes>] [--rotate 0|90|180|270] [--offset <bytes>]
//! cargo run -p pl-render --example calib_fb -- --probe [--offset <bytes>] <in.raw> <out-dir>
//! ```
//!
//! - Route (b), a raw framebuffer from `scripts/calib/fb-capture.sh`: `--width` × `--height`
//!   pixels of `--format` (`gray16le` and `gray16be` keep the high byte; `rgb565le` expands each
//!   channel to 8 bits; alpha is ignored, the page is opaque), rows `--stride` bytes apart (default:
//!   the row's own size), turned `--rotate` degrees clockwise, starting `--offset` bytes into the
//!   input (default 0; at most 999,999,999). A capture from `fb-capture.sh` already starts at its
//!   own `--offset`: give `calib_fb` an offset only to try another start within the same capture,
//!   as far as its spare bytes at the end allow (a too-short input is refused). Where the framebuffer sits and its format
//!   depend on the tablet software version `[I]`: `--probe` writes every candidate,
//!   `<out-dir>/<format>-<w>x<h>-r<rot>.png` for each raw format, 1404 × 1872 and 1872 × 1404,
//!   rotations 0 and 90 (default stride), skipping those the input is too short for; the one that
//!   shows the page upright names `--format`, the size and `--rotate`.
//! - Route (a), the tablet's own PNG export: `--format png` decodes it (grey or colour,
//!   transparency over white paper) and only checks its size.
//!
//! Every PNG written is RGBA at 8 bits with no ancillary chunk. Anything but a probe image must be
//! 1404 × 1872, else nothing is written and the size found is named. The input is read only as far
//! as the conversion needs (a probe at most 1404 × 1872 × 4 bytes after the offset), so an endless
//! input such as `/dev/zero` is fine; the bytes before the offset are skipped (sought past in a
//! file, read and dropped from a device). Messages name no path. Exit 1 on a refusal, 2 on a usage error.

#[path = "../tests/support/calib_tools.rs"]
mod calib_tools;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::ExitCode;

use pl_render::export::RgbaImage;

/// The calibration page: one pixel per page unit of a note page.
const PAGE: (u32, u32) = (1404, 1872);
/// The longest side accepted for a raw framebuffer (far above any tablet's).
const MAX_SIDE: u32 = 8192;
/// The most bytes a raw framebuffer may need: 8192 × 8192 at 4 bytes a pixel.
const MAX_RAW: u64 = 256 << 20;
/// The most bytes read from a PNG input (a 1404 × 1872 page is a few MiB).
const MAX_PNG_INPUT: u64 = 64 << 20;
/// The largest `--offset`, as `fb-capture.sh` allows it (nine decimal digits).
const MAX_OFFSET: u64 = 999_999_999;

/// A raw framebuffer pixel format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// One byte of grey.
    Gray8,
    /// 16-bit grey, little-endian: the high byte is kept.
    Gray16Le,
    /// 16-bit grey, big-endian: the high byte (the first) is kept.
    Gray16Be,
    /// RGB 5-6-5, little-endian.
    Rgb565Le,
    /// Blue, green, red, alpha.
    Bgra8888,
    /// Red, green, blue, alpha.
    Rgba8888,
}

impl Format {
    /// Every raw format, in probe order.
    const ALL: [Format; 6] = [
        Format::Gray8,
        Format::Gray16Le,
        Format::Gray16Be,
        Format::Rgb565Le,
        Format::Bgra8888,
        Format::Rgba8888,
    ];

    /// The command-line and probe-file name.
    fn name(self) -> &'static str {
        match self {
            Format::Gray8 => "gray8",
            Format::Gray16Le => "gray16le",
            Format::Gray16Be => "gray16be",
            Format::Rgb565Le => "rgb565le",
            Format::Bgra8888 => "bgra8888",
            Format::Rgba8888 => "rgba8888",
        }
    }

    fn bytes_per_pixel(self) -> u32 {
        match self {
            Format::Gray8 => 1,
            Format::Gray16Le | Format::Gray16Be | Format::Rgb565Le => 2,
            Format::Bgra8888 | Format::Rgba8888 => 4,
        }
    }

    /// The opaque RGBA of one pixel's bytes (`px` holds exactly [`Format::bytes_per_pixel`]).
    fn rgba(self, px: &[u8]) -> [u8; 4] {
        match (self, px) {
            (Format::Gray8, &[g]) | (Format::Gray16Le, &[_, g]) | (Format::Gray16Be, &[g, _]) => {
                [g, g, g, 255]
            }
            (Format::Rgb565Le, &[lo, hi]) => {
                let v = u16::from_le_bytes([lo, hi]);
                let (r, g, b) = ((v >> 11) & 0x1f, (v >> 5) & 0x3f, v & 0x1f);
                [
                    ((r << 3) | (r >> 2)) as u8,
                    ((g << 2) | (g >> 4)) as u8,
                    ((b << 3) | (b >> 2)) as u8,
                    255,
                ]
            }
            (Format::Bgra8888, &[b, g, r, _]) => [r, g, b, 255],
            (Format::Rgba8888, &[r, g, b, _]) => [r, g, b, 255],
            _ => [0, 0, 0, 255],
        }
    }
}

/// Where a framebuffer's pixels are: checked before any byte is read.
struct Layout {
    /// Bytes per pixel.
    bpp: u64,
    /// Bytes from one row's start to the next.
    stride: u64,
    /// Bytes the framebuffer spans: every row but the last at `stride`, the last row's own bytes.
    needed: u64,
    /// The image's size after the rotation.
    out: (u32, u32),
}

/// The [`Layout`] of `width` × `height` pixels of `format`, rows `stride` bytes apart (default:
/// one row's bytes), turned `rotate` degrees clockwise. Refuses a side of 0 or over 8,192 pixels,
/// a stride shorter than a row, a span over 256 MiB, and a rotation other than 0, 90, 180 or 270.
fn layout(
    format: Format,
    width: u32,
    height: u32,
    stride: Option<u32>,
    rotate: u16,
) -> Result<Layout, String> {
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(format!(
            "a framebuffer of {width} x {height} pixels is refused (1 to {MAX_SIDE} a side)"
        ));
    }
    let out = match rotate {
        0 | 180 => (width, height),
        90 | 270 => (height, width),
        r => return Err(format!("a rotation of {r} is not 0, 90, 180 or 270")),
    };
    let bpp = u64::from(format.bytes_per_pixel());
    let row = u64::from(width) * bpp;
    let stride = stride.map_or(row, u64::from);
    if stride < row {
        return Err(format!(
            "a stride of {stride} bytes is shorter than a row of {width} {} pixels ({row} bytes)",
            format.name()
        ));
    }
    let needed = stride * u64::from(height - 1) + row;
    if needed > MAX_RAW {
        return Err(format!(
            "the framebuffer would span {needed} bytes; at most {MAX_RAW} are read"
        ));
    }
    Ok(Layout {
        bpp,
        stride,
        needed,
        out,
    })
}

/// `raw`, a framebuffer of `width` × `height` pixels of `format` whose rows start `stride` bytes
/// apart (default: one row's bytes), as an opaque RGBA image turned `rotate` degrees clockwise
/// (90 and 270 swap the sides). The last row needs only its own bytes; bytes past the framebuffer
/// are ignored. Refuses what [`layout`] refuses and an input shorter than the framebuffer.
fn convert(
    raw: &[u8],
    format: Format,
    width: u32,
    height: u32,
    stride: Option<u32>,
    rotate: u16,
) -> Result<RgbaImage, String> {
    let l = layout(format, width, height, stride, rotate)?;
    if (raw.len() as u64) < l.needed {
        return Err(format!(
            "the input holds {} bytes; {} at {width} x {height} with a {}-byte stride needs {}",
            raw.len(),
            format.name(),
            l.stride,
            l.needed
        ));
    }
    let (out_w, out_h) = l.out;
    let mut data = Vec::with_capacity(out_w as usize * out_h as usize * 4);
    for oy in 0..out_h {
        for ox in 0..out_w {
            let (x, y) = match rotate {
                0 => (ox, oy),
                90 => (oy, height - 1 - ox),
                180 => (width - 1 - ox, height - 1 - oy),
                _ => (width - 1 - oy, ox),
            };
            let at = l.stride * u64::from(y) + u64::from(x) * l.bpp;
            let px = usize::try_from(at)
                .ok()
                .and_then(|at| raw.get(at..at + l.bpp as usize))
                .ok_or("the framebuffer runs past the input")?;
            data.extend_from_slice(&format.rgba(px));
        }
    }
    Ok(RgbaImage {
        width: out_w,
        height: out_h,
        data,
        approximated: false,
    })
}

/// A calibration PNG is one pixel per page unit: 1404 × 1872.
fn check_page_size(w: u32, h: u32) -> Result<(), String> {
    match (w, h) {
        PAGE => Ok(()),
        (1872, 1404) => Err(
            "the image is 1872 x 1404; a calibration page is 1404 x 1872 (rotate it)".to_owned(),
        ),
        _ => Err(format!(
            "the image is {w} x {h}; a calibration page is 1404 x 1872"
        )),
    }
}

/// `img` as an RGBA PNG at 8 bits with no ancillary chunk (IHDR, IDAT, IEND).
fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&img.data).map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Writes every probe candidate of `raw` into `dir` (created if missing):
/// `<format>-<w>x<h>-r<rot>.png` for each raw format, 1404 × 1872 and 1872 × 1404, rotations 0
/// and 90, at the default stride. Returns `(written, skipped)`: a candidate the input is too short
/// for is skipped.
fn probe(raw: &[u8], dir: &Path) -> Result<(usize, usize), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("cannot create the probe directory ({})", e.kind()))?;
    let (mut written, mut skipped) = (0, 0);
    for format in Format::ALL {
        for (w, h) in [PAGE, (PAGE.1, PAGE.0)] {
            for rot in [0, 90] {
                let Ok(img) = convert(raw, format, w, h, None, rot) else {
                    skipped += 1;
                    continue;
                };
                let name = format!("{}-{w}x{h}-r{rot}.png", format.name());
                std::fs::write(dir.join(name), encode_png(&img)?)
                    .map_err(|e| format!("cannot write a probe image ({})", e.kind()))?;
                written += 1;
            }
        }
    }
    Ok((written, skipped))
}

/// At most `limit` bytes of the file at `path`, starting `offset` bytes in: a regular file is
/// sought past the offset (refused when it is shorter), anything else (a device such as
/// `/dev/zero`) is read and the bytes before the offset dropped.
fn read_at_most(path: &Path, offset: u64, limit: u64) -> Result<Vec<u8>, String> {
    let read_err = |e: std::io::Error| format!("cannot read the input ({})", e.kind());
    let mut file = std::fs::File::open(path).map_err(read_err)?;
    if offset > 0 {
        let meta = file.metadata().map_err(read_err)?;
        let skipped = if meta.is_file() {
            if meta.len() >= offset {
                file.seek(SeekFrom::Start(offset)).map_err(read_err)?;
                offset
            } else {
                meta.len()
            }
        } else {
            std::io::copy(&mut (&mut file).take(offset), &mut std::io::sink()).map_err(read_err)?
        };
        if skipped < offset {
            return Err(format!(
                "the input is shorter than the offset ({offset} bytes)"
            ));
        }
    }
    let mut out = Vec::new();
    file.take(limit).read_to_end(&mut out).map_err(read_err)?;
    Ok(out)
}

/// The parsed command line.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// `--probe [--offset <bytes>] <in.raw> <out-dir>`.
    Probe {
        raw: String,
        dir: String,
        offset: u64,
    },
    /// `<in> <out.png> --format …`: `format` `None` for `png`.
    Convert {
        input: String,
        output: String,
        format: Option<Format>,
        width: u32,
        height: u32,
        stride: Option<u32>,
        rotate: u16,
        offset: u64,
    },
}

const USAGE: &str = "usage: calib_fb <in.raw|in.png> <out.png> --format <gray8|gray16le|gray16be|rgb565le|bgra8888|rgba8888|png> [--width 1404] [--height 1872] [--stride <bytes>] [--rotate 0|90|180|270] [--offset <bytes>]\n       calib_fb --probe [--offset <bytes>] <in.raw> <out-dir>";

/// An `--offset` value, read exactly as `fb-capture.sh` reads it: ASCII digits only, no sign, no
/// leading zero, at most nine digits (0 to [`MAX_OFFSET`]).
fn offset_value(v: &str) -> Result<u64, String> {
    let plain = (1..=9).contains(&v.len())
        && v.bytes().all(|b| b.is_ascii_digit())
        && (v == "0" || !v.starts_with('0'));
    plain
        .then(|| v.parse::<u64>().ok())
        .flatten()
        .filter(|o| *o <= MAX_OFFSET)
        .ok_or_else(|| {
            format!(
                "--offset takes a byte count, 0 to {MAX_OFFSET} in decimal (no sign, no leading \
                 zero), not {v:?}"
            )
        })
}

fn parse(args: &[String]) -> Result<Command, String> {
    if args.first().is_some_and(|a| a == "--probe") {
        return match args {
            [_, raw, dir] => Ok(Command::Probe {
                raw: raw.clone(),
                dir: dir.clone(),
                offset: 0,
            }),
            [_, flag, value, raw, dir] if flag == "--offset" => Ok(Command::Probe {
                raw: raw.clone(),
                dir: dir.clone(),
                offset: offset_value(value)?,
            }),
            _ => Err("--probe takes [--offset <bytes>] <in.raw> <out-dir>".to_owned()),
        };
    }
    let (mut positional, mut format, mut raw_options) = (Vec::new(), None, false);
    let (mut width, mut height, mut stride, mut rotate) = (PAGE.0, PAGE.1, None, 0_u16);
    let mut offset = 0;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let number = |name: &str, v: String| -> Result<u32, String> {
            v.parse::<u32>()
                .map_err(|_| format!("{name} takes a whole number, not {v:?}"))
        };
        match arg.as_str() {
            "--format" => {
                let v = value("--format")?;
                format = Some(match v.as_str() {
                    "png" => None,
                    other => Some(
                        Format::ALL
                            .into_iter()
                            .find(|f| f.name() == other)
                            .ok_or_else(|| format!("unknown format {other:?}"))?,
                    ),
                });
            }
            "--width" => (width, raw_options) = (number("--width", value("--width")?)?, true),
            "--height" => (height, raw_options) = (number("--height", value("--height")?)?, true),
            "--stride" => {
                (stride, raw_options) = (Some(number("--stride", value("--stride")?)?), true);
            }
            "--rotate" => {
                let v = number("--rotate", value("--rotate")?)?;
                rotate = u16::try_from(v)
                    .map_err(|_| format!("a rotation of {v} is not 0, 90, 180 or 270"))?;
                raw_options = true;
            }
            "--offset" => {
                (offset, raw_options) = (offset_value(&value("--offset")?)?, true);
            }
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ => positional.push(arg.clone()),
        }
    }
    let Some(format) = format else {
        return Err("--format is required".to_owned());
    };
    if format.is_none() && raw_options {
        return Err(
            "--width, --height, --stride, --rotate and --offset apply to raw input only".to_owned(),
        );
    }
    let [input, output] = <[String; 2]>::try_from(positional)
        .map_err(|_| "give one input and one output".to_owned())?;
    Ok(Command::Convert {
        input,
        output,
        format,
        width,
        height,
        stride,
        rotate,
        offset,
    })
}

/// Runs `command`; the line to print.
fn run(command: Command) -> Result<String, String> {
    match command {
        Command::Probe { raw, dir, offset } => {
            let limit = u64::from(PAGE.0) * u64::from(PAGE.1) * 4;
            let bytes = read_at_most(Path::new(&raw), offset, limit)?;
            let (written, skipped) = probe(&bytes, Path::new(&dir))?;
            Ok(format!(
                "calib-fb: probe: {written} candidate images written ({skipped} skipped: the input is too short for them)"
            ))
        }
        Command::Convert {
            input,
            output,
            format,
            width,
            height,
            stride,
            rotate,
            offset,
        } => {
            let img = match format {
                None => {
                    calib_tools::decode_rgba(&read_at_most(Path::new(&input), 0, MAX_PNG_INPUT)?)?
                }
                Some(f) => {
                    let raw = read_at_most(
                        Path::new(&input),
                        offset,
                        layout(f, width, height, stride, rotate)?.needed,
                    )?;
                    convert(&raw, f, width, height, stride, rotate)?
                }
            };
            check_page_size(img.width, img.height)?;
            std::fs::write(&output, encode_png(&img)?)
                .map_err(|e| format!("cannot write the output ({})", e.kind()))?;
            Ok("calib-fb: wrote a 1404 x 1872 calibration page".to_owned())
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(a) => a,
        Err(_) => {
            eprintln!("calib-fb: arguments must be UTF-8\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let command = match parse(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("calib-fb: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("calib-fb: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray16le_takes_the_high_byte_and_rgb565_expands_to_8_bits() {
        let g = convert(&[0x00, 0xFF, 0x00, 0x80], Format::Gray16Le, 2, 1, None, 0).unwrap();
        assert_eq!(
            &g.data[..8],
            &[0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x80, 0x80, 0xFF]
        );
        let c = convert(&[0x00, 0xF8, 0xE0, 0x07], Format::Rgb565Le, 2, 1, None, 0).unwrap();
        assert_eq!(
            &c.data[..8],
            &[0xFF, 0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF]
        );
    }

    #[test]
    fn a_stride_skips_padding_and_rotation_turns_the_image() {
        // 2 x 2 gray8 with a 4-byte stride; rotate 90 clockwise: (0,0) <- (0,1).
        let img = convert(&[1, 2, 0, 0, 3, 4, 0, 0], Format::Gray8, 2, 2, Some(4), 90).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        let px = |x: usize, y: usize| img.data[(y * 2 + x) * 4];
        assert_eq!((px(0, 0), px(1, 0), px(0, 1), px(1, 1)), (3, 1, 4, 2));
    }

    #[test]
    fn short_input_is_refused() {
        assert!(convert(&[0; 3], Format::Bgra8888, 1, 1, None, 0).is_err());
    }

    #[test]
    fn a_png_must_be_one_pixel_per_page_unit() {
        assert_eq!(check_page_size(1404, 1872), Ok(()));
        assert_eq!(
            check_page_size(1872, 1404),
            Err(
                "the image is 1872 x 1404; a calibration page is 1404 x 1872 (rotate it)"
                    .to_owned()
            )
        );
        assert!(check_page_size(702, 936).is_err());
    }

    /// The grey of pixel `(x, y)` of `img` (its red byte), checking the pixel is grey and opaque.
    fn grey(img: &RgbaImage, x: u32, y: u32) -> u8 {
        let i = ((y * img.width + x) * 4) as usize;
        let p = &img.data[i..i + 4];
        assert_eq!((p[0], p[3]), (p[1], 255), "({x}, {y}) is opaque grey");
        assert_eq!(p[1], p[2], "({x}, {y}) is grey");
        p[0]
    }

    #[test]
    fn colour_formats_keep_their_channel_order_and_the_page_is_opaque() {
        let b = convert(&[10, 20, 30, 0], Format::Bgra8888, 1, 1, None, 0).unwrap();
        assert_eq!(b.data, [30, 20, 10, 255]);
        let r = convert(&[10, 20, 30, 7], Format::Rgba8888, 1, 1, None, 0).unwrap();
        assert_eq!(r.data, [10, 20, 30, 255]);
        let g = convert(&[0x42], Format::Gray8, 1, 1, None, 0).unwrap();
        assert_eq!(g.data, [0x42, 0x42, 0x42, 255]);
        // RGB565 0x7BEF: 15/31, 31/63, 15/31 expand by bit replication to 0x7B, 0x7D, 0x7B.
        let m = convert(&[0xEF, 0x7B], Format::Rgb565Le, 1, 1, None, 0).unwrap();
        assert_eq!(m.data, [0x7B, 0x7D, 0x7B, 255]);
        assert!(!b.approximated && !r.approximated && !g.approximated && !m.approximated);
    }

    #[test]
    fn every_rotation_turns_clockwise_and_swaps_the_sides() {
        // 3 x 2: rows [1 2 3] and [4 5 6].
        let raw = [1, 2, 3, 4, 5, 6];
        let rows = |img: &RgbaImage| -> Vec<Vec<u8>> {
            (0..img.height)
                .map(|y| (0..img.width).map(|x| grey(img, x, y)).collect())
                .collect()
        };
        let r0 = convert(&raw, Format::Gray8, 3, 2, None, 0).unwrap();
        assert_eq!(rows(&r0), [vec![1, 2, 3], vec![4, 5, 6]]);
        let r90 = convert(&raw, Format::Gray8, 3, 2, None, 90).unwrap();
        assert_eq!((r90.width, r90.height), (2, 3));
        assert_eq!(rows(&r90), [vec![4, 1], vec![5, 2], vec![6, 3]]);
        let r180 = convert(&raw, Format::Gray8, 3, 2, None, 180).unwrap();
        assert_eq!(rows(&r180), [vec![6, 5, 4], vec![3, 2, 1]]);
        let r270 = convert(&raw, Format::Gray8, 3, 2, None, 270).unwrap();
        assert_eq!((r270.width, r270.height), (2, 3));
        assert_eq!(rows(&r270), [vec![3, 6], vec![2, 5], vec![1, 4]]);
        assert!(convert(&raw, Format::Gray8, 3, 2, None, 45).is_err());
    }

    #[test]
    fn the_last_row_needs_no_padding_but_a_short_stride_zero_size_or_short_row_is_refused() {
        // 2 x 2 gray16le with a 6-byte stride: the last row needs only its 4 bytes.
        let raw = [0, 1, 0, 2, 9, 9, 0, 3, 0, 4];
        let img = convert(&raw, Format::Gray16Le, 2, 2, Some(6), 0).unwrap();
        assert_eq!(
            (
                grey(&img, 0, 0),
                grey(&img, 1, 0),
                grey(&img, 0, 1),
                grey(&img, 1, 1)
            ),
            (1, 2, 3, 4)
        );
        let short = convert(&raw[..9], Format::Gray16Le, 2, 2, Some(6), 0).unwrap_err();
        assert!(short.contains("needs 10"), "{short}");
        let stride = convert(&raw, Format::Gray16Le, 2, 2, Some(3), 0).unwrap_err();
        assert!(stride.contains("stride"), "{stride}");
        assert!(convert(&[], Format::Gray8, 0, 1, None, 0).is_err());
        assert!(convert(&[], Format::Gray8, 1, 0, None, 0).is_err());
        assert!(convert(&[0; 8], Format::Gray8, 100_000, 1, None, 0).is_err());
    }

    #[test]
    fn written_pngs_are_rgba8_with_no_ancillary_chunk() {
        let img = convert(&[1, 2, 3, 4, 5, 6], Format::Gray8, 3, 2, None, 0).unwrap();
        let png = encode_png(&img).unwrap();
        let mut chunks = Vec::new();
        let mut at = 8;
        while at + 8 <= png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            chunks.push(String::from_utf8_lossy(&png[at + 4..at + 8]).into_owned());
            at += 12 + len;
        }
        assert_eq!(chunks, ["IHDR", "IDAT", "IEND"]);
        // Colour type 6 (RGBA) at 8 bits.
        assert_eq!((png[24], png[25]), (8, 6));
        assert_eq!(calib_tools::decode_rgba(&png).unwrap(), img);
    }

    #[test]
    fn the_probe_writes_every_format_and_orientation_the_input_holds() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("probe");
        // Enough for every 1-byte and 2-byte candidate, not for the 4-byte ones.
        let raw = vec![0x80; 1404 * 1872 * 2];
        assert_eq!(probe(&raw, &out), Ok((16, 8)));
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let mut want = Vec::new();
        for f in ["gray16be", "gray16le", "gray8", "rgb565le"] {
            for size in ["1404x1872", "1872x1404"] {
                for rot in ["r0", "r90"] {
                    want.push(format!("{f}-{size}-{rot}.png"));
                }
            }
        }
        want.sort();
        assert_eq!(names, want);
        let upright = std::fs::read(out.join("gray8-1872x1404-r90.png")).unwrap();
        let img = calib_tools::decode_rgba(&upright).unwrap();
        assert_eq!((img.width, img.height), (1404, 1872));
        assert!(img.data.chunks(4).all(|p| p == [0x80, 0x80, 0x80, 255]));
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_command_line_takes_the_documented_forms_and_nothing_else() {
        assert_eq!(
            parse(&args(&["a.raw", "a.png", "--format", "gray8"])),
            Ok(Command::Convert {
                input: "a.raw".into(),
                output: "a.png".into(),
                format: Some(Format::Gray8),
                width: 1404,
                height: 1872,
                stride: None,
                rotate: 0,
                offset: 0,
            })
        );
        assert_eq!(
            parse(&args(&[
                "--format", "rgb565le", "--width", "1872", "a.raw", "--height", "1404", "--stride",
                "3840", "--rotate", "270", "a.png", "--offset", "4705256"
            ])),
            Ok(Command::Convert {
                input: "a.raw".into(),
                output: "a.png".into(),
                format: Some(Format::Rgb565Le),
                width: 1872,
                height: 1404,
                stride: Some(3840),
                rotate: 270,
                offset: 4705256,
            })
        );
        assert!(matches!(
            parse(&args(&["t.png", "o.png", "--format", "png"])),
            Ok(Command::Convert { format: None, .. })
        ));
        assert_eq!(
            parse(&args(&["--probe", "a.raw", "dir"])),
            Ok(Command::Probe {
                raw: "a.raw".into(),
                dir: "dir".into(),
                offset: 0,
            })
        );
        assert_eq!(
            parse(&args(&["--probe", "--offset", "8", "a.raw", "dir"])),
            Ok(Command::Probe {
                raw: "a.raw".into(),
                dir: "dir".into(),
                offset: 8,
            })
        );
        assert!(matches!(
            parse(&args(&[
                "a.raw",
                "a.png",
                "--format",
                "gray16be",
                "--offset",
                "999999999"
            ])),
            Ok(Command::Convert {
                format: Some(Format::Gray16Be),
                offset: 999_999_999,
                ..
            })
        ));
        for (bad, why) in [
            (&["a.raw", "a.png"][..], "--format is required"),
            (&["a.raw", "a.png", "--format", "yuv"], "unknown format"),
            (&["a.raw", "a.png", "--format"], "--format needs a value"),
            (
                &["a.raw", "a.png", "--format", "gray8", "--width", "wide"],
                "whole number",
            ),
            (
                &["a.raw", "a.png", "--format", "gray8", "--rotate", "70000"],
                "rotation",
            ),
            (
                &["a.raw", "a.png", "--format", "gray8", "--scale", "2"],
                "unknown option",
            ),
            (&["a.raw", "--format", "gray8"], "one input and one output"),
            (
                &["a", "b", "c", "--format", "gray8"],
                "one input and one output",
            ),
            (
                &["t.png", "o.png", "--format", "png", "--rotate", "90"],
                "raw input only",
            ),
            (&["--probe", "a.raw"], "--probe takes"),
            (&["--probe", "a.raw", "dir", "extra"], "--probe takes"),
            (&["--probe", "--offset", "8", "a.raw"], "--probe takes"),
            (
                &["--probe", "a.raw", "dir", "--offset", "8"],
                "--probe takes",
            ),
            (
                &["a.raw", "a.png", "--format", "gray8", "--offset"],
                "--offset needs a value",
            ),
            (
                &["a.raw", "a.png", "--format", "gray8", "--offset", "-1"],
                "--offset takes",
            ),
            (
                &["a.raw", "a.png", "--format", "gray8", "--offset", "0x10"],
                "--offset takes",
            ),
            (
                &[
                    "a.raw",
                    "a.png",
                    "--format",
                    "gray8",
                    "--offset",
                    "1000000000",
                ],
                "--offset takes",
            ),
            (
                &["t.png", "o.png", "--format", "png", "--offset", "8"],
                "raw input only",
            ),
        ] {
            let err = parse(&args(bad)).unwrap_err();
            assert!(err.contains(why), "{bad:?}: {err}");
        }
    }

    /// Runs a parsed command line.
    fn run_args(list: &[&str]) -> Result<String, String> {
        run(parse(&args(list))?)
    }

    #[test]
    fn a_raw_capture_and_a_tablet_png_become_calibration_pages_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        // A landscape gray8 framebuffer, 1872 x 1404, with one dark pixel at its bottom-left
        // corner and spare bytes after it (a capture is whole 4 KiB blocks).
        let mut raw = vec![0xEE; 1872 * 1404 + 4096];
        raw[1872 * 1403] = 0x10;
        std::fs::write(path("page.raw"), &raw).unwrap();
        let line = run_args(&[
            &path("page.raw"),
            &path("page.png"),
            "--format",
            "gray8",
            "--width",
            "1872",
            "--height",
            "1404",
            "--rotate",
            "90",
        ])
        .unwrap();
        assert_eq!(line, "calib-fb: wrote a 1404 x 1872 calibration page");
        let page = calib_tools::decode_rgba(&std::fs::read(path("page.png")).unwrap()).unwrap();
        assert_eq!((page.width, page.height), (1404, 1872));
        // Turned clockwise, the bottom-left corner is the top-left one.
        assert_eq!(
            (grey(&page, 0, 0), grey(&page, 1, 0), grey(&page, 0, 1)),
            (0x10, 0xEE, 0xEE)
        );

        // Unturned, it is the wrong way round: refused, nothing written.
        let err = run_args(&[
            &path("page.raw"),
            &path("sideways.png"),
            "--format",
            "gray8",
            "--width",
            "1872",
            "--height",
            "1404",
        ])
        .unwrap_err();
        assert!(err.contains("(rotate it)"), "{err}");
        assert!(!dir.path().join("sideways.png").exists());
        // Too short for the format: refused, nothing written.
        let err = run_args(&[
            &path("page.raw"),
            &path("short.png"),
            "--format",
            "bgra8888",
        ])
        .unwrap_err();
        assert!(err.contains("needs"), "{err}");
        assert!(!dir.path().join("short.png").exists());

        // Route (a): the tablet's own PNG, with a text chunk, is rewritten without it.
        let mut exported = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut exported, 1404, 1872);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.add_text_chunk("Software".to_owned(), "synthetic".to_owned())
                .unwrap();
            enc.write_header()
                .unwrap()
                .write_image_data(&vec![0xC0; 1404 * 1872 * 3])
                .unwrap();
        }
        std::fs::write(path("export.png"), &exported).unwrap();
        run_args(&[&path("export.png"), &path("out.png"), "--format", "png"]).unwrap();
        let out = std::fs::read(path("out.png")).unwrap();
        assert!(!out.windows(4).any(|w| w == b"tEXt"), "no text chunk");
        assert_eq!(
            calib_tools::decode_rgba(&out).unwrap(),
            calib_tools::decode_rgba(&exported).unwrap()
        );
        // A half-size export is refused with its size, nothing written.
        let half =
            encode_png(&convert(&vec![0; 702 * 936], Format::Gray8, 702, 936, None, 0).unwrap())
                .unwrap();
        std::fs::write(path("half.png"), half).unwrap();
        let err =
            run_args(&[&path("half.png"), &path("half-out.png"), "--format", "png"]).unwrap_err();
        assert_eq!(
            err,
            "the image is 702 x 936; a calibration page is 1404 x 1872"
        );
        assert!(!dir.path().join("half-out.png").exists());
        // A missing input names no path.
        let err =
            run_args(&[&path("absent.raw"), &path("x.png"), "--format", "gray8"]).unwrap_err();
        assert!(
            err.starts_with("cannot read the input") && !err.contains("absent"),
            "{err}"
        );
    }

    #[test]
    fn gray16be_takes_the_high_byte_first() {
        let g = convert(&[0xFF, 0x00, 0x80, 0x11], Format::Gray16Be, 2, 1, None, 0).unwrap();
        assert_eq!(g.data, [0xFF, 0xFF, 0xFF, 0xFF, 0x80, 0x80, 0x80, 0xFF]);
    }

    #[test]
    fn an_offset_skips_the_bytes_before_the_framebuffer_in_convert_and_probe() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
        let greys = |png: &str| -> Vec<u8> {
            let img = calib_tools::decode_rgba(&std::fs::read(path(png)).unwrap()).unwrap();
            assert_eq!((img.width, img.height), (1404, 1872), "{png}");
            img.data.chunks(4).map(|p| p[0]).collect()
        };
        // A gray16be page 8 bytes into the capture (a header before it, as on older tablet
        // software), the low bytes noise: the round trip must give the high bytes exactly.
        let page: Vec<u8> = (0..1404 * 1872)
            .map(|i: usize| ((i * 7 + i / 1404) % 251) as u8)
            .collect();
        let mut raw = vec![0xAB; 8];
        for (i, g) in page.iter().enumerate() {
            raw.extend_from_slice(&[*g, (i % 13) as u8]);
        }
        std::fs::write(path("page.raw"), &raw).unwrap();
        let line = run_args(&[
            &path("page.raw"),
            &path("page.png"),
            "--format",
            "gray16be",
            "--offset",
            "8",
        ])
        .unwrap();
        assert_eq!(line, "calib-fb: wrote a 1404 x 1872 calibration page");
        assert_eq!(greys("page.png"), page, "the round trip is exact");
        // Without the offset the page comes out shifted by four pixels.
        run_args(&[
            &path("page.raw"),
            &path("shifted.png"),
            "--format",
            "gray16be",
        ])
        .unwrap();
        assert_ne!(greys("shifted.png"), page);
        // The probe takes the same offset. A gray8 page after 8 header bytes holds exactly one
        // byte a pixel, so only the four gray8 candidates fit (each a debug-mode PNG encode).
        let mut gray8 = vec![0xCD; 8];
        gray8.extend_from_slice(&page);
        std::fs::write(path("gray8.raw"), &gray8).unwrap();
        let line = run_args(&[
            "--probe",
            "--offset",
            "8",
            &path("gray8.raw"),
            &path("probe"),
        ])
        .unwrap();
        assert!(
            line.starts_with("calib-fb: probe: 4 candidate images written (20 skipped"),
            "{line}"
        );
        assert_eq!(greys("probe/gray8-1404x1872-r0.png"), page);
        // An offset past the end of a file is refused, nothing written.
        let err = run_args(&[
            &path("page.raw"),
            &path("past.png"),
            "--format",
            "gray8",
            "--offset",
            "99999999",
        ])
        .unwrap_err();
        assert!(err.contains("shorter than the offset"), "{err}");
        assert!(!dir.path().join("past.png").exists());
        // A device input (endless) is read and dropped up to the offset, then read only as far as
        // the page needs.
        run_args(&[
            "/dev/zero",
            &path("zero.png"),
            "--format",
            "gray8",
            "--offset",
            "4705256",
        ])
        .unwrap();
        assert!(greys("zero.png").iter().all(|g| *g == 0));
    }

    #[test]
    fn offsets_are_read_exactly_as_fb_capture_takes_them() {
        // fb-capture.sh's rule: ASCII digits, no sign, no leading zero, at most nine digits.
        for (good, value) in [
            ("0", 0),
            ("8", 8),
            ("4705256", 4_705_256),
            ("999999999", 999_999_999),
        ] {
            assert_eq!(offset_value(good), Ok(value), "{good}");
        }
        for bad in [
            "",
            "+8",
            "008",
            "08",
            "00",
            "-1",
            "0x10",
            " 8",
            "8 ",
            "1e3",
            "8.0",
            "1000000000",
            "\u{0668}",
            "99999999999999999999999",
        ] {
            let err = offset_value(bad).unwrap_err();
            assert!(err.starts_with("--offset takes"), "{bad:?}: {err}");
        }
    }
}
