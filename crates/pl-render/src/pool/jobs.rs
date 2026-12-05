// SPDX-License-Identifier: AGPL-3.0-or-later
//! What a worker does for each job kind: tiles, page info, and the text jobs C4 fills. Task C2b.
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

use std::rc::Rc;
use std::sync::Arc;

use mupdf::pdf::{PdfDocument, PdfObject};
use mupdf::{Colorspace, Cookie, Device, DisplayList, Document, IRect, Matrix, Pixmap, Rect};

use crate::error::RenderError;
use crate::geom::{PdfInfo, PdfPageBox, UNITS_PER_PT};
use crate::pool::queue::{Job, JobKind};
use crate::pool::worker::{OpenDoc, PageEntry, Shared};
use crate::pool::{PooledBuffer, RenderEvent, TILE_PX, TileKey, jobs_text, level_scale};

/// A job for this page panics (test builds only), so the tests can prove per-job isolation.
#[cfg(test)]
pub(crate) const PANIC_PAGE: u32 = u32::MAX - 1;

/// Runs one job on this worker. Not inlined: the pool's bench cases measure it on the worker
/// thread (`worker: "*::pool::jobs::run"`).
#[inline(never)]
pub(crate) fn run(job: &Job, open: &mut OpenDoc, shared: &Shared) -> Result<(), RenderError> {
    #[cfg(test)]
    if job.page == PANIC_PAGE {
        panic!("a test job panicked on purpose");
    }
    match &job.kind {
        JobKind::Tiles { level, tiles } => tiles_job(job, *level, tiles, open, shared),
        JobKind::Info => {
            let info = page_info(&open.doc)?;
            shared.send(RenderEvent::Info {
                doc: job.doc,
                info: Ok(info),
            });
            Ok(())
        }
        JobKind::Text => {
            let entry = page_entry(open, job.page)?;
            let text = jobs_text::text(&entry.list, entry.bounds)?;
            shared.send(RenderEvent::Text {
                doc: job.doc,
                page: job.page,
                text: Arc::new(text),
                epoch: job.epoch.unwrap_or(0),
            });
            Ok(())
        }
        JobKind::Search(needle) => {
            let entry = page_entry(open, job.page)?;
            let quads = jobs_text::search(&entry.list, entry.bounds, needle)?;
            shared.send(RenderEvent::SearchHits {
                doc: job.doc,
                page: job.page,
                quads,
                epoch: job.epoch.unwrap_or(0),
            });
            Ok(())
        }
        JobKind::Links => {
            let page = open.doc.load_page(page_index(job.page)?)?;
            let bounds = page.bounds()?;
            let links = jobs_text::links(&page, bounds)?;
            shared.send(RenderEvent::Links {
                doc: job.doc,
                page: job.page,
                links,
            });
            Ok(())
        }
    }
}

/// MuPDF's page number for `page`.
fn page_index(page: u32) -> Result<i32, RenderError> {
    i32::try_from(page).map_err(|_| RenderError::MuPdf("page index".into()))
}

/// The page's display list (annotations included, as every viewer shows them) and bounds, from
/// the document's LRU or freshly recorded into it.
fn page_entry(open: &mut OpenDoc, page: u32) -> Result<Rc<PageEntry>, RenderError> {
    if let Some(entry) = open.lists.get(&page) {
        return Ok(Rc::clone(entry));
    }
    let p = open.doc.load_page(page_index(page)?)?;
    let bounds = p.bounds()?;
    let list = p.to_display_list(true)?;
    let entry = Rc::new(PageEntry { list, bounds });
    open.lists.insert(page, Rc::clone(&entry));
    Ok(entry)
}

/// Raster pixels along a page edge of `extent` points at `scale` pixels per point. `as`
/// saturates, so an absurd page cannot overflow (and every tile past `i32::MAX` is skipped).
fn raster_px(extent: f32, scale: f32) -> i32 {
    (extent * scale).ceil() as i32
}

