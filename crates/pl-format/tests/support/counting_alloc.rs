// SPDX-License-Identifier: AGPL-3.0-or-later
//! A counting global allocator for tests that measure memory: the system allocator, with one
//! tally of live bytes and one peak per thread, so parallel tests do not disturb each other, plus
//! allocation counts per thread and for the whole process, for work done on threads a test cannot
//! reach (a store's writer thread). A global allocator belongs to one test binary; a test file
//! that measures pulls this in with `#[path = "support/counting_alloc.rs"] mod counting_alloc;`
//! (another crate's tests use a path to this file, so there is one allocator to audit). Each
//! binary uses only some of the helpers.
#![allow(dead_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// The system allocator, counting the bytes each thread has live and the peak since a reset.
struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

/// Allocations (a `realloc` counts as one) and bytes allocated by every thread of the process.
static PROCESS_ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static PROCESS_BYTES: AtomicU64 = AtomicU64::new(0);

/// Per-thread tallies that another thread can read: each thread takes the next slot at its first
/// allocation (threads past the last slot share it); a slot keeps its allocations, bytes and the
/// sizes of its last `RECENT` allocations, for finding which thread allocated what.
pub const SLOTS: usize = 64;
pub const RECENT: usize = 4;
static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);
static SLOT_ALLOCATIONS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static SLOT_BYTES: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static SLOT_RECENT: [[AtomicU64; RECENT]; SLOTS] =
    [const { [const { AtomicU64::new(0) }; RECENT] }; SLOTS];
static SLOT_RECENT_NEXT: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];

thread_local! {
    static SLOT: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// This thread's slot, taken at its first use.
fn slot() -> usize {
    SLOT.try_with(|s| {
        if s.get() == usize::MAX {
            s.set(NEXT_SLOT.fetch_add(1, Ordering::Relaxed).min(SLOTS - 1));
        }
        s.get()
    })
    .unwrap_or(SLOTS - 1)
}

fn count(delta: isize) {
    // `try_with` because the allocator also runs while a thread's locals are torn down.
    let _ = LIVE.try_with(|live| {
        let now = live.get() + delta;
        live.set(now);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
    });
}

/// Records one allocation of `bytes`.
fn allocated(bytes: usize) {
    let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
    PROCESS_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    PROCESS_BYTES.fetch_add(bytes, Ordering::Relaxed);
    let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
    let _ = BYTES.try_with(|n| n.set(n.get() + bytes));
    let s = slot();
    SLOT_ALLOCATIONS[s].fetch_add(1, Ordering::Relaxed);
    SLOT_BYTES[s].fetch_add(bytes, Ordering::Relaxed);
    let at = SLOT_RECENT_NEXT[s].fetch_add(1, Ordering::Relaxed) % RECENT;
    SLOT_RECENT[s][at].store(bytes, Ordering::Relaxed);
}

/// This thread's slot (see [`slot_allocations`]).
pub fn this_thread_slot() -> usize {
    slot()
}

/// `(allocations, bytes)` of every slot so far, one per thread in order of first allocation.
pub fn slot_allocations() -> [(u64, u64); SLOTS] {
    std::array::from_fn(|s| {
        (
            SLOT_ALLOCATIONS[s].load(Ordering::Relaxed),
            SLOT_BYTES[s].load(Ordering::Relaxed),
        )
    })
}

/// The sizes of slot `s`'s last `RECENT` allocations, oldest first.
pub fn slot_recent_sizes(s: usize) -> [u64; RECENT] {
    let next = SLOT_RECENT_NEXT[s].load(Ordering::Relaxed);
    std::array::from_fn(|i| SLOT_RECENT[s][(next + i) % RECENT].load(Ordering::Relaxed))
}

// SAFETY: every call is forwarded unchanged to `System`; the tallies are plain thread-local and
// atomic arithmetic that never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            count(layout.size() as isize);
            allocated(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(layout.size() as isize);
            allocated(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) };
        count(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: same contract as the caller's.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            count(new_size as isize - layout.size() as isize);
            allocated(new_size);
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Runs `f` and returns its result with the most bytes this thread had allocated at once while it
/// ran, above what was live when it started (the result's own heap is included).
pub fn peak_bytes<R>(f: impl FnOnce() -> R) -> (R, usize) {
    let base = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(base));
    let r = f();
    let peak = PEAK.with(Cell::get);
    (r, usize::try_from(peak - base).unwrap_or(0))
}

/// `(allocations, bytes allocated)` by this thread so far (a `realloc` counts as one).
pub fn thread_allocations() -> (u64, u64) {
    (ALLOCATIONS.with(Cell::get), BYTES.with(Cell::get))
}

/// `(allocations, bytes allocated)` by every thread of the process so far; frees are not
/// subtracted, so the difference of two readings is what was allocated in between, anywhere.
pub fn process_allocations() -> (u64, u64) {
    (
        PROCESS_ALLOCATIONS.load(Ordering::Relaxed),
        PROCESS_BYTES.load(Ordering::Relaxed),
    )
}
