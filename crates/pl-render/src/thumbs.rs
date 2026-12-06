// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library and page thumbnails (LIB-12, spec §8.3). Task C9.
//!
//! Nothing is drawn ahead of a request: the library and the filmstrip ask only for the items they
//! show, so the work stays O(requested pages) however long the document is. A thumbnail is found
//! by its [`ThumbKey`], whose `content_hash` ([`thumb_content_hash`]) changes with everything that
//! changes the picture, so a stale thumbnail is never shown and nothing is ever invalidated.
//! [`Thumbnailer::get`] looks in memory (a [`THUMB_BUDGET`] cache that halves while every window
//! is hidden), then on disk (`<dir>/<first two hex>/<sha256 of the key>.png`); only
//! [`Thumbnailer::make`] renders, through the shared CPU render path
//! ([`crate::export::render_page_cpu`]).
//!
//! What a thumbnail draws (open decision #31): ink, PDF pages and built-in templates. Typed text
//! and Methods templates are left out, because their layout and their resolution exist only for an
//! open page.
//!
//! The disk cache is Paperline's own: directories are created mode 0700 and files 0600 (spec
//! §8.2), each file is written as a uniquely named `.part` and renamed into place, and a file that
//! cannot be read or decoded is deleted and treated as a miss. Only exact drawings are written
//! (an `approximated` render stays in memory), so a thumbnail read back from disk is exact. The
//! directory carries a `CACHEDIR.TAG` and holds at most about [`THUMB_DISK_BUDGET`]: a write that
//! takes it over the budget starts a pass on a background thread that deletes the least recently
//! used thumbnails (by modification time, which a disk hit refreshes at most once a day) down to
//! 90 % of it; when a thumbnailer starts, a pass also deletes `.part` files older than an hour and
//! files that are not thumbnails by name (`disk`).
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

mod disk;

use std::borrow::Cow;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use mupdf::{Colorspace, Image, ImageFormat, Pixmap};
use pl_format::ids::{DocId, Hash, PageId};
use quick_cache::sync::{Cache, DefaultLifecycle};
use quick_cache::{DefaultHashBuilder, OptionsBuilder, Weighter};

use crate::error::RenderError;
use crate::export::raster::MAX_RASTER_PIXELS;
use crate::export::{ExportPage, RgbaImage, render_page_cpu};
use crate::geom::{Background, TemplateRef};
use crate::pens::PenRegistry;
use crate::pool::MemoryMode;
use crate::vector::FontSet;

/// The memory budget of the app's thumbnail cache (spec §8.3): 32 MiB, halved while every window
/// is hidden or under memory pressure ([`Thumbnailer::set_mode`]).
pub const THUMB_BUDGET: usize = 32 << 20;

/// The disk budget of one thumbnail cache directory (controller decision): 256 MiB. Past it, the
/// least recently used thumbnails are deleted down to 90 % of it.
pub const THUMB_DISK_BUDGET: u64 = 256 << 20;

/// The version of the key layout, hashed first by [`thumb_content_hash`] (the `1` in
/// `"paperline-thumb\0" "1\0"`). Bump it when the layout changes, or when thumbnails are drawn
/// differently in a way the hashed inputs do not capture (template look-alikes, compositing, pen
/// formulas without a `pen-models.toml` version change), so thumbnails already on disk are no
/// longer found. `tests/thumbs.rs` pins the pixels of a set of thumbnails to make a forgotten bump
/// fail.
const THUMB_KEY_LAYOUT: u32 = 1;

/// `estimated_items` for the memory cache, a sizing hint (eviction goes by weight): about the
/// number of 240 × 320 thumbnails in [`THUMB_BUDGET`], doubled for narrower ones.
const ESTIMATED_THUMBS: usize = 256;

/// The largest file [`Thumbnailer::get`] reads: a PNG of the largest raster `render_page_cpu`
/// makes (36 Mi pixels) stays under 4 B per pixel (3 B of RGB and one filter byte per row, before
/// compression), plus room for its headers. A longer file is not a thumbnail Paperline wrote.
const MAX_FILE_BYTES: u64 = 4 * MAX_RASTER_PIXELS + (1 << 20);

