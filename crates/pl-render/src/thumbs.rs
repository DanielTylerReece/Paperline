// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library and page thumbnails (LIB-12, spec §8.3). Task C9.
//!
//! Nothing is drawn ahead of a request: the library and the filmstrip ask only for the items they
//! show, so the work stays O(requested pages) however long the document is. A thumbnail is found
//! by its [`ThumbKey`], whose `content_hash` ([`thumb_content_hash`]) covers every input that
//! changes its pixels (the page's `.rm`, background, template name, hidden-template state, pen-model
//! version, geometry and image assets), so a changed page gets a new key and nothing is ever
//! invalidated. [`Thumbnailer::get`] looks in memory (a [`THUMB_BUDGET`] cache that halves while
//! every window is hidden), then on disk (`<dir>/<first two hex>/<sha256 of the key>.png`); only
//! [`Thumbnailer::make`] renders, through the shared CPU render path
//! ([`crate::export::render_page_cpu`]).
//!
//! What a thumbnail draws (open decision #31): ink, images, highlights, PDF pages and built-in
//! templates. Typed text, its anchors and Methods templates are left out, because their layout and
//! their resolution exist only for an open page.
//!
//! The disk cache: a directory is used only when Paperline created it, found it empty, or finds
//! its own `CACHEDIR.TAG` in it; any other directory is left untouched and thumbnails stay in
//! memory. Directories are created mode 0700 and files 0600 (spec §8.2). Each file is written as a
//! uniquely named `.part` and renamed into place, and carries its key and size in a private PNG
//! chunk, so a file that is not exactly the thumbnail its name says (not a PNG by its signature,
//! which is then never decoded; corrupt, truncated, another key's or size's) is deleted and is a
//! miss. Only complete, exact drawings are written: an `approximated` render, or one larger than a
//! shard's share of the disk budget, stays in memory; a render whose inputs are not those its key
//! describes (a `.rm` or image asset not yet fetched) is returned and cached nowhere, so it never
//! stands in for the complete picture. The directory holds at most [`THUMB_DISK_BUDGET`], least
//! recently used thumbnails deleted first, by passes on a background thread (`disk`).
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

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use mupdf::{Colorspace, Image, ImageFormat, Pixmap};
use pl_format::ids::{DocId, Hash, PageId};
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::ItemView;
use quick_cache::sync::{Cache, DefaultLifecycle};
use quick_cache::{DefaultHashBuilder, OptionsBuilder, Weighter};

use crate::error::RenderError;
use crate::export::asset::PNG_SIGNATURE;
use crate::export::raster::MAX_RASTER_PIXELS;
use crate::export::{ExportPage, RgbaImage, render_page_cpu};
use crate::geom::{Background, PageDescriptor, TemplateRef};
use crate::pens::PenRegistry;
use crate::pool::MemoryMode;
use crate::template_draw::builtin_template;
use crate::vector::FontSet;

/// The memory budget of the app's thumbnail cache (spec §8.3): 32 MiB, halved while every window
/// is hidden or under memory pressure ([`Thumbnailer::set_mode`]).
pub const THUMB_BUDGET: usize = 32 << 20;

/// The disk budget of one thumbnail cache directory (controller decision): 256 MiB. Each of the
/// 256 hash shards holds at most a 256th of it (1 MiB): a thumbnail larger than that is never
/// written, and past it a shard's least recently used thumbnails are deleted down to 90 % of its
/// share.
pub const THUMB_DISK_BUDGET: u64 = 256 << 20;

/// The version of the key layout, hashed first by [`thumb_content_hash`] (the `3` in
/// `"paperline-thumb\0" "3\0"`). Bump it when the layout changes, or when thumbnails are drawn
/// differently in a way the hashed inputs do not capture (template look-alikes, compositing, pen
/// formulas without a `pen-models.toml` version change), so thumbnails already on disk are no
/// longer found. `tests/thumbs.rs` compares a set of thumbnails with stored goldens to make a
/// forgotten bump fail. 2: geometry and image assets added (C9 fix round 1). 3: six built-in
/// names that drew nothing now draw a look-alike (G50), so their blank thumbnails are not found.
const THUMB_KEY_LAYOUT: u32 = 3;

/// `estimated_items` for the memory cache, a sizing hint (eviction goes by weight): about the
/// number of 240 × 320 thumbnails in [`THUMB_BUDGET`], doubled for narrower ones.
const ESTIMATED_THUMBS: usize = 256;

/// The largest file [`Thumbnailer::get`] reads: a PNG of the largest raster `render_page_cpu`
/// makes (36 Mi pixels) stays under 4 B per pixel (3 B of RGB and one filter byte per row, before
/// compression), plus room for its headers. A longer file is not a thumbnail Paperline wrote.
const MAX_FILE_BYTES: u64 = 4 * MAX_RASTER_PIXELS + (1 << 20);

/// The private, ancillary PNG chunk that names a file's thumbnail: the SHA-256 of its key (as in
/// its file name), then its width and height, 4 big-endian bytes each.
const ID_CHUNK: &[u8; 4] = b"plTh";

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
    /// `dir` turned out not to be Paperline's (other contents, no tag): nothing is written. Also
    /// serialises the decision.
    not_ours: Mutex<bool>,
    /// The directory's disk budget and its maintenance passes.
    disk: Arc<disk::Disk>,
}

