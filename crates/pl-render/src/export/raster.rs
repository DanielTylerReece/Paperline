// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shared CPU render path and the PNG/SVG writers (spec §8.10): a vector page is recorded
//! into a MuPDF display list in points, then rasterised or written as SVG. Task C10a.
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

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mupdf::{Colorspace, Device, DisplayList, Document, ImageFormat, Matrix, Pixmap, Rect};

use crate::error::RenderError;
use crate::export::{ExportJob, ExportedFile, RgbaImage};
use crate::pens::PenRegistry;
use crate::vector::device::ReplayStats;
use crate::vector::layers::MAX_MASKS;
use crate::vector::text::Fonts;
use crate::vector::{VectorPage, build, device, docs};

/// Most memory the eraser masks of one render may hold: MuPDF's draw device keeps at least 4 B per
/// pixel of the raster for each open mask (a 1 B mask plus a copy of the destination, review I1).
/// 144 MiB (controller, fix round 2b): large enough that letter and A4 pages export at 600 dpi
/// under [`MAX_RASTER_PIXELS`], which follows from it.
///
/// Not counted: the knockout group of a translucent or grained stroke and its grain mask (about
/// 11 B per pixel of that one stroke's area, never nested, freed when the stroke ends). They are
/// bounded by [`MAX_RASTER_PIXELS`] (at most about 400 MiB, transient, for a stroke covering the
/// largest raster); counting them would mean capping rasters near 10 Mi pixels, below 600 dpi on
/// a note page.
pub(crate) const MASK_BUDGET: u64 = 144 << 20;

/// Bytes MuPDF's draw device holds per raster pixel for each open mask.
const MASK_BYTES_PER_PX: u64 = 4;

/// Most pixels one raster may have, for `render_page_cpu` and PNG export alike: `MASK_BUDGET / 4`,
/// 36 Mi, so that one eraser mask over the whole raster stays within [`MASK_BUDGET`] even at mask
/// depth 1 (review, fix rounds 2 and 2b); its RGB raster and an RGBA copy stay under 252 MiB. A
/// larger request is refused with an error that says so, never scaled down. Letter and A4 pages
/// reach it near 635 and 624 dpi, a note page near 856 dpi.
pub(crate) const MAX_RASTER_PIXELS: u64 = MASK_BUDGET / MASK_BYTES_PER_PX;

/// The error for a `w × h` raster over [`MAX_RASTER_PIXELS`].
pub(crate) fn too_large(w: u64, h: u64) -> RenderError {
    RenderError::MuPdf(format!(
        "a raster of {w} × {h} pixels is over the limit of {} Mi pixels; lower the resolution",
        MAX_RASTER_PIXELS >> 20
    ))
}

/// Refuses a `w × h` raster that is empty or over [`MAX_RASTER_PIXELS`].
pub(crate) fn check_raster(w: u32, h: u32) -> Result<(), RenderError> {
    let (w, h) = (u64::from(w), u64::from(h));
    if w == 0 || h == 0 || w * h > MAX_RASTER_PIXELS {
        return Err(too_large(w, h));
    }
    Ok(())
}

/// How deep eraser masks may nest on a raster of `raster_px` pixels: as many as
/// [`MASK_BUDGET`] holds at 4 B per pixel each, at least 1 (erasers still work, the one mask
/// alone may pass the budget on the largest rasters) and at most `MAX_MASKS` (review I1). A
/// 240 px thumbnail nests 64 deep, a note page at 226 dpi 14, at 600 dpi 2.
pub(crate) fn mask_depth(raster_px: u64) -> usize {
    let per_mask = raster_px.saturating_mul(MASK_BYTES_PER_PX).max(1);
    usize::try_from(MASK_BUDGET / per_mask)
        .unwrap_or(MAX_MASKS)
        .clamp(1, MAX_MASKS)
}