/// Which thumbnail: the page, what it draws, and how wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    /// The document.
    pub doc: DocId,
    /// The page.
    pub page: PageId,
    /// [`thumb_content_hash`] of what the page draws.
    pub content_hash: Hash,
    /// Width in pixels; the height follows the page's aspect.
    pub width_px: u32,
}

/// What a cached thumbnail holds: its pixel allocation (capacity), plus the image's own struct and
/// the shared pointer's counts, so the budget bounds the cache's heap and no entry weighs 0
/// (quick_cache never evicts an entry of weight 0).
fn thumb_weight(image: &RgbaImage) -> u64 {
    (image.data.capacity() as u64)
        .saturating_add((size_of::<RgbaImage>() + 2 * size_of::<usize>()) as u64)
}

/// Weighs a cached thumbnail by [`thumb_weight`].
#[derive(Clone)]
struct ThumbWeighter;

impl Weighter<ThumbKey, Arc<RgbaImage>> for ThumbWeighter {
    fn weight(&self, _key: &ThumbKey, image: &Arc<RgbaImage>) -> u64 {
        thumb_weight(image)
    }
}

/// Page thumbnails, drawn when asked for (spec §8.3, LIB-12): a memory cache within a budget, over
/// PNG files in a cache directory. `Send + Sync`: one instance serves every background thread.
///
/// The memory cache has one shard, so any thumbnail up to 97 % of the budget is kept; past the
/// budget, quick_cache (CLOCK-Pro) evicts to make room, mostly older thumbnails first. Evicted
/// thumbnails stay on disk.
pub struct Thumbnailer {
    /// The cache directory (`$XDG_CACHE_HOME/paperline/<account>/thumbs` in the app).
    dir: PathBuf,
    /// The budget in [`MemoryMode::Normal`].
    full: u64,
    /// The budget for the current mode.
    budget: Mutex<u64>,
    mem: Cache<ThumbKey, Arc<RgbaImage>, ThumbWeighter>,
    /// A failed disk write was logged as a warning: later ones are logged at debug level.
    warned: AtomicBool,
    /// The directory's disk budget and its maintenance passes.
    disk: Arc<disk::Disk>,
}

impl Thumbnailer {
    /// Thumbnails cached in `dir`, with `mem_budget` bytes of them in memory ([`THUMB_BUDGET`] in
    /// the app) and at most about [`THUMB_DISK_BUDGET`] on disk. Creates nothing: `dir` and its
    /// subdirectories are created by the first [`Thumbnailer::make`]. Does no I/O on the caller's
    /// thread: it starts the directory's startup pass (stale `.part` files and files that are not
    /// thumbnails deleted, the bytes on disk counted, the least recently used evicted if over the
    /// budget) on a short-lived background thread, which touches only a directory that carries
    /// Paperline's `CACHEDIR.TAG`.
    pub fn new(dir: PathBuf, mem_budget: usize) -> Thumbnailer {
        Thumbnailer::with_budgets(dir, mem_budget, THUMB_DISK_BUDGET)
    }

    /// [`Thumbnailer::new`] with a disk budget of `disk_budget` bytes.
    fn with_budgets(dir: PathBuf, mem_budget: usize, disk_budget: u64) -> Thumbnailer {
        let full = mem_budget as u64;
        let mem = match OptionsBuilder::new()
            .estimated_items_capacity(ESTIMATED_THUMBS)
            .weight_capacity(full)
            .shards(1)
            .build()
        {
            Ok(options) => Cache::with_options(
                options,
                ThumbWeighter,
                DefaultHashBuilder::default(),
                DefaultLifecycle::default(),
            ),
            // Unreachable: both required options are set. 32 estimated items keep this fallback
            // at one shard as well.
            Err(_) => Cache::with_weighter(32, full, ThumbWeighter),
        };
        let disk = disk::Disk::new(dir.clone(), disk_budget);
        disk.start(disk::Pass::Startup);
        Thumbnailer {
            dir,
            full,
            budget: Mutex::new(full),
            mem,
            warned: AtomicBool::new(false),
            disk,
        }
    }