impl Thumbnailer {
    /// Thumbnails cached in `dir`, with `mem_budget` bytes of them in memory ([`THUMB_BUDGET`] in
    /// the app) and at most [`THUMB_DISK_BUDGET`] on disk. Creates nothing: `dir` is created by
    /// the first [`Thumbnailer::make`]. Does no I/O on the caller's thread: it starts the
    /// directory's startup pass on a short-lived background thread, which, in a directory carrying
    /// Paperline's `CACHEDIR.TAG` only, deletes `.part` files older than an hour and files that
    /// are not thumbnails by name, counts the bytes in each shard it reads (up to a cap of entries)
    /// and evicts the least recently used where a shard is over its share.
    pub fn new(dir: PathBuf, mem_budget: usize) -> Thumbnailer {
        Thumbnailer::with_limits(dir, mem_budget, THUMB_DISK_BUDGET, disk::MAX_SCAN_ENTRIES)
    }

    /// [`Thumbnailer::new`] with a disk budget of `disk_budget` bytes and passes visiting at most
    /// `cap` entries.
    fn with_limits(dir: PathBuf, mem_budget: usize, disk_budget: u64, cap: usize) -> Thumbnailer {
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
        let disk = disk::Disk::start(dir.clone(), disk_budget, cap);
        Thumbnailer {
            dir,
            full,
            budget: Mutex::new(full),
            mem,
            warned: AtomicBool::new(false),
            not_ours: Mutex::new(false),
            disk,
        }
    }

    /// The thumbnail `key` from memory, else from its file on disk (then kept in memory); `None`
    /// when neither has it. Never renders. A file whose contents are not exactly this thumbnail (not
    /// a PNG by its signature, which is then never decoded; over the size limit, without this key's
    /// identity chunk, or not of the size that chunk records) is deleted, in Paperline's own cache
    /// directory only, and is a miss (logged at debug level without its path), so the caller makes
    /// it again. A file that cannot be read for another reason (permissions, too many open files) is
    /// a miss and is kept. A disk hit sets the file's modification time to now when it is more than
    /// a day off, so eviction keeps what is used.
    ///
    /// Reads and decodes a file on the caller's thread with MuPDF's shared context: call it on a
    /// background thread, never on the GUI thread.
    pub fn get(&self, key: &ThumbKey) -> Option<Arc<RgbaImage>> {
        if let Some(image) = self.mem.get(key) {
            return Some(image);
        }
        let id = key_hash(key);
        let path = self.path_of(&id);
        let (file, bytes) = match read_capped(&path, MAX_FILE_BYTES) {
            Ok(read) => read,
            Err(e) if e.kind() == ErrorKind::InvalidData => {
                self.discard(&path);
                return None;
            }
            Err(e) => {
                if e.kind() != ErrorKind::NotFound {
                    tracing::debug!(io = ?e.kind(), "thumbnail cache entry not read");
                }
                return None;
            }
        };
        let Some(image) = decode_png(&bytes, &id, key.width_px) else {
            self.discard(&path);
            return None;
        };
        disk::touch_if_stale(&file, SystemTime::now());
        let image = Arc::new(image);
        self.mem.insert(*key, Arc::clone(&image));
        Some(image)
    }

    /// Renders the thumbnail `key` of `page`, `key.width_px` wide (its height follows the page's
    /// aspect), caches it as its inputs allow (below), and returns it. `pdf` is the
    /// document's PDF, needed for PDF-backed pages. Always renders: call [`Thumbnailer::get`]
    /// first.
    ///
    /// What is drawn (open decision #31): the page's ink, images and highlights, its PDF page, and
    /// its built-in template, drawn from the descriptor's background name (`page.template` is not
    /// used); never its typed text, the text anchors' layout, or a Methods template. The image keeps
    /// the render's `approximated` flag.
    ///
    /// Caching. A render is complete when `page.rm_bytes` are the blob `page.desc.rm` names, every
    /// image asset the `.rm` places is in `page.images`, and `key.content_hash` is
    /// [`thumb_content_hash`] of `page.desc`, the assets in `page.images` (by the SHA-256 of their
    /// bytes), `page.hide_template` and `pens`' version. An incomplete render (payloads are fetched
    /// lazily, so a page's `.rm` often has not arrived) is returned and cached nowhere, neither in
    /// memory nor on disk (logged at debug level), so the next request draws the page again, with
    /// its ink once it is there. A complete render is kept in memory, and also written to disk
    /// unless it is `approximated` or its PNG is larger than a shard's share of
    /// [`THUMB_DISK_BUDGET`]. A thumbnail that cannot be written (disk full, unwritable directory,
    /// a directory that is not Paperline's) is still kept in memory and returned, so the library
    /// keeps working (spec §13.1); a failure is logged by kind only, as a warning the first time
    /// and at debug level after that. A write that takes its shard over its share starts an
    /// eviction pass on a background thread (never deleting the file just written); `make` does not
    /// wait for it.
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
        let gap = missing_input(&key, page, pens);
        self.keep(key, &image, gap);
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

    /// Caches `image` as `key`: nowhere when `gap` names a missing input; in memory only when it is
    /// approximated; else on disk too.
    fn keep(&self, key: ThumbKey, image: &Arc<RgbaImage>, gap: Option<&'static str>) {
        if let Some(gap) = gap {
            // Its key is the complete page's: kept anywhere, it would stand in for the complete
            // picture once the missing input arrives.
            tracing::debug!(gap, "incomplete thumbnail returned, not cached");
            return;
        }
        if image.approximated {
            tracing::debug!("approximated thumbnail kept in memory only");
        } else if let Err(e) = self.write(&key, image) {
            self.log_write_failure(&e);
        }
        self.mem.insert(key, Arc::clone(image));
    }