/// `vp` recorded into a display list whose media box is the page in points (identity matrix).
/// `src` is the source document when `vp.needs_source()`.
pub(crate) fn record(
    vp: &VectorPage,
    fonts: &mut Fonts<'_>,
    src: Option<&Document>,
    mask_depth: usize,
) -> Result<(DisplayList, ReplayStats), RenderError> {
    let mut list = DisplayList::new(Rect::new(0.0, 0.0, vp.size_pt.0, vp.size_pt.1))?;
    // The recording device borrows the list until it is dropped (which closes it).
    let dev = Device::from_display_list(&mut list)?;
    let stats = device::replay(vp, &dev, &Matrix::IDENTITY, src, fonts, mask_depth)?;
    drop(dev);
    Ok((list, stats))
}

/// Pixels along a page edge of `extent_pt` points at `scale` pixels per point: rounded, at least
/// 1; an error when it is not finite or beyond `i32`.
pub(crate) fn edge(extent_pt: f32, scale: f32) -> Result<u32, RenderError> {
    let px = f64::from(extent_pt) * f64::from(scale);
    if !px.is_finite() || px.round() > f64::from(i32::MAX) {
        return Err(RenderError::MuPdf("raster too large".into()));
    }
    Ok(px.round().max(1.0) as u32)
}

/// The list rasterised to exactly `w × h` RGB pixels at `scale` pixels per point, white under the
/// page.
fn raster(list: &DisplayList, w: u32, h: u32, scale: f32) -> Result<Pixmap, RenderError> {
    check_raster(w, h)?;
    let big = |_| too_large(u64::from(w), u64::from(h));
    let (wi, hi) = (
        i32::try_from(w).map_err(big)?,
        i32::try_from(h).map_err(big)?,
    );
    let mut pix = Pixmap::new_with_w_h(&Colorspace::device_rgb(), wi, hi, false)?;
    pix.clear_with(255)?;
    {
        let dev = Device::from_pixmap(&pix)?;
        list.run(
            &dev,
            &Matrix::new_scale(scale, scale),
            Rect::new(0.0, 0.0, w as f32, h as f32),
        )?;
    }
    Ok(pix)
}

/// The list rasterised to `w × h` at `scale`, as opaque RGBA.
pub(crate) fn rgba(
    list: &DisplayList,
    w: u32,
    h: u32,
    scale: f32,
) -> Result<RgbaImage, RenderError> {
    let pix = raster(list, w, h, scale)?;
    let bad = || RenderError::MuPdf("unexpected pixmap format".into());
    if pix.n() != 3 || pix.width() != w || pix.height() != h {
        return Err(bad());
    }
    let stride = usize::try_from(pix.stride()).map_err(|_| bad())?;
    let row = w as usize * 3;
    let samples = pix.samples();
    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let start = y * stride;
        let src = samples.get(start..start + row).ok_or_else(bad)?;
        for rgb in src.as_chunks::<3>().0 {
            data.extend_from_slice(rgb);
            data.push(255);
        }
    }
    Ok(RgbaImage {
        width: w,
        height: h,
        data,
        approximated: false,
    })
}

/// A per-page file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageFormat {
    /// PNG at this many pixels per inch.
    Png(u32),
    /// SVG in points, text as paths.
    Svg,
}

impl PageFormat {
    fn extension(self) -> &'static str {
        match self {
            PageFormat::Png(_) => "png",
            PageFormat::Svg => "svg",
        }
    }
}