/// Renders the requested tiles of one page at `level`, re-checking the job's epoch before each.
fn tiles_job(
    job: &Job,
    level: i8,
    tiles: &[(u16, u16)],
    open: &mut OpenDoc,
    shared: &Shared,
) -> Result<(), RenderError> {
    if tiles.is_empty() {
        // A request that only replaced an older one in the queue (latest wins).
        return Ok(());
    }
    let entry = page_entry(open, job.page)?;
    let b = entry.bounds;
    let s = level_scale(level) * UNITS_PER_PT;
    let (w_px, h_px) = (raster_px(b.x1 - b.x0, s), raster_px(b.y1 - b.y0, s));
    let ctm = Matrix::new(s, 0.0, 0.0, s, -b.x0 * s, -b.y0 * s);
    let edge = TILE_PX as i32;
    for &(tx, ty) in tiles {
        if shared.epochs.is_stale(job.doc, job.epoch) || shared.stopping() {
            // At most this worker's one in-flight tile was wasted (spec §8.2).
            return Ok(());
        }
        let (x0, y0) = (i32::from(tx) * edge, i32::from(ty) * edge);
        if x0 >= w_px || y0 >= h_px {
            continue; // outside the page
        }
        let (w, h) = ((w_px - x0).min(edge), (h_px - y0).min(edge));
        let pix = render_tile(&entry.list, &ctm, IRect::new(x0, y0, x0 + w, y0 + h))?;
        let buf = copy_out(&pix, shared)?;
        shared.send(RenderEvent::Tile {
            key: TileKey {
                doc: job.doc,
                page: job.page,
                level,
                tx,
                ty,
            },
            buf,
            epoch: job.epoch.unwrap_or(0),
        });
    }
    Ok(())
}

/// One tile: an RGB + alpha pixmap covering `area` of the page raster, opaque white paper under
/// the page. The draw device is dropped (which closes it) before the pixmap is returned.
fn render_tile(list: &DisplayList, ctm: &Matrix, area: IRect) -> Result<Pixmap, RenderError> {
    let (w, h) = (area.x1 - area.x0, area.y1 - area.y0);
    let mut pix = Pixmap::new(&Colorspace::device_rgb(), area.x0, area.y0, w, h, true)?;
    pix.clear_with(255)?;
    {
        let dev = Device::from_pixmap_with_clip(&pix, area)?;
        // Worker-local: a cookie is `!Send` at the pin, so a tile cannot be aborted from another
        // thread; stale work stops between tiles instead (index CA23).
        let cookie = Cookie::new()?;
        let cull = Rect::new(
            area.x0 as f32,
            area.y0 as f32,
            area.x1 as f32,
            area.y1 as f32,
        );
        list.run_with_cookie(&dev, ctm, cull, &cookie)?;
    }
    Ok(pix)
}

/// Copies a tile's pixels into a pooled buffer with packed rows (spec §8.2: one `memcpy` per tile
/// without the C1b fork).
fn copy_out(pix: &Pixmap, shared: &Shared) -> Result<PooledBuffer, RenderError> {
    let bad = || RenderError::MuPdf("unexpected pixmap format".into());
    if pix.n() != 4 {
        return Err(bad());
    }
    let (w, h) = (pix.width(), pix.height());
    // A tile is at most TILE_PX square, so these products are small.
    if w == 0 || h == 0 || w > TILE_PX || h > TILE_PX {
        return Err(bad());
    }
    let row = w as usize * 4;
    let len = row * h as usize;
    let stride = usize::try_from(pix.stride()).map_err(|_| bad())?;
    let samples = pix.samples();
    let mut data = shared.buffers.take(len);
    if stride == row {
        data.copy_from_slice(samples.get(..len).ok_or_else(bad)?);
    } else {
        for (y, dst) in data.chunks_exact_mut(row).enumerate() {
            let start = y * stride;
            dst.copy_from_slice(samples.get(start..start + row).ok_or_else(bad)?);
        }
    }
    Ok(PooledBuffer::new(data, w, h, &shared.buffers))
}