    /// The thumbnail `key` from memory, else from its file on disk (then kept in memory); `None`
    /// when neither has it. Never renders. A file that cannot be read or is not a PNG of
    /// `key.width_px` RGB pixels across is deleted and is a miss (logged at debug level without
    /// its path), so the caller makes it again. A disk hit sets the file's modification time to
    /// now when it is more than a day off, so eviction keeps what is used.
    ///
    /// Reads and decodes a file on the caller's thread with MuPDF's shared context: call it on a
    /// background thread, never on the GUI thread.
    pub fn get(&self, key: &ThumbKey) -> Option<Arc<RgbaImage>> {
        if let Some(image) = self.mem.get(key) {
            return Some(image);
        }
        let path = self.file_of(key);
        let (file, bytes) = match read_capped(&path, MAX_FILE_BYTES) {
            Ok(read) => read,
            Err(e) if e.kind() == ErrorKind::NotFound => return None,
            Err(_) => {
                discard(&path);
                return None;
            }
        };
        let Some(image) = decode_png(&bytes, key.width_px) else {
            discard(&path);
            return None;
        };
        disk::touch_if_stale(&file, SystemTime::now());
        let image = Arc::new(image);
        self.mem.insert(*key, Arc::clone(&image));
        Some(image)
    }

    /// Renders the thumbnail `key` of `page`, `key.width_px` wide (its height follows the page's
    /// aspect), keeps it in memory and writes it to disk, and returns it. `pdf` is the document's
    /// PDF, needed for PDF-backed pages. Always renders: call [`Thumbnailer::get`] first.
    ///
    /// The page is drawn without its typed text and without a Methods template (open decision
    /// #31), whatever `page` carries; ink, images, highlights, PDF pages and built-in templates
    /// are drawn. The image keeps the render's `approximated` flag; an approximated thumbnail is
    /// kept in memory only (never written), so a thumbnail read from disk is always exact.
    /// `key.content_hash` should be [`thumb_content_hash`] of the page, so a changed page gets a
    /// new key.
    ///
    /// A thumbnail that cannot be written to disk (disk full, unwritable directory) is still kept
    /// in memory and returned, so the library keeps working (spec §13.1); the failure is logged by
    /// kind only, as a warning the first time and at debug level after that. A write that takes
    /// the directory over [`THUMB_DISK_BUDGET`] starts an eviction pass on a background thread
    /// (never deleting the file just written); `make` does not wait for it.
    ///
    /// Renders on the caller's thread with MuPDF's shared context and writes a file: call it on a
    /// background thread, never on the GUI thread.
    ///
    /// # Errors
    ///
    /// As [`render_page_cpu`]: `Password` for an encrypted source, `Format` for a `.rm` that does
    /// not parse, `Io` for an unreadable source, `MuPdf` for a width of 0, a raster over 36 Mi
    /// pixels, a PDF page without `pdf`, or a MuPDF failure (whose text may contain the source's
    /// path: log errors by kind only). Nothing is cached when it fails.
    pub fn make(
        &self,
        key: ThumbKey,
        page: &ExportPage,
        pens: &PenRegistry,
        fonts: &FontSet,
        pdf: Option<&Path>,
    ) -> Result<Arc<RgbaImage>, RenderError> {
        let view = thumbnail_view(page);
        let image = Arc::new(render_page_cpu(&view, pens, fonts, pdf, key.width_px)?);
        self.keep(key, &image);
        Ok(image)
    }

