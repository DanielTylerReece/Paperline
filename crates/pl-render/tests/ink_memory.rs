// SPDX-License-Identifier: AGPL-3.0-or-later
//! Task C6, fix round 1 (review I1): a hostile translucent stroke cannot make page tessellation
//! allocate past the page budget. The allocator below counts every heap byte of this process
//! (its own test binary, so no other crate's tests share the count), and the peak during
//! `tessellate_page` is compared with `PAGE_INK_BUDGET`. The tests share the counters, so each
//! holds [`SERIAL`] while it measures: under plain `cargo test` they are threads of one process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// Held by every test while it measures, so no other test allocates into its count.
static SERIAL: Mutex<()> = Mutex::new(());

use pl_format::fixtures;
use pl_format::rm::blocks::{BlockView, Line, Point, encode_block};
use pl_format::rm::file::RmFile;
use pl_render::ink::{PAGE_INK_BUDGET, tessellate_page};
use pl_render::pens::PenRegistry;

/// The system allocator, counting live and peak bytes.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded unchanged to `System`; the counters only observe sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed on as it is.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), SeqCst) + layout.size();
            PEAK.fetch_max(now, SeqCst);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), SeqCst);
        // SAFETY: `ptr` came from `alloc` above with this `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Starts a measurement: the peak is reset to what is live now, which is returned.
fn start() -> usize {
    let live = LIVE.load(SeqCst);
    PEAK.store(live, SeqCst);
    live
}

/// Bytes allocated at the peak since `start` returned `base`.
fn peak_since(base: usize) -> usize {
    PEAK.load(SeqCst).saturating_sub(base)
}

/// A page with one stroke of pen `tool` and `points` points zigzagging 12 units across, over and
/// over the same 1,500 units: every point is kept, every point turns sharply (a disc), and the
/// stroke crosses itself everywhere, all inside the drawable range.
fn hostile_page(tool: u32, points: usize) -> Vec<u8> {
    let bytes = fixtures::pen_page(30, tool, 1, 2);
    let file = RmFile::parse(&bytes).unwrap();
    let mut out = bytes[..43].to_vec();
    for b in file.blocks() {
        let h = b.header();
        match b.view() {
            Some(BlockView::Line(item)) if item.line.is_some() => {
                let mut item = item.clone();
                let line: &mut Line = item.line.as_mut().unwrap();
                line.points = (0..points)
                    .map(|i| Point {
                        x: (i % 2) as f32 * 12.0,
                        y: ((i / 2) % 1000) as f32 * 1.5,
                        speed: 10,
                        width: 100,
                        direction: 0,
                        pressure: 150,
                    })
                    .collect();
                out.extend(
                    encode_block(&BlockView::Line(item), h.kind, h.min_version, h.cur_version)
                        .unwrap(),
                );
            }
            _ => {
                out.extend(h.len.to_le_bytes());
                out.extend([0, h.min_version, h.cur_version, h.kind]);
                out.extend(b.raw());
            }
        }
    }
    out
}

/// The highlighter (translucent outline) and the ballpoint (capsules).
const HIGHLIGHTER: u32 = 18;
const BALLPOINT: u32 = 15;
/// Allowance for what is neither budgeted nor proportional to the stroke: the builder and rayon
/// bookkeeping and logging. Small on purpose: without lyon's reservation the peaks below rise
/// about 1.9 MB past the budget, and this must not hide that.
const SLACK: usize = 512 << 10;

fn measure(tool: u32, points: usize) -> (usize, pl_render::ink::PageInk) {
    let bytes = hostile_page(tool, points);
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let pens = PenRegistry::builtin();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let base = start();
    let ink = pool.install(|| tessellate_page(&scene, &pens, 0.25, 0));
    (peak_since(base), ink)
}