/// The page boxes of every page, read from the page dictionaries without loading a page, so it
/// stays cheap on documents of thousands of pages. Each box is what MuPDF lays the page out
/// with (`pdf_page_obj_transform_box` at the pinned MuPDF), so it matches the tiles: the crop box
/// clipped to the media box, MuPDF's fallbacks for missing or degenerate boxes, `/UserUnit`, and
/// `/Rotate` snapped to the nearest multiple of 90 as MuPDF does.
fn page_info(doc: &Document) -> Result<PdfInfo, RenderError> {
    // The same document (a reference, not a reopen), seen as a PDF: the build opens only PDFs.
    let pdf = PdfDocument::try_from(doc.clone())?;
    let count = pdf.page_count()?;
    let n = usize::try_from(count).map_err(|_| RenderError::MuPdf("page count".into()))?;
    let mut pages = Vec::new();
    // MuPDF bounds the count by the file's object count (`pdf_count_pages`), so this is at most
    // proportional to the file; a failed reservation is an error, not an abort.
    pages
        .try_reserve_exact(n)
        .map_err(|_| RenderError::MuPdf("page count".into()))?;
    for i in 0..count {
        pages.push(page_box(&pdf.find_page(i)?)?);
    }
    Ok(PdfInfo { pages })
}

/// `pdf_page_obj_transform_box` for the crop box, as a [`PdfPageBox`].
fn page_box(page: &PdfObject) -> Result<PdfPageBox, RenderError> {
    let media = to_rect(page.get_dict_inheritable("MediaBox")?)?;
    let used = match page.get_dict_inheritable("CropBox")? {
        Some(crop) => intersect(media, to_rect(Some(crop))?),
        None => media,
    };
    let used = if used.x0 >= used.x1 || used.y0 >= used.y1 {
        Rect::new(0.0, 0.0, 612.0, 792.0)
    } else if used.x1 - used.x0 < 1.0 || used.y1 - used.y0 < 1.0 {
        Rect::new(0.0, 0.0, 1.0, 1.0)
    } else {
        used
    };
    let unit = match page.get_dict("UserUnit")? {
        Some(u) if u.is_number()? => u.as_float()?,
        _ => 1.0,
    };
    let rotate = match page.get_dict_inheritable("Rotate")? {
        Some(r) => snap_rotation(r.as_int()?),
        None => 0,
    };
    Ok(PdfPageBox {
        crop_w_pt: (used.x1 - used.x0) * unit.abs(),
        crop_h_pt: (used.y1 - used.y0) * unit.abs(),
        rotate,
    })
}

/// `pdf_to_rect`: a non-array is the empty rectangle, a missing or non-number element reads 0,
/// and the corners are put in order.
fn to_rect(obj: Option<PdfObject>) -> Result<Rect, RenderError> {
    let Some(obj) = obj else {
        return Ok(EMPTY);
    };
    if !obj.is_array()? {
        return Ok(EMPTY);
    }
    let mut v = [0.0_f32; 4];
    for (i, slot) in (0..).zip(v.iter_mut()) {
        if let Some(x) = obj.get_array(i)? {
            *slot = x.as_float()?;
        }
    }
    let [a, b, c, d] = v;
    Ok(Rect::new(a.min(c), b.min(d), a.max(c), b.max(d)))
}

/// MuPDF's `FZ_MIN_INF_RECT` and `FZ_MAX_INF_RECT`.
const INF_MIN: f32 = i32::MIN as f32;
const INF_MAX: f32 = 0x7fff_ff80 as f32;
/// `fz_empty_rect`.
const EMPTY: Rect = Rect::new(INF_MAX, INF_MAX, INF_MIN, INF_MIN);