    /// The full memory budget in [`MemoryMode::Normal`], half of it when hidden or under pressure
    /// (spec §8.3, §13.1); halving evicts at once. Thumbnails on disk are kept.
    pub fn set_mode(&self, mode: MemoryMode) {
        let target = match mode {
            MemoryMode::Normal => self.full,
            MemoryMode::Hidden | MemoryMode::Pressure => self.full / 2,
        };
        let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
        if *budget != target {
            self.mem.set_capacity(target);
            *budget = target;
        }
    }

    /// Writes `image` to disk unless it is approximated, then keeps it in memory as `key`.
    fn keep(&self, key: ThumbKey, image: &Arc<RgbaImage>) {
        if image.approximated {
            tracing::debug!("approximated thumbnail kept in memory only");
        } else if let Err(e) = self.write(&key, image) {
            self.log_write_failure(&e);
        }
        self.mem.insert(key, Arc::clone(image));
    }

    /// `image` as a PNG at `key`'s path: the directories created private if missing (and
    /// tightened to 0700 if not) and tagged with `CACHEDIR.TAG`, the file written as a new 0600
    /// `.part` and renamed over the name, then counted against the disk budget. A failed write
    /// removes its `.part`.
    fn write(&self, key: &ThumbKey, image: &RgbaImage) -> Result<(), RenderError> {
        let png = encode_png(image)?;
        let path = self.file_of(key);
        let shard = path
            .parent()
            .ok_or_else(|| RenderError::MuPdf("thumbnail path has no directory".into()))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(shard)?;
        private(&self.dir)?;
        private(shard)?;
        disk::ensure_tag(&self.dir)?;
        let tmp = part_path(&path);
        let written = write_new(&tmp, &png).and_then(|()| fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
        self.disk.wrote(png.len() as u64, &path);
        Ok(())
    }

    /// Logs a failed disk write by kind only (never the path): a warning the first time.
    fn log_write_failure(&self, e: &RenderError) {
        let io = match e {
            RenderError::Io(e) => Some(e.kind()),
            _ => None,
        };
        let kind = error_kind(e);
        if self.warned.swap(true, Ordering::Relaxed) {
            tracing::debug!(kind, io = ?io, "thumbnail not written to the disk cache");
        } else {
            tracing::warn!(
                kind,
                io = ?io,
                "thumbnail not written to the disk cache; kept in memory (later failures are logged at debug level)"
            );
        }
    }

    /// `<dir>/<first two hex>/<h>.png`, `h` the SHA-256 of `doc` and `page` (16 bytes each),
    /// `content_hash` (32) and `width_px` (4, big-endian) in hex.
    fn file_of(&self, key: &ThumbKey) -> PathBuf {
        let mut bytes = Vec::with_capacity(68);
        bytes.extend_from_slice(key.doc.0.as_bytes());
        bytes.extend_from_slice(key.page.0.as_bytes());
        bytes.extend_from_slice(&key.content_hash.0);
        bytes.extend_from_slice(&key.width_px.to_be_bytes());
        let h = Hash::of(&bytes).to_hex();
        let shard = h.get(..2).unwrap_or("00");
        self.dir.join(shard).join(format!("{h}.png"))
    }
}

/// The hash a [`ThumbKey`] carries: SHA-256 over everything that changes what a thumbnail of the
/// page draws, so a changed page, template, background or pen-model version gives a new key and a
/// stale thumbnail is never shown. `rm` is the page's `.rm` blob, `background` and `template` its
/// descriptor's, `hide_template` its local "hide template" state and `pens_version`
/// [`PenRegistry::version`].
///
/// The bytes hashed, in order: `"paperline-thumb\0"`, the layout's version `THUMB_KEY_LAYOUT` in
/// decimal (now `1`) and `\0`; `rm` as `1`
/// and its 32 bytes, or `0` and 32 zero bytes; the background as `N`, or `P`, the PDF's hash and
/// the page as 4 big-endian bytes, or `TB` and the built-in name, or `TM` and the Methods
/// template's hash; the template name as `0` (none) or `1` and the name; `hide_template` as one
/// byte; `pens_version` as 4 big-endian bytes. Each name is its UTF-8 length as 8 big-endian bytes
/// followed by its bytes, so no two inputs hash the same bytes. Pure; safe on any thread.
pub fn thumb_content_hash(
    rm: Option<&Hash>,
    background: &Background,
    template: Option<&str>,
    hide_template: bool,
    pens_version: u32,
) -> Hash {
    let mut b = Vec::with_capacity(160);
    b.extend_from_slice(b"paperline-thumb\0");
    // Writing to a Vec cannot fail.
    let _ = write!(b, "{THUMB_KEY_LAYOUT}");
    b.push(0);
    match rm {
        Some(h) => {
            b.push(1);
            b.extend_from_slice(&h.0);
        }
        None => {
            b.push(0);
            b.extend_from_slice(&[0; 32]);
        }
    }
    match background {
        Background::None => b.push(b'N'),
        Background::Pdf { source, page } => {
            b.push(b'P');
            b.extend_from_slice(&source.0);
            b.extend_from_slice(&page.to_be_bytes());
        }
        Background::Template(TemplateRef::Builtin(name)) => {
            b.extend_from_slice(b"TB");
            put_str(&mut b, name);
        }
        Background::Template(TemplateRef::Methods(h)) => {
            b.extend_from_slice(b"TM");
            b.extend_from_slice(&h.0);
        }
    }
    match template {
        None => b.push(0),
        Some(name) => {
            b.push(1);
            put_str(&mut b, name);
        }
    }
    b.push(u8::from(hide_template));
    b.extend_from_slice(&pens_version.to_be_bytes());
    Hash::of(&b)
}

/// Appends `s` as its byte length (8 bytes, big-endian) and its bytes.
fn put_str(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u64).to_be_bytes());
    b.extend_from_slice(s.as_bytes());
}