#[test]
fn a_hostile_translucent_stroke_never_allocates_past_the_page_budget() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Positive control: the counter sees a large allocation inside a measurement.
    let base = start();
    let big = vec![1_u8; 64 << 20];
    assert!(peak_since(base) >= 64 << 20 && big.iter().all(|&b| b == 1));
    drop(big);

    let budget = PAGE_INK_BUDGET as usize;
    // A million points: the segment list alone (28 B a point) passes the budget, so the stroke
    // is refused before the pen model builds anything for it (fix round 2).
    let (peak, ink) = measure(HIGHLIGHTER, 1_000_000);
    let bound = budget + SLACK;
    println!(
        "1,000,000 points: peak {peak} B (bound {bound} B), meshes {}",
        ink.meshes.len()
    );
    assert!(peak <= bound, "{peak} > {bound}");
    assert!(ink.over_budget && ink.meshes.is_empty());

    // 100,000 and 200,000 points: queued (the segment list is inside the budget), simplified, and
    // either refused before lyon (no room for a call) or split into pieces of at most 16,384
    // endpoints until the budget is spent. Either way the peak stays within the budget.
    for points in [100_000, 200_000] {
        let (peak, ink) = measure(HIGHLIGHTER, points);
        let bound = budget + SLACK;
        println!(
            "{points} points: peak {peak} B (bound {bound} B), meshes {}",
            ink.meshes.len()
        );
        assert!(peak <= bound, "{peak} > {bound}");
        assert!(ink.over_budget);
    }
}

/// A page of `capsules` ballpoint strokes of 100 points, then one hostile highlighter of `points`.
fn crowded_page(capsules: u32, points: usize) -> Vec<u8> {
    let bytes = fixtures::pen_page(31, 15, capsules + 1, 100);
    let file = RmFile::parse(&bytes).unwrap();
    let mut out = bytes[..43].to_vec();
    let mut n = 0;
    for b in file.blocks() {
        let h = b.header();
        match b.view() {
            Some(BlockView::Line(item)) if item.line.is_some() => {
                let mut item = item.clone();
                if n == capsules {
                    let line: &mut Line = item.line.as_mut().unwrap();
                    line.tool = 18;
                    line.points = (0..points)
                        .map(|i| Point {
                            x: (i % 2) as f32 * 12.0,
                            y: ((i / 2) % 1000) as f32 * 1.5,
                            speed: 10,
                            width: 100,
                            direction: 0,
                            pressure: 150,
                        })
                        .collect();
                }
                n += 1;
                out.extend(
                    encode_block(&BlockView::Line(item), h.kind, h.min_version, h.cur_version)
                        .unwrap(),
                );
            }
            _ => {
                out.extend(h.len.to_le_bytes());
                out.extend([0, h.min_version, h.cur_version, h.kind]);
                out.extend(b.raw());
            }
        }
    }
    out
}

#[test]
fn lyon_memory_is_reserved_before_a_call_on_a_nearly_full_page() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // About 22 MB of capsule meshes first (one thread: the strokes are drawn in z-order), then a
    // hostile highlighter. lyon would need about 8 MB for one 16,384-endpoint piece; the page has
    // about 1.5 MB left, so the call is refused before lyon allocates anything.
    let bytes = crowded_page(1590, 20_000);
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let pens = PenRegistry::builtin();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let base = start();
    let ink = pool.install(|| tessellate_page(&scene, &pens, 0.25, 0));
    let peak = peak_since(base);
    let bound = PAGE_INK_BUDGET as usize + SLACK;
    println!(
        "crowded page: peak {peak} B (bound {bound} B), meshes {}",
        ink.meshes.len()
    );
    assert!(peak <= bound, "{peak} > {bound}");
    assert!(ink.over_budget);
    let quads: usize = ink
        .meshes
        .iter()
        .filter(|m| m.blend == pl_render::ink::Blend::Normal)
        .map(|m| m.vertices.len() / 4)
        .sum();
    assert_eq!(quads, 1590 * 99, "every capsule stroke is drawn");
}

#[test]
fn a_hostile_capsule_stroke_never_allocates_past_the_page_budget() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let bound = PAGE_INK_BUDGET as usize + SLACK;
    // A million points: the segment list the pen model lends capsule strokes would pass the
    // budget on its own, so the stroke is refused before it is built.
    let (peak, ink) = measure(BALLPOINT, 1_000_000);
    println!(
        "capsules, 1,000,000 points: peak {peak} B (bound {bound} B), meshes {}",
        ink.meshes.len()
    );
    assert!(peak <= bound, "{peak} > {bound}");
    assert!(ink.over_budget && ink.meshes.is_empty());
    // 400,000 points: the segment list (11.2 MB) is charged, then quads are drawn until the budget
    // is spent; the list and the meshes together stay within it.
    let (peak, ink) = measure(BALLPOINT, 400_000);
    println!(
        "capsules, 400,000 points: peak {peak} B (bound {bound} B), meshes {}",
        ink.meshes.len()
    );
    assert!(peak <= bound, "{peak} > {bound}");
    assert!(ink.over_budget && !ink.meshes.is_empty());
}