fn is_infinite(r: Rect) -> bool {
    r.x0 == INF_MIN && r.x1 == INF_MAX && r.y0 == INF_MIN && r.y1 == INF_MAX
}

/// `fz_intersect_rect`.
fn intersect(a: Rect, b: Rect) -> Rect {
    if is_infinite(b) {
        return a;
    }
    if is_infinite(a) {
        return b;
    }
    Rect::new(
        a.x0.max(b.x0),
        a.y0.max(b.y0),
        a.x1.min(b.x1),
        a.y1.min(b.y1),
    )
}

/// `/Rotate` as `pdf_page_obj_transform_box` uses it: a negative angle becomes `360 - (-r % 360)`
/// (its negation wraps for `i32::MIN`, as MuPDF's does on this platform), an angle of 360 or more
/// is taken modulo 360, and the result is rounded to the nearest multiple of 90 (360 is 0).
fn snap_rotation(r: i32) -> u16 {
    let mut r = r;
    if r < 0 {
        r = 360 - (r.wrapping_neg() % 360);
    }
    if r >= 360 {
        r %= 360;
    }
    match 90 * ((r + 45) / 90) {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers_past_i32_are_errors_not_wraps() {
        assert_eq!(page_index(7).unwrap(), 7);
        assert!(page_index(u32::MAX).is_err());
        assert!(page_index(1 << 31).is_err());
    }

    #[test]
    fn rotation_snaps_to_the_nearest_quarter_turn_like_mupdf() {
        let cases = [
            (0, 0),
            (90, 90),
            (-90, 270),
            (-360, 0),
            (450, 90),
            (44, 0),
            (46, 90),
            (315, 0),
            (359, 0),
            (-1, 0),
            (i32::MIN, 90), // MuPDF's -r wraps: 360 - (-2147483648 % 360) = 488 → 128 → 90
            (i32::MAX, 90), // 2147483647 % 360 = 127
        ];
        for (raw, want) in cases {
            assert_eq!(snap_rotation(raw), want, "/Rotate {raw}");
        }
    }

    /// `/MediaBox`, `/CropBox`, `/Rotate` and `/UserUnit` as PDF source ("" = absent), then the
    /// rotation and unrotated size MuPDF lays the page out with.
    type BoxCase = (
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        u16,
        (f32, f32),
    );

    /// Pages that exercise MuPDF's box rules.
    #[rustfmt::skip]
    const PAGES: [BoxCase; 20] = [
        ("[0 0 612 792]", "", "", "", 0, (612.0, 792.0)),
        ("[0 0 612 792]", "[36 48 576 744]", "90", "", 90, (540.0, 696.0)),
        ("[612 792 0 0]", "", "", "", 0, (612.0, 792.0)), // corners in reverse order
        ("[0 0 612 792]", "[-100 -100 2000 2000]", "", "", 0, (612.0, 792.0)), // crop clipped
        ("[0 0 300 400]", "[350 450 500 500]", "", "", 0, (612.0, 792.0)), // disjoint: letter
        ("[0 0 300 400]", "/NotABox", "", "", 0, (612.0, 792.0)), // not an array: letter
        ("[0 0 0.5 0.5]", "", "", "", 0, (1.0, 1.0)), // under a point: the unit square
        ("[0 0 300 400]", "[0 0 300 0.5]", "", "", 0, (1.0, 1.0)), // one side under a point
        ("[0 0 300 /x 400]", "", "", "", 0, (612.0, 792.0)), // non-number reads 0: empty
        ("", "", "", "", 0, (500.0, 700.0)), // inherited from /Pages
        ("[0 0 300 400]", "", "-90", "", 270, (300.0, 400.0)),
        ("[0 0 300 400]", "", "450", "", 90, (300.0, 400.0)),
        ("[0 0 300 400]", "", "44", "", 0, (300.0, 400.0)),
        ("[0 0 300 400]", "", "46", "", 90, (300.0, 400.0)),
        ("[0 0 300 400]", "", "315", "", 0, (300.0, 400.0)),
        ("[0 0 300 400]", "", "-2147483648", "", 90, (300.0, 400.0)),
        ("[0 0 300 400]", "", "2147483647", "", 90, (300.0, 400.0)),
        ("[0 0 300 400]", "", "", "2", 0, (600.0, 800.0)),
        ("[0 0 300 400]", "", "90.6", "0.5", 90, (150.0, 200.0)), // a real /Rotate rounds
        // MuPDF's "infinite" media box: the crop box is used as it is, not clipped to it.
        ("[-2147483648 -2147483648 2147483520 2147483520]", "[-3000000000 0 100 200]", "", "", 0,
            (3_000_000_100.0, 200.0)),
    ];

    fn edge_case_pdf() -> Vec<u8> {
        let mut doc = PdfDocument::new();
        for (media, crop, rotate, unit, ..) in PAGES {
            let page = doc.new_page((612.0, 792.0)).unwrap();
            let mut dict = page.object();
            dict.dict_delete("MediaBox").unwrap();
            dict.dict_delete("Rotate").unwrap();
            let keys = [
                ("MediaBox", media),
                ("CropBox", crop),
                ("Rotate", rotate),
                ("UserUnit", unit),
            ];
            for (key, src) in keys.into_iter().filter(|(_, src)| !src.is_empty()) {
                dict.dict_put(key, doc.new_object_from_str(src).unwrap())
                    .unwrap();
            }
        }
        let mut pages_node = doc
            .find_page(0)
            .unwrap()
            .get_dict("Parent")
            .unwrap()
            .unwrap();
        pages_node
            .dict_put(
                "MediaBox",
                doc.new_object_from_str("[0 0 500 700]").unwrap(),
            )
            .unwrap();
        let mut out = Vec::new();
        doc.write_to(&mut out).unwrap();
        out
    }

    /// The rotation in MuPDF's own page transform (`scale(u, -u)` then `pre_rotate(-rotate)`,
    /// u > 0): an independent reading of what MuPDF lays the page out with.
    fn rotation_of(ctm: &Matrix) -> u16 {
        if ctm.a > 0.0 {
            0
        } else if ctm.a < 0.0 {
            180
        } else if ctm.b > 0.0 {
            90
        } else {
            270
        }
    }

    #[test]
    fn info_agrees_with_the_layout_mupdf_renders_for_every_box_rule() {
        let doc = Document::from_copied_bytes(&edge_case_pdf(), "application/pdf").unwrap();
        let pdf = PdfDocument::try_from(doc.clone()).unwrap();
        let info = page_info(&doc).unwrap();
        assert_eq!(info.pages.len(), PAGES.len());
        for (i, (got, &(.., want_rotate, want_size))) in info.pages.iter().zip(&PAGES).enumerate() {
            let mupdf_rotate = rotation_of(&pdf.find_page(i as i32).unwrap().page_ctm().unwrap());
            assert_eq!(
                (got.rotate, mupdf_rotate),
                (want_rotate, want_rotate),
                "page {i}: rotation"
            );
            let b = doc.load_page(i as i32).unwrap().bounds().unwrap();
            let (w, h) = if want_rotate % 180 == 90 {
                (b.y1 - b.y0, b.x1 - b.x0)
            } else {
                (b.x1 - b.x0, b.y1 - b.y0)
            };
            let close = |a: f32, b: f32| (a - b).abs() <= 1e-3 + b.abs() * 1e-6;
            assert!(
                close(got.crop_w_pt, w) && close(got.crop_h_pt, h),
                "page {i}: info {}x{} but MuPDF lays out {w}x{h}",
                got.crop_w_pt,
                got.crop_h_pt
            );
            assert_eq!((got.crop_w_pt, got.crop_h_pt), want_size, "page {i}: size");
        }
    }
}