/// What a thumbnail draws of `page` (open decision #31): everything but its typed text and a
/// Methods template's primitives. Borrowed when there is nothing to leave out.
fn thumbnail_view(page: &ExportPage) -> Cow<'_, ExportPage> {
    let methods = matches!(
        page.desc.background,
        Background::Template(TemplateRef::Methods(_))
    );
    if page.text.is_empty() && !(methods && page.template.is_some()) {
        return Cow::Borrowed(page);
    }
    Cow::Owned(ExportPage {
        desc: page.desc.clone(),
        rm_bytes: page.rm_bytes.clone(),
        template: if methods { None } else { page.template.clone() },
        text: Vec::new(),
        hide_template: page.hide_template,
        anchors: page.anchors.clone(),
        images: page.images.clone(),
    })
}

/// The variant of `e`, for logs that must not carry its message (MuPDF's may hold a path).
fn error_kind(e: &RenderError) -> &'static str {
    match e {
        RenderError::MuPdf(_) => "MuPdf",
        RenderError::Password => "Password",
        RenderError::Io(_) => "Io",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
    }
}

/// Sets `dir` to mode 0700 unless it already is.
fn private(dir: &Path) -> io::Result<()> {
    if fs::metadata(dir)?.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A `.part` name beside `path` that no other write uses: this process's id and a counter, so
/// two threads or processes making the same thumbnail never write into one file.
fn part_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.{n}.part", std::process::id()));
    PathBuf::from(name)
}

/// Writes `bytes` to the new file `path`, mode 0600; fails if `path` exists.
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

/// `path` opened and its bytes; an `InvalidData` error when it is longer than `cap` bytes (nothing
/// past `cap + 1` is read).
fn read_capped(path: &Path, cap: u64) -> io::Result<(File, Vec<u8>)> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    (&file)
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "thumbnail file over its size limit",
        ));
    }
    Ok((file, bytes))
}

/// Deletes the unusable cache file `path` (best effort) and says so without its path.
fn discard(path: &Path) {
    let _ = fs::remove_file(path);
    tracing::debug!("thumbnail cache entry unreadable");
}