/// Writes every page of `job` as its own file beside `job.dest`: `<stem>-<NNN>.<ext>`, `NNN` the
/// 1-based page number zero-padded to at least three digits (more when there are more pages).
/// Each page is written as `<name>.part`, then `progress(done, total)` is called; `cancel` is
/// checked before each page. Only once every page is written are the `.part` files renamed to
/// their names, so cancelling or any failure leaves no new file and every file of a previous
/// export as it was (its `.part` files are removed and the error returned,
/// [`RenderError::Cancelled`] when cancelled). The source PDF is opened once, on the first page
/// that draws it, with `job.password`.
pub(crate) fn export_pages(
    job: &ExportJob,
    pens: &PenRegistry,
    progress: &dyn Fn(u32, u32),
    cancel: &AtomicBool,
    format: PageFormat,
) -> Result<Vec<ExportedFile>, RenderError> {
    if format == PageFormat::Png(0) {
        return Err(RenderError::MuPdf("dpi 0".into()));
    }
    let stem = job
        .dest
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RenderError::MuPdf("the export destination has no file name".into()))?;
    let dir = job.dest.parent().unwrap_or_else(|| Path::new(""));
    let total = u32::try_from(job.pages.len()).unwrap_or(u32::MAX);
    let digits = total.to_string().len().max(3);
    // (name, its .part, approximated), in page order.
    let mut parts: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    // The .part being written.
    let mut pending: Option<PathBuf> = None;
    let result = (|| {
        let mut fonts = Fonts::new(&job.fonts);
        let mut doc: Option<Document> = None;
        for (i, page) in job.pages.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(RenderError::Cancelled);
            }
            let vp = build(page, pens)?;
            if vp.needs_source() && doc.is_none() {
                let src = job
                    .source_pdf
                    .as_deref()
                    .ok_or_else(|| RenderError::MuPdf("source PDF missing".into()))?;
                let password = job.password.as_ref().map(|p| p.as_str());
                doc = Some(docs::open(src, password)?);
            }
            let n = i + 1;
            let name = dir.join(format!("{stem}-{n:0digits$}.{}", format.extension()));
            let mut tmp = name.clone().into_os_string();
            tmp.push(".part");
            let tmp = PathBuf::from(tmp);
            pending = Some(tmp.clone());
            let approximated = write_page(&vp, &mut fonts, doc.as_ref(), format, &tmp)?;
            pending = None;
            parts.push((name, tmp, approximated));
            progress(u32::try_from(n).unwrap_or(u32::MAX), total);
        }
        commit(&parts)
    })();
    match result {
        Ok(()) => Ok(parts
            .into_iter()
            .map(|(path, _, approximated)| ExportedFile { path, approximated })
            .collect()),
        Err(e) => {
            for (_, tmp, _) in &parts {
                let _ = std::fs::remove_file(tmp);
            }
            if let Some(tmp) = &pending {
                let _ = std::fs::remove_file(tmp);
            }
            Err(e)
        }
    }
}

/// Renames each `.part` to its name. A name that exists is first moved aside to `<name>.prev`;
/// if any step fails, the files renamed so far are put back as they were (best effort: the
/// rollback's own failures are ignored) and the error is returned; on success the moved-aside
/// files are removed. So a rename that fails midway leaves the previous export as it was
/// (review, fix round 2).
fn commit(parts: &[(PathBuf, PathBuf, bool)]) -> Result<(), RenderError> {
    let mut done: Vec<(&Path, Option<PathBuf>)> = Vec::new();
    let mut failed: Option<std::io::Error> = None;
    for (name, tmp, _) in parts {
        let backup = if std::fs::symlink_metadata(name).is_ok() {
            let mut aside = name.clone().into_os_string();
            aside.push(".prev");
            let aside = PathBuf::from(aside);
            if let Err(e) = std::fs::rename(name, &aside) {
                failed = Some(e);
                break;
            }
            Some(aside)
        } else {
            None
        };
        if let Err(e) = std::fs::rename(tmp, name) {
            if let Some(aside) = &backup {
                let _ = std::fs::rename(aside, name);
            }
            failed = Some(e);
            break;
        }
        done.push((name, backup));
    }
    match failed {
        None => {
            for aside in done.iter().filter_map(|(_, b)| b.as_ref()) {
                let _ = std::fs::remove_file(aside);
            }
            Ok(())
        }
        Some(e) => {
            for (name, backup) in done.iter().rev() {
                let _ = std::fs::remove_file(name);
                if let Some(aside) = backup {
                    let _ = std::fs::rename(aside, name);
                }
            }
            Err(e.into())
        }
    }
}