    /// Whether `self.dir` is Paperline's cache (tagged, or created or found empty and tagged now).
    /// A directory found not to be is remembered, with one warning, and never written to.
    fn claim(&self) -> io::Result<bool> {
        let mut not_ours = self.not_ours.lock().unwrap_or_else(PoisonError::into_inner);
        if *not_ours {
            return Ok(false);
        }
        if disk::claim(&self.dir)? {
            return Ok(true);
        }
        *not_ours = true;
        tracing::warn!(
            "the thumbnail cache directory has other contents and no Paperline tag; thumbnails are kept in memory only"
        );
        Ok(false)
    }

    /// `image` as a PNG at `key`'s path, in Paperline's own directory only (nothing written
    /// otherwise): the shard directory created 0700 (and the directories tightened to 0700), the
    /// file written as a new 0600 `.part` and renamed over the name, then counted against the disk
    /// budget. A failed write removes its `.part`.
    fn write(&self, key: &ThumbKey, image: &RgbaImage) -> Result<(), RenderError> {
        let id = key_hash(key);
        let png = encode_png(image, &id)?;
        if png.len() as u64 > self.disk.share() {
            tracing::debug!(
                "thumbnail larger than a shard's share of the disk budget kept in memory only"
            );
            return Ok(());
        }
        if !self.claim()? {
            return Ok(());
        }
        let path = self.path_of(&id);
        let shard = path
            .parent()
            .ok_or_else(|| RenderError::MuPdf("thumbnail path has no directory".into()))?;
        match DirBuilder::new().mode(0o700).create(shard) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        private(&self.dir)?;
        private(shard)?;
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

    /// Deletes the unusable cache file `path` when the directory is Paperline's (best effort), and
    /// says so without its path.
    fn discard(&self, path: &Path) {
        if disk::owner(&self.dir).is_ok_and(|o| o == disk::Owner::Paperline) {
            let _ = fs::remove_file(path);
        }
        tracing::debug!("thumbnail cache entry unreadable");
    }

    /// `<dir>/<first two hex>/<id>.png`.
    fn path_of(&self, id: &Hash) -> PathBuf {
        let h = id.to_hex();
        let shard = h.get(..2).unwrap_or("00");
        self.dir.join(shard).join(format!("{h}.png"))
    }

    /// The file of `key`.
    #[cfg(test)]
    fn file_of(&self, key: &ThumbKey) -> PathBuf {
        self.path_of(&key_hash(key))
    }
}

/// The SHA-256 of `doc` and `page` (16 bytes each), `content_hash` (32) and `width_px` (4,
/// big-endian): the file name of `key`'s thumbnail, and its identity chunk.
fn key_hash(key: &ThumbKey) -> Hash {
    let mut bytes = Vec::with_capacity(68);
    bytes.extend_from_slice(key.doc.0.as_bytes());
    bytes.extend_from_slice(key.page.0.as_bytes());
    bytes.extend_from_slice(&key.content_hash.0);
    bytes.extend_from_slice(&key.width_px.to_be_bytes());
    Hash::of(&bytes)
}

/// The hash a [`ThumbKey`] carries: SHA-256 over every input that changes what a thumbnail of the
/// page `desc` draws, so a changed page, template, background, size, image or pen-model version
/// gives a new key and a stale thumbnail is never shown. `assets` are the image assets the caller
/// gives the page as `(id, SHA-256 of the bytes)`, in any order (the same ones, with the same
/// bytes, as `ExportPage::images`); `hide_template` its local "hide template" state;
/// `pens_version` [`PenRegistry::version`].
///
/// The bytes hashed, in order: `"paperline-thumb\0"`, the layout's version `THUMB_KEY_LAYOUT` in
/// decimal (now `3`) and `\0`; `desc.rm` as `1` and its 32 bytes, or `0` and 32 zero bytes; the
/// background as `N`, or `P`, the PDF's hash and the page as 4 big-endian bytes, or `TB` and the
/// built-in name, or `TM` and the Methods template's hash; `desc.template` as `0` (none) or `1` and
/// the name; `hide_template` as one byte; `pens_version` as 4 big-endian bytes; the geometry's
/// `width`, `height`, `width_pt`, `height_pt` and six `to_pdf` values as the 4 big-endian bytes of
/// each `f32`; the number of distinct assets as 8 big-endian bytes, then each `(id, hash)` sorted.
/// Each name is its UTF-8 length as 8 big-endian bytes followed by its bytes, so no two inputs hash
/// the same bytes. Pure; safe on any thread.
pub fn thumb_content_hash(
    desc: &PageDescriptor,
    assets: &[([u8; 16], Hash)],
    hide_template: bool,
    pens_version: u32,
) -> Hash {
    let mut b = Vec::with_capacity(256 + assets.len() * 48);
    b.extend_from_slice(b"paperline-thumb\0");
    // Writing to a Vec cannot fail.
    let _ = write!(b, "{THUMB_KEY_LAYOUT}");
    b.push(0);
    match &desc.rm {
        Some(h) => {
            b.push(1);
            b.extend_from_slice(&h.0);
        }
        None => {
            b.push(0);
            b.extend_from_slice(&[0; 32]);
        }
    }
    match &desc.background {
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
    match &desc.template {
        None => b.push(0),
        Some(name) => {
            b.push(1);
            put_str(&mut b, name);
        }
    }
    b.push(u8::from(hide_template));
    b.extend_from_slice(&pens_version.to_be_bytes());
    let g = &desc.geometry;
    for v in [g.width, g.height, g.width_pt, g.height_pt]
        .iter()
        .chain(&g.to_pdf)
    {
        b.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    let mut sorted = assets.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    b.extend_from_slice(&(sorted.len() as u64).to_be_bytes());
    for (id, hash) in &sorted {
        b.extend_from_slice(id);
        b.extend_from_slice(&hash.0);
    }
    Hash::of(&b)
}

/// Appends `s` as its byte length (8 bytes, big-endian) and its bytes.
fn put_str(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(&(s.len() as u64).to_be_bytes());
    b.extend_from_slice(s.as_bytes());
}

/// What a thumbnail draws of `page` (open decision #31): its `.rm`, images and background, with
/// the built-in template its descriptor names evaluated here (`page.template` is not used: a
/// Methods template is never drawn), and no typed text or anchor layout.
fn thumbnail_view(page: &ExportPage) -> ExportPage {
    let g = &page.desc.geometry;
    let template = match &page.desc.background {
        Background::Template(TemplateRef::Builtin(name)) => {
            Some(builtin_template(name, g.width, g.height).into())
        }
        _ => None,
    };
    ExportPage {
        desc: page.desc.clone(),
        rm_bytes: page.rm_bytes.clone(),
        template,
        text: Vec::new(),
        hide_template: page.hide_template,
        anchors: Vec::new(),
        images: page.images.clone(),
    }
}

/// Why a thumbnail of `page` must not be written under `key`, if it must not: its `.rm` bytes are
/// missing or not the blob the descriptor names, `key` does not describe the page, or the `.rm`
/// places an image asset the page does not carry.
fn missing_input(key: &ThumbKey, page: &ExportPage, pens: &PenRegistry) -> Option<&'static str> {
    let rm = page.rm_bytes.as_deref();
    if page.desc.rm != rm.map(Hash::of) {
        return Some("rm");
    }
    let assets: Vec<([u8; 16], Hash)> = page
        .images
        .iter()
        .map(|(id, bytes)| (*id, Hash::of(bytes)))
        .collect();
    let described = thumb_content_hash(&page.desc, &assets, page.hide_template, pens.version());
    if described != key.content_hash {
        return Some("key");
    }
    let placed = rm.map(placed_assets).unwrap_or_default();
    if placed
        .iter()
        .any(|a| !page.images.iter().any(|(id, _)| id == a))
    {
        return Some("image");
    }
    None
}

/// The image assets `rm` places, in any layer; empty when it does not parse (the render reports
/// that).
fn placed_assets(rm: &[u8]) -> Vec<[u8; 16]> {
    let Ok(file) = RmFile::parse(rm) else {
        return Vec::new();
    };
    let Ok(scene) = file.scene() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for layer in scene.layers() {
        let mut stack = vec![layer.items.iter()];
        while let Some(top) = stack.last_mut() {
            match top.next() {
                None => {
                    stack.pop();
                }
                Some(ItemView::Group(group)) => stack.push(group.items.iter()),
                Some(ItemView::Image(item)) => {
                    if let Some(image) = &item.image {
                        out.push(image.asset);
                    }
                }
                Some(ItemView::Line(_) | ItemView::Glyph(_)) => {}
            }
        }
    }
    out
}

/// The variant of `e`, for logs that must not carry its message (MuPDF's may hold a path).
fn error_kind(e: &RenderError) -> &'static str {
    match e {
        RenderError::MuPdf(_) => "MuPdf",
        RenderError::Password => "Password",
        RenderError::Io(_) => "Io",
        RenderError::Output(_) => "Output",
        RenderError::Format(_) => "Format",
        RenderError::Cancelled => "Cancelled",
        RenderError::BadPenFile(_) => "BadPenFile",
        RenderError::Calibration(_) => "Calibration",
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

/// The CRC-32 (ISO-HDLC, as PNG uses) of `parts` in order.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in parts.iter().flat_map(|p| p.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// The identity chunk's 40 data bytes.
fn identity_bytes(id: &Hash, width: u32, height: u32) -> [u8; 40] {
    let mut out = [0; 40];
    let (hash, size) = out.split_at_mut(32);
    hash.copy_from_slice(&id.0);
    let (w, h) = size.split_at_mut(4);
    w.copy_from_slice(&width.to_be_bytes());
    h.copy_from_slice(&height.to_be_bytes());
    out
}

/// The `(key hash, width, height)` of `png`'s identity chunk, if it has exactly one well-formed
/// one (the chunks are walked within the bytes; a malformed chunk list has none).
fn identity(png: &[u8]) -> Option<(Hash, u32, u32)> {
    let mut rest = png.get(8..)?;
    let mut found = None;
    while let Some(head) = rest.get(..8) {
        let (len, kind) = head.split_at(4);
        let len = usize::try_from(u32::from_be_bytes(len.try_into().ok()?)).ok()?;
        let data = rest.get(8..8_usize.checked_add(len)?)?;
        if kind == ID_CHUNK {
            if found.is_some() || len != 40 {
                return None;
            }
            let (hash, size) = data.split_at(32);
            let (w, h) = size.split_at(4);
            found = Some((
                Hash(hash.try_into().ok()?),
                u32::from_be_bytes(w.try_into().ok()?),
                u32::from_be_bytes(h.try_into().ok()?),
            ));
        }
        if kind == b"IEND" {
            return found;
        }
        rest = rest.get(len.checked_add(12)?..)?;
    }
    None
}

/// `image` as PNG bytes (RGB, alpha dropped: the raster is opaque), encoded by MuPDF, with the
/// identity chunk of the key hash `id` and the image's size before its `IEND`.
fn encode_png(image: &RgbaImage, id: &Hash) -> Result<Vec<u8>, RenderError> {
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
    // MuPDF ends the file with an empty IEND chunk (12 bytes); the identity chunk goes before it.
    const IEND: [u8; 12] = [0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];
    let body = png
        .len()
        .checked_sub(IEND.len())
        .filter(|&at| png.get(at..) == Some(&IEND[..]))
        .ok_or_else(|| RenderError::MuPdf("unexpected PNG ending".into()))?;
    let data = identity_bytes(id, image.width, image.height);
    png.truncate(body);
    png.extend_from_slice(&40_u32.to_be_bytes());
    png.extend_from_slice(ID_CHUNK);
    png.extend_from_slice(&data);
    png.extend_from_slice(&crc32(&[ID_CHUNK, &data]).to_be_bytes());
    png.extend_from_slice(&IEND);
    Ok(png)
}

/// `bytes` decoded by MuPDF as an opaque RGBA image, if they are exactly the thumbnail with key
/// hash `id`, `width` pixels across: the PNG signature, an identity chunk naming `id`, `width` and
/// a height, a PNG header of that size (read before any pixel is decoded, at most 36 Mi pixels),
/// and RGB pixels of that size. Bytes without the PNG signature are never decoded (G52): the cache
/// directory is writable by the user, and MuPDF picks its decoder by the first bytes, so a file
/// with the right identity chunk could otherwise reach another decoder (a TIFF's 8-byte header fits
/// before the chunks).
fn decode_png(bytes: &[u8], id: &Hash, width: u32) -> Option<RgbaImage> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return None;
    }
    let (named, w, h) = identity(bytes)?;
    if named != *id || w != width || w == 0 || h == 0 {
        return None;
    }
    if u64::from(w) * u64::from(h) > MAX_RASTER_PIXELS {
        return None;
    }
    let image = Image::from_bytes(bytes).ok()?;
    if (image.width(), image.height()) != (w, h) {
        return None;
    }
    let pix = image.to_pixmap().ok()?;
    if pix.n() != 3 || pix.alpha() || pix.width() != w || pix.height() != h {
        return None;
    }
    let stride = usize::try_from(pix.stride()).ok()?;
    let row = w as usize * 3;
    let samples = pix.samples();
    let mut data = vec![0; w as usize * h as usize * 4];
    for (y, dst) in data.chunks_exact_mut(w as usize * 4).enumerate() {
        let start = y.checked_mul(stride)?;
        let src = samples.get(start..start.checked_add(row)?)?;
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(src.as_chunks::<3>().0)
        {
            let [r, g, b] = *s;
            *d = [r, g, b, 255];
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
    use crate::geom::{DocKey, NOTE_H, NOTE_W, PageGeometry};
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

    /// `n` keys whose files share one shard.
    fn same_shard_keys(n: usize, width: u32) -> Vec<ThumbKey> {
        let first = key(0, width);
        let shard = key_hash(&first).to_hex()[..2].to_owned();
        (0..)
            .map(|p| key(p, width))
            .filter(|k| key_hash(k).to_hex().starts_with(&shard))
            .take(n)
            .collect()
    }

    fn desc() -> PageDescriptor {
        PageDescriptor {
            doc: DocKey(1),
            page: PageId(Uuid::nil()),
            number: 1,
            geometry: PageGeometry::note(NOTE_W, NOTE_H),
            rm: None,
            template: None,
            background: Background::None,
        }
    }

    #[test]
    fn the_hash_layout_is_the_documented_one() {
        let (rm, pdf) = (Hash::of(b"rm"), Hash::of(b"pdf"));
        let mut d = desc();
        d.rm = Some(rm);
        d.background = Background::Pdf {
            source: pdf,
            page: 258,
        };
        d.template = Some("P Lines medium".to_owned());
        let assets = [([2; 16], Hash::of(b"b")), ([1; 16], Hash::of(b"a"))];

        let mut want = b"paperline-thumb\x003\x00".to_vec();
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
        let g = &d.geometry;
        for v in [g.width, g.height, g.width_pt, g.height_pt]
            .iter()
            .chain(&g.to_pdf)
        {
            want.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        want.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 2]);
        want.extend_from_slice(&[1; 16]);
        want.extend_from_slice(&Hash::of(b"a").0);
        want.extend_from_slice(&[2; 16]);
        want.extend_from_slice(&Hash::of(b"b").0);
        assert_eq!(thumb_content_hash(&d, &assets, true, 7), Hash::of(&want));

        let mut d = desc();
        d.background = Background::Template(TemplateRef::Builtin("Blank".into()));
        let mut want = b"paperline-thumb\x003\x00".to_vec();
        want.push(0);
        want.extend_from_slice(&[0; 32]);
        want.extend_from_slice(b"TB");
        want.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 5]);
        want.extend_from_slice(b"Blank");
        want.push(0);
        want.push(0);
        want.extend_from_slice(&[0, 0, 0, 1]);
        let g = &d.geometry;
        for v in [g.width, g.height, g.width_pt, g.height_pt]
            .iter()
            .chain(&g.to_pdf)
        {
            want.extend_from_slice(&v.to_bits().to_be_bytes());
        }
        want.extend_from_slice(&[0; 8]);
        assert_eq!(thumb_content_hash(&d, &[], false, 1), Hash::of(&want));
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
        t.disk.wait_idle();
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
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
    fn approximated_thumbnails_stay_in_memory_and_incomplete_ones_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        let mut rough = image(32, 40, 1);
        rough.approximated = true;
        let rough = Arc::new(rough);
        t.keep(key(1, 32), &rough, None);
        assert!(!t.file_of(&key(1, 32)).exists());
        assert!(Arc::ptr_eq(&t.get(&key(1, 32)).unwrap(), &rough));

        let partial = Arc::new(image(32, 40, 4));
        t.keep(key(4, 32), &partial, Some("rm"));
        assert!(!t.file_of(&key(4, 32)).exists());
        assert!(
            t.get(&key(4, 32)).is_none(),
            "an incomplete render is cached nowhere"
        );

        let exact = Arc::new(image(32, 40, 2));
        t.keep(key(2, 32), &exact, None);
        assert!(t.file_of(&key(2, 32)).exists());
        let read = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET)
            .get(&key(2, 32))
            .unwrap();
        assert_eq!(*read, *exact, "every pixel round-trips through the PNG");
    }

    #[test]
    fn png_round_trips_and_its_identity_and_size_are_checked() {
        let img = image(37, 23, 9);
        let id = Hash::of(b"key");
        let png = encode_png(&img, &id).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(identity(&png), Some((id, 37, 23)));
        assert_eq!(decode_png(&png, &id, 37).unwrap(), img);
        assert!(decode_png(&png, &id, 36).is_none(), "another width");
        assert!(
            decode_png(&png, &Hash::of(b"other"), 37).is_none(),
            "another key"
        );
        assert!(decode_png(b"not a png", &id, 37).is_none());
        assert!(
            decode_png(&png[..png.len() / 2], &id, 37).is_none(),
            "truncated"
        );
        // The identity chunk claims a height the pixels do not have.
        let other = encode_png(&image(37, 24, 9), &id).unwrap();
        let mut lying = other.clone();
        let at = lying.windows(4).position(|w| w == ID_CHUNK).unwrap() + 4 + 36;
        lying[at..at + 4].copy_from_slice(&23_u32.to_be_bytes());
        assert_eq!(identity(&lying).map(|i| i.2), Some(23));
        assert!(
            decode_png(&lying, &id, 37).is_none(),
            "a size the pixels do not have"
        );
        assert!(decode_png(&other, &id, 37).is_some());
        // MuPDF without the chunk: not a thumbnail.
        let at = png.windows(4).position(|w| w == ID_CHUNK).unwrap() - 4;
        let mut bare = png[..at].to_vec();
        bare.extend_from_slice(&png[at + 52..]);
        assert!(Image::from_bytes(&bare).is_ok());
        assert!(decode_png(&bare, &id, 37).is_none());
        let mut short = img.clone();
        short.data.pop();
        assert!(encode_png(&short, &id).is_err());
        let empty = RgbaImage {
            width: 0,
            height: 0,
            data: Vec::new(),
            approximated: false,
        };
        assert!(encode_png(&empty, &id).is_err());
        assert_eq!(
            crc32(&[b"123456789"]),
            0xCBF4_3926,
            "the CRC-32 check value"
        );
    }

    /// A cache file of `w × h` RGB pixels `rgb` with the identity chunk of `id` that is a TIFF, not
    /// a PNG: the TIFF header's 8 bytes point into the first "chunk", which holds the TIFF's
    /// directory and pixels; the identity chunk and `IEND` follow, and MuPDF's TIFF reader ignores
    /// them.
    fn tiff_in_chunks(id: &Hash, w: u16, h: u16, rgb: &[u8]) -> Vec<u8> {
        const SHORT: u16 = 3;
        const LONG: u16 = 4;
        // The first chunk's data starts after the header and the chunk's length and type.
        let ifd = 16_u32;
        let tags = [
            (256, SHORT, u32::from(w)),                     // width
            (257, SHORT, u32::from(h)),                     // height
            (258, SHORT, 8),                                // bits per sample
            (259, SHORT, 1),                                // no compression
            (262, SHORT, 2),                                // RGB
            (273, LONG, ifd + 2 + 12 * 9 + 4),              // strip offset: after the directory
            (277, SHORT, 3),                                // samples per pixel
            (278, SHORT, u32::from(h)),                     // rows per strip
            (279, LONG, u32::try_from(rgb.len()).unwrap()), // strip byte count
        ];
        let mut data = u16::try_from(tags.len()).unwrap().to_le_bytes().to_vec();
        for (tag, kind, value) in tags {
            data.extend_from_slice(&u16::to_le_bytes(tag));
            data.extend_from_slice(&kind.to_le_bytes());
            data.extend_from_slice(&1_u32.to_le_bytes());
            data.extend_from_slice(&u32::to_le_bytes(value));
        }
        data.extend_from_slice(&0_u32.to_le_bytes()); // no next directory
        data.extend_from_slice(rgb);
        let mut out = b"II*\0".to_vec();
        out.extend_from_slice(&ifd.to_le_bytes());
        let mut chunk = |kind: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
        };
        chunk(b"tiFF", &data);
        chunk(ID_CHUNK, &identity_bytes(id, u32::from(w), u32::from(h)));
        chunk(b"IEND", &[]);
        out
    }

    #[test]
    fn a_cache_file_that_is_not_a_png_is_never_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let k = key(7, 2);
        let id = key_hash(&k);
        let rgb = [200, 40, 40, 40, 160, 60, 30, 60, 220, 128, 128, 128];
        let tiff = tiff_in_chunks(&id, 2, 2, &rgb);
        assert_eq!(identity(&tiff), Some((id, 2, 2)), "the identity is right");
        let read = Image::from_bytes(&tiff).unwrap();
        assert_eq!(
            (read.width(), read.height(), read.n()),
            (2, 2, 3),
            "MuPDF reads it as an RGB TIFF"
        );
        let got = decode_png(&tiff, &id, 2);
        assert!(got.is_none(), "never decoded: {got:?}");
        // Found in the cache, it is a miss and is deleted.
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        t.keep(k, &Arc::new(image(2, 2, 3)), None);
        let path = t.file_of(&k);
        std::fs::write(&path, &tiff).unwrap();
        let fresh = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        assert!(fresh.get(&k).is_none());
        assert!(!path.exists(), "deleted");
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
    fn a_file_that_cannot_be_read_is_a_miss_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), 0);
        let k = key(5, 16);
        t.keep(k, &Arc::new(image(16, 16, 5)), None);
        let file = t.file_of(&k);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&file).is_ok() {
            use std::io::Write;
            let _ = writeln!(
                io::stderr(),
                "SKIPPED thumbs::tests::a_file_that_cannot_be_read_is_a_miss_and_kept: running as root, file permissions do not apply"
            );
            return;
        }
        assert!(t.get(&k).is_none(), "unreadable: a miss");
        assert!(file.exists(), "kept: the file is not known to be bad");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(t.get(&k).is_some());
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
    fn a_failed_write_leaves_no_part_and_is_logged_once_as_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        let k = key(3, 16);
        assert!(t.claim().unwrap());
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
        t.keep(k, &Arc::new(image(16, 16, 3)), None);
        assert!(t.warned.load(Ordering::Relaxed));
        assert!(t.get(&k).is_some(), "kept in memory");
    }

    #[test]
    fn a_write_past_its_shards_share_evicts_the_least_recently_used_there() {
        let dir = tempfile::tempdir().unwrap();
        let keys = same_shard_keys(7, 32);
        let (old, new) = keys.split_at(6);
        let first = Thumbnailer::with_limits(dir.path().to_owned(), THUMB_BUDGET, u64::MAX, 1000);
        for (i, k) in old.iter().enumerate() {
            first.keep(*k, &Arc::new(image(32, 40, i as u8)), None);
        }
        first.disk.wait_idle();
        let now = SystemTime::now();
        let on_disk = |t: &Thumbnailer, k: &ThumbKey| {
            std::fs::metadata(t.file_of(k))
                .map(|m| m.len())
                .unwrap_or(0)
        };
        for (i, k) in old.iter().enumerate() {
            // Key 0 is the least recently used.
            File::options()
                .write(true)
                .open(first.file_of(k))
                .unwrap()
                .set_modified(now - std::time::Duration::from_secs(3600 * (10 - i as u64)))
                .unwrap();
        }
        let total: u64 = old.iter().map(|k| on_disk(&first, k)).sum();
        let shard = disk::shard_of(&first.file_of(&old[0])).unwrap();

        // A budget whose shard share is just above what the shard holds.
        let budget = (total + 1) * disk::SHARDS as u64;
        let t = Thumbnailer::with_limits(dir.path().to_owned(), THUMB_BUDGET, budget, 1000);
        t.disk.wait_idle();
        assert_eq!(
            t.disk.usage(shard),
            Some(total),
            "the startup pass counts the shard"
        );
        assert!(old.iter().all(|k| t.file_of(k).exists()), "under its share");

        t.keep(new[0], &Arc::new(image(32, 40, 99)), None);
        t.disk.wait_idle();
        let left: u64 = keys.iter().map(|k| on_disk(&t, k)).sum();
        assert!(left <= disk::share(budget) * 9 / 10, "{left} of {total}");
        assert_eq!(t.disk.usage(shard), Some(left));
        assert!(t.file_of(&new[0]).exists(), "never the file just written");
        assert!(
            !t.file_of(&old[0]).exists(),
            "the least recently used goes first"
        );
        assert!(t.file_of(&old[5]).exists());
        assert!(t.get(&old[0]).is_none(), "an evicted thumbnail is a miss");
    }

    /// Every file under `dir` with its bytes, sorted.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_owned()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let ft = e.file_type().unwrap();
                if ft.is_dir() {
                    stack.push(e.path());
                } else {
                    out.push((e.path(), std::fs::read(e.path()).unwrap_or_default()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn a_directory_with_other_contents_loses_nothing_across_writes_restarts_and_sweeps() {
        // A home directory or blob store given by mistake, with files that a sweep of Paperline's
        // own directory would delete: a stale-looking .part, a foreign root file, a blob, a file
        // named like a thumbnail.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".bashrc"), b"export X=1\n").unwrap();
        std::fs::write(root.join("stray.png"), b"x").unwrap();
        std::fs::create_dir(root.join("ab")).unwrap();
        std::fs::write(
            root.join("ab").join(format!("ab{}", "0".repeat(60))),
            b"blob",
        )
        .unwrap();
        let named = root.join("ab").join(format!("ab{}.png", "1".repeat(62)));
        std::fs::write(&named, b"not a thumbnail").unwrap();
        let part = root
            .join("ab")
            .join(format!("ab{}.png.1.2.part", "1".repeat(62)));
        std::fs::write(&part, b"old").unwrap();
        File::options()
            .write(true)
            .open(&part)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(7200))
            .unwrap();
        let before = snapshot(root);

        // A tiny budget and cap, so any pass that ran here would delete.
        let t = Thumbnailer::with_limits(root.to_owned(), THUMB_BUDGET, 1, 2);
        t.disk.wait_idle();
        let k = key(1, 16);
        t.keep(k, &Arc::new(image(16, 16, 1)), None);
        t.disk.wait_idle();
        assert!(t.get(&k).is_some(), "served from memory");
        assert!(t.get(&key(9, 16)).is_none());
        t.disk.wrote(1 << 20, &named);
        t.disk.wait_idle();
        let restarted = Thumbnailer::with_limits(root.to_owned(), THUMB_BUDGET, 1, 2);
        restarted.disk.wait_idle();
        restarted.keep(key(2, 16), &Arc::new(image(16, 16, 2)), None);
        restarted.disk.wait_idle();
        assert_eq!(
            snapshot(root),
            before,
            "nothing written, deleted or changed"
        );
        assert!(!root.join(disk::TAG_NAME).exists(), "never tagged");
    }

    #[test]
    fn the_thumbnail_view_keeps_what_the_key_covers_and_nothing_else() {
        use crate::export::AnchorOffset;
        use crate::vector::{FontFace, TextLine};
        let mut page = ExportPage {
            desc: desc(),
            rm_bytes: None,
            template: Some(builtin_template("P Grid small", NOTE_W, NOTE_H).into()),
            text: vec![TextLine {
                x: 0.0,
                baseline_y: 100.0,
                size_px: 40.0,
                font: FontFace::PlexRegular,
                text: "Synthetic".to_owned(),
                strike: false,
            }],
            hide_template: true,
            anchors: vec![AnchorOffset {
                char_id: pl_format::crdt::CrdtId {
                    author: 1,
                    counter: 2,
                },
                x: 5.0,
                y: 6.0,
            }],
            images: vec![([3; 16], Arc::from(&b"png"[..]))],
        };
        let view = thumbnail_view(&page);
        assert!(view.text.is_empty() && view.anchors.is_empty());
        assert!(view.template.is_none(), "the descriptor names no template");
        assert!(view.hide_template);
        assert_eq!(view.images.len(), 1);
        page.desc.background = Background::Template(TemplateRef::Builtin("P Lines small".into()));
        assert_eq!(
            thumbnail_view(&page).template,
            Some(builtin_template("P Lines small", NOTE_W, NOTE_H).into()),
            "the descriptor's built-in template, at its size"
        );
        page.desc.background = Background::Template(TemplateRef::Methods(Hash::of(b"m")));
        assert!(
            thumbnail_view(&page).template.is_none(),
            "never a Methods template"
        );
    }

    #[test]
    fn a_thumbnail_larger_than_a_shards_share_stays_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let big = Arc::new(image(64, 64, 7));
        let png = encode_png(&big, &key_hash(&key(1, 64))).unwrap().len() as u64;
        // A share one byte too small for it.
        let t = Thumbnailer::with_limits(
            dir.path().to_owned(),
            THUMB_BUDGET,
            (png - 1) * disk::SHARDS as u64,
            1000,
        );
        t.keep(key(1, 64), &big, None);
        t.disk.wait_idle();
        assert!(!t.file_of(&key(1, 64)).exists(), "never written");
        assert!(
            Arc::ptr_eq(&t.get(&key(1, 64)).unwrap(), &big),
            "kept in memory"
        );
        let fits = Thumbnailer::with_limits(
            dir.path().to_owned(),
            THUMB_BUDGET,
            png * disk::SHARDS as u64,
            1000,
        );
        fits.keep(key(1, 64), &big, None);
        fits.disk.wait_idle();
        assert!(
            fits.file_of(&key(1, 64)).exists(),
            "a share as large as it holds it"
        );
    }

    #[test]
    fn a_tag_that_cannot_be_read_for_a_while_never_turns_the_disk_cache_off() {
        let dir = tempfile::tempdir().unwrap();
        let t = Thumbnailer::new(dir.path().to_owned(), THUMB_BUDGET);
        t.keep(key(1, 16), &Arc::new(image(16, 16, 1)), None);
        assert!(t.file_of(&key(1, 16)).exists());
        let tag = dir.path().join(disk::TAG_NAME);
        // The tag cannot be read (a directory in its place: an error whoever runs the test).
        std::fs::remove_file(&tag).unwrap();
        std::fs::create_dir(&tag).unwrap();
        t.keep(key(2, 16), &Arc::new(image(16, 16, 2)), None);
        assert!(!t.file_of(&key(2, 16)).exists(), "not written meanwhile");
        assert!(t.get(&key(2, 16)).is_some(), "kept in memory");
        assert!(
            !*t.not_ours.lock().unwrap(),
            "not taken for another program's"
        );
        std::fs::remove_dir(&tag).unwrap();
        std::fs::write(&tag, disk::TAG).unwrap();
        t.keep(key(3, 16), &Arc::new(image(16, 16, 3)), None);
        assert!(
            t.file_of(&key(3, 16)).exists(),
            "written again once it reads"
        );
    }
}