/// `image` as PNG bytes (RGB, alpha dropped: the raster is opaque), encoded by MuPDF.
fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, RenderError> {
    let bad = || RenderError::MuPdf("thumbnail raster has an unexpected size".into());
    let (w, h) = (image.width as usize, image.height as usize);
    let len = w.checked_mul(h).and_then(|px| px.checked_mul(4));
    if w == 0 || h == 0 || len != Some(image.data.len()) {
        return Err(bad());
    }
    let (wi, hi) = (
        i32::try_from(image.width).map_err(|_| bad())?,
        i32::try_from(image.height).map_err(|_| bad())?,
    );
    let mut pix = Pixmap::new_with_w_h(&Colorspace::device_rgb(), wi, hi, false)?;
    let stride = usize::try_from(pix.stride()).map_err(|_| bad())?;
    let row = w * 3;
    if pix.n() != 3 || stride < row {
        return Err(bad());
    }
    let samples = pix.samples_mut();
    for (y, src) in image.data.chunks_exact(w * 4).enumerate() {
        let start = y * stride;
        let dst = samples.get_mut(start..start + row).ok_or_else(bad)?;
        for (d, s) in dst
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<4>().0)
        {
            let [r, g, b, _] = *s;
            *d = [r, g, b];
        }
    }
    let mut png = Vec::new();
    pix.write_to(&mut png, ImageFormat::PNG)?;
    Ok(png)
}