/// One page recorded and written to `path`: PNG at its dpi (eraser masks as deep as its raster
/// allows), SVG with masks [`MAX_MASKS`] deep. True when the drawing is approximated
/// (`RgbaImage::approximated`).
fn write_page(
    vp: &VectorPage,
    fonts: &mut Fonts<'_>,
    doc: Option<&Document>,
    format: PageFormat,
    path: &Path,
) -> Result<bool, RenderError> {
    let stats = match format {
        PageFormat::Png(dpi) => {
            let scale = dpi as f32 / 72.0;
            let (w, h) = (edge(vp.size_pt.0, scale)?, edge(vp.size_pt.1, scale)?);
            check_raster(w, h)?;
            let (list, stats) = record(vp, fonts, doc, mask_depth(u64::from(w) * u64::from(h)))?;
            let mut pix = raster(&list, w, h, scale)?;
            let res = i32::try_from(dpi).unwrap_or(i32::MAX);
            pix.set_resolution(res, res);
            let mut file = std::fs::File::create(path)?;
            pix.write_to(&mut file, ImageFormat::PNG)?;
            file.flush()?;
            stats
        }
        PageFormat::Svg => {
            let (list, stats) = record(vp, fonts, doc, MAX_MASKS)?;
            let svg = list.to_svg(&Matrix::IDENTITY)?;
            std::fs::write(path, svg)?;
            stats
        }
    };
    Ok(vp.truncated || stats.approximated())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_round_and_absurd_sizes_are_errors() {
        assert_eq!(edge(447.29, 702.0 / 447.29).unwrap(), 702);
        assert_eq!(edge(0.001, 1.0).unwrap(), 1, "at least one pixel");
        assert!(edge(f32::MAX, 1000.0).is_err());
        assert!(edge(f32::NAN, 1.0).is_err());
    }

    #[test]
    fn the_raster_cap_is_exactly_36_mi_pixels() {
        assert!(check_raster(6144, 6144).is_ok(), "6144² is the cap itself");
        assert!(check_raster(6144, 6145).is_err(), "one row more is over it");
        assert!(check_raster(0, 10).is_err());
    }

    #[test]
    fn mask_depth_follows_the_raster_size_within_the_budget() {
        let note = |dpi: f64| {
            let (w, h) = (
                (1404.0 * dpi / 226.0).round(),
                (1872.0 * dpi / 226.0).round(),
            );
            (w * h) as u64
        };
        assert_eq!(mask_depth(240 * 320), MAX_MASKS, "thumbnails nest fully");
        assert_eq!(MASK_BUDGET, 144 << 20, "the controller's budget");
        assert_eq!(MAX_RASTER_PIXELS, 36 << 20);
        assert_eq!(
            mask_depth(note(226.0)),
            14,
            "2.6 M pixels: 14 masks of 10.5 MB"
        );
        assert_eq!(
            mask_depth(note(600.0)),
            2,
            "18.5 M pixels: two masks of 74 MB"
        );
        assert_eq!(
            mask_depth(MAX_RASTER_PIXELS),
            1,
            "at least one, so erasers still work"
        );
        const {
            assert!(
                4 * MAX_RASTER_PIXELS <= MASK_BUDGET,
                "one mask over the largest raster fits the budget"
            )
        };
        assert_eq!(mask_depth(0), MAX_MASKS);
        for px in [240 * 320, note(226.0), note(600.0)] {
            assert!(mask_depth(px) as u64 * 4 * px <= MASK_BUDGET, "{px}");
        }
    }

    #[test]
    fn a_hostile_layer_plans_within_the_budget_at_600_dpi_and_at_the_raster_cap() {
        // Two dots, then 64 × (eraser, dot) (review I1).
        let mut is_eraser = vec![false, false];
        for _ in 0..64 {
            is_eraser.extend([true, false]);
        }
        let px600 = 3727 * 4970;
        for px in [px600, MAX_RASTER_PIXELS] {
            let depth = mask_depth(px);
            let plan = crate::vector::layers::plan_within(
                &is_eraser,
                &vec![1; is_eraser.len()],
                depth,
                u64::MAX,
            );
            let mut open = 0_usize;
            let mut deepest = 0;
            for op in &plan.ops {
                match op {
                    crate::vector::layers::Op::BeginMask(_) => {
                        open += 1;
                        deepest = deepest.max(open);
                    }
                    crate::vector::layers::Op::Pop => open -= 1,
                    crate::vector::layers::Op::Draw(_) => {}
                }
            }
            assert_eq!(
                deepest, depth,
                "{px} pixels: as deep as the budget allows, no deeper"
            );
            assert_eq!(depth, if px == px600 { 2 } else { 1 });
            assert!(
                deepest as u64 * 4 * px <= MASK_BUDGET,
                "within the budget at {px} pixels"
            );
        }
    }
}