/// `bytes` decoded by MuPDF as an opaque RGBA image, if they are a PNG of RGB pixels exactly
/// `width` across and at most 36 Mi pixels in all (its size is read before any pixel is decoded).
fn decode_png(bytes: &[u8], width: u32) -> Option<RgbaImage> {
    let image = Image::from_bytes(bytes).ok()?;
    let (w, h) = (image.width(), image.height());
    if w != width || w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_RASTER_PIXELS {
        return None;
    }
    let pix = image.to_pixmap().ok()?;
    if pix.n() != 3 || pix.alpha() || pix.width() != w || pix.height() != h {
        return None;
    }
    let stride = usize::try_from(pix.stride()).ok()?;
    let row = w as usize * 3;
    let samples = pix.samples();
    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h as usize {
        let start = y.checked_mul(stride)?;
        let src = samples.get(start..start.checked_add(row)?)?;
        for rgb in src.as_chunks::<3>().0 {
            data.extend_from_slice(rgb);
            data.push(255);
        }
    }
    Some(RgbaImage {
        width: w,
        height: h,
        data,
        approximated: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn image(w: u32, h: u32, seed: u8) -> RgbaImage {
        let mut data = Vec::with_capacity(w as usize * h as usize * 4);
        for i in 0..(w * h) {
            let v = (i as u8).wrapping_mul(31).wrapping_add(seed);
            data.extend_from_slice(&[v, v.wrapping_add(85), v.wrapping_add(170), 255]);
        }
        RgbaImage {
            width: w,
            height: h,
            data,
            approximated: false,
        }
    }

    fn key(page: u128, width: u32) -> ThumbKey {
        ThumbKey {
            doc: DocId(Uuid::from_u128(1)),
            page: PageId(Uuid::from_u128(page)),
            content_hash: Hash::of(&page.to_be_bytes()),
            width_px: width,
        }
    }

    #[test]
    fn the_hash_layout_is_the_documented_one() {
        let (rm, pdf) = (Hash::of(b"rm"), Hash::of(b"pdf"));
        let mut want = b"paperline-thumb\x001\x00".to_vec();
        want.push(1);
        want.extend_from_slice(&rm.0);
        want.push(b'P');
        want.extend_from_slice(&pdf.0);
        want.extend_from_slice(&[0, 0, 1, 2]);
        want.push(1);
        want.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 14]);
        want.extend_from_slice(b"P Lines medium");
        want.push(1);
        want.extend_from_slice(&[0, 0, 0, 7]);
        let got = thumb_content_hash(
            Some(&rm),
            &Background::Pdf {
                source: pdf,
                page: 258,
            },
            Some("P Lines medium"),
            true,
            7,
        );
        assert_eq!(got, Hash::of(&want));

        let mut want = b"paperline-thumb\x001\x00".to_vec();
        want.push(0);
        want.extend_from_slice(&[0; 32]);
        want.extend_from_slice(b"TB");
        want.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 5]);
        want.extend_from_slice(b"Blank");
        want.push(0);
        want.push(0);
        want.extend_from_slice(&[0, 0, 0, 1]);
        let got = thumb_content_hash(
            None,
            &Background::Template(TemplateRef::Builtin("Blank".into())),
            None,
            false,
            1,
        );
        assert_eq!(got, Hash::of(&want));
    }

    #[test]
    fn halving_the_budget_evicts_to_half_and_normal_restores_it() {
        let dir = tempfile::tempdir().unwrap();
        let one = thumb_weight(&image(64, 64, 0));
        let t = Thumbnailer::new(dir.path().to_owned(), (5 * one) as usize);
        let held: Vec<Arc<RgbaImage>> = (0..4).map(|i| Arc::new(image(64, 64, i))).collect();
        for (i, img) in held.iter().enumerate() {
            t.mem.insert(key(i as u128, 64), Arc::clone(img));
        }
        assert_eq!(t.mem.weight(), 4 * one, "four fit");
        for mode in [MemoryMode::Hidden, MemoryMode::Pressure] {
            t.set_mode(mode);
            assert_eq!(*t.budget.lock().unwrap(), 5 * one / 2);
            assert!(
                t.mem.weight() <= 5 * one / 2,
                "{mode:?}: {}",
                t.mem.weight()
            );
            assert!(t.mem.weight() >= one, "{mode:?}: not emptied");
        }
        t.set_mode(MemoryMode::Normal);
        assert_eq!(*t.budget.lock().unwrap(), 5 * one);
        for i in 0..4 {
            t.mem.insert(key(i, 64), Arc::clone(&held[i as usize]));
        }
        assert_eq!(t.mem.weight(), 4 * one, "the full budget holds four again");
        assert!(
            !dir.path().exists() || std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "the memory budget never touches the disk"
        );
    }

    #[test]
    fn a_thumbnail_weighs_its_allocation_and_never_zero() {
        let mut img = image(8, 8, 0);
        img.data.reserve(1 << 16);
        assert!(thumb_weight(&img) >= 1 << 16);
        let empty = RgbaImage {
            width: 0,
            height: 0,
            data: Vec::new(),
            approximated: false,
        };
        assert!(thumb_weight(&empty) > 0);
    }

    #[test]
    fn an_approximated_thumbnail_is_kept_in_memory_and_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        let mut rough = image(32, 40, 1);
        rough.approximated = true;
        let rough = Arc::new(rough);
        t.keep(key(1, 32), &rough);
        assert!(!t.file_of(&key(1, 32)).exists());
        assert!(Arc::ptr_eq(&t.get(&key(1, 32)).unwrap(), &rough));

        let exact = Arc::new(image(32, 40, 2));
        t.keep(key(2, 32), &exact);
        assert!(t.file_of(&key(2, 32)).exists());
        let read = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&key(2, 32))
            .unwrap();
        assert_eq!(*read, *exact, "every pixel round-trips through the PNG");
    }

    #[test]
    fn png_round_trips_and_the_width_and_size_are_checked() {
        let img = image(37, 23, 9);
        let png = encode_png(&img).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(decode_png(&png, 37).unwrap(), img);
        assert!(decode_png(&png, 36).is_none(), "another width");
        assert!(decode_png(b"not a png", 37).is_none());
        assert!(decode_png(&png[..png.len() / 2], 37).is_none(), "truncated");
        let mut short = img.clone();
        short.data.pop();
        assert!(encode_png(&short).is_err());
        let empty = RgbaImage {
            width: 0,
            height: 0,
            data: Vec::new(),
            approximated: false,
        };
        assert!(encode_png(&empty).is_err());
    }

    #[test]
    fn a_file_longer_than_the_cap_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, b"12345").unwrap();
        assert_eq!(read_capped(&path, 5).unwrap().1, b"12345");
        assert_eq!(
            read_capped(&path, 4).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            read_capped(&dir.path().join("none"), 4).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        const { assert!(MAX_FILE_BYTES > 4 * MAX_RASTER_PIXELS) };
    }

    #[test]
    fn part_names_are_unique_beside_the_file() {
        let path = Path::new("/c/ab/abcd.png");
        let (a, b) = (part_path(path), part_path(path));
        assert_ne!(a, b);
        for p in [&a, &b] {
            assert_eq!(p.parent(), path.parent());
            let name = p.file_name().unwrap().to_str().unwrap();
            assert!(
                name.starts_with("abcd.png.") && name.ends_with(".part"),
                "{name}"
            );
        }
    }

    #[test]
    fn the_startup_pass_counts_the_directory_and_a_write_past_the_disk_budget_evicts() {
        let dir = tempfile::tempdir().unwrap();
        let keys: Vec<ThumbKey> = (0..6).map(|i| key(i, 32)).collect();
        let first = Thumbnailer::with_budgets(dir.path().to_owned(), THUMB_BUDGET, u64::MAX);
        for (i, k) in keys.iter().enumerate() {
            first.keep(*k, &Arc::new(image(32, 40, i as u8)));
        }
        first.disk.wait_idle();
        let now = SystemTime::now();
        let on_disk = |t: &Thumbnailer, k: &ThumbKey| {
            std::fs::metadata(t.file_of(k))
                .map(|m| m.len())
                .unwrap_or(0)
        };
        for (i, k) in keys.iter().enumerate() {
            // Key 0 is the least recently used.
            File::options()
                .write(true)
                .open(first.file_of(k))
                .unwrap()
                .set_modified(now - std::time::Duration::from_secs(3600 * (10 - i as u64)))
                .unwrap();
        }
        let total: u64 = keys.iter().map(|k| on_disk(&first, k)).sum();

        let budget = total + 1;
        let t = Thumbnailer::with_budgets(dir.path().to_owned(), THUMB_BUDGET, budget);
        t.disk.wait_idle();
        assert_eq!(
            t.disk.usage(),
            total,
            "the startup pass counts what is there"
        );
        assert!(keys.iter().all(|k| t.file_of(k).exists()), "under budget");

        let new = key(99, 32);
        t.keep(new, &Arc::new(image(32, 40, 99)));
        t.disk.wait_idle();
        let left: u64 = keys.iter().chain([&new]).map(|k| on_disk(&t, k)).sum();
        assert!(left <= budget * 9 / 10, "{left} of {budget}");
        assert_eq!(t.disk.usage(), left);
        assert!(t.file_of(&new).exists(), "never the file just written");
        assert!(
            !t.file_of(&keys[0]).exists(),
            "the least recently used goes first"
        );
        assert!(t.file_of(&keys[5]).exists());
        assert!(t.get(&keys[0]).is_none(), "an evicted thumbnail is a miss");
    }

    #[test]
    fn a_failed_write_leaves_no_part_and_is_logged_once_as_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        let k = key(3, 16);
        // The thumbnail's name is taken by a directory, so the rename fails.
        std::fs::create_dir_all(t.file_of(&k)).unwrap();
        std::fs::write(t.file_of(&k).join("inside"), b"x").unwrap();
        assert!(t.write(&k, &image(16, 16, 3)).is_err());
        let shard = t.file_of(&k).parent().unwrap().to_owned();
        let names: Vec<_> = std::fs::read_dir(&shard)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no .part left: {names:?}");
        assert!(!t.warned.load(Ordering::Relaxed));
        t.keep(k, &Arc::new(image(16, 16, 3)));
        assert!(t.warned.load(Ordering::Relaxed));
        assert!(t.get(&k).is_some(), "kept in memory");
    }
}
