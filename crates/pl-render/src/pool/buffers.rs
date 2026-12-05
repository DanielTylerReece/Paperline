// SPDX-License-Identifier: AGPL-3.0-or-later
//! A bounded free list of tile pixel allocations: a tile buffer dropped by its receiver returns
//! here, and a later tile reuses it instead of allocating again. Task C2a.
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

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Allocations of returned [`PooledBuffer`](crate::pool::PooledBuffer)s, kept for reuse.
pub(crate) struct BufferPool {
    free: Mutex<Vec<Vec<u8>>>,
    max_free: usize,
}

impl BufferPool {
    /// A pool that keeps at most `max_free` returned allocations.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn new(max_free: usize) -> Arc<BufferPool> {
        Arc::new(BufferPool {
            free: Mutex::new(Vec::new()),
            max_free,
        })
    }

    /// The free list, recovered if a panicking job poisoned the lock (spec §8.2 per-job isolation).
    fn free(&self) -> MutexGuard<'_, Vec<Vec<u8>>> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A zero-filled `Vec` of exactly `len` bytes, reusing the smallest free allocation of at least
    /// that capacity (best fit, so a small edge tile does not take a full tile's buffer).
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn take(&self, len: usize) -> Vec<u8> {
        if len == 0 {
            // Needs no allocation, so it must not spend a kept one.
            return Vec::new();
        }
        let reused = {
            let mut free = self.free();
            free.iter()
                .enumerate()
                .filter(|(_, v)| v.capacity() >= len)
                .min_by_key(|(_, v)| v.capacity())
                .map(|(i, _)| i)
                .map(|i| free.swap_remove(i))
        };
        match reused {
            Some(mut data) => {
                // Zeroing and resizing happen outside the lock; `resize` cannot reallocate here.
                data.clear();
                data.resize(len, 0);
                data
            }
            None => vec![0; len],
        }
    }

    /// Returns an allocation. While fewer than `max_free` are kept it is added; otherwise it
    /// replaces the smallest kept allocation if it is larger (so a list full of small edge-tile
    /// buffers cannot turn every full tile buffer away), and the smaller of the two is freed. A
    /// `Vec` without capacity holds no allocation, so it never takes a slot.
    pub(crate) fn give(&self, data: Vec<u8>) {
        if data.capacity() == 0 {
            return;
        }
        let freed = {
            let mut free = self.free();
            if free.len() < self.max_free {
                free.push(data);
                return;
            }
            match free.iter_mut().min_by_key(|v| v.capacity()) {
                Some(smallest) if smallest.capacity() < data.capacity() => {
                    std::mem::replace(smallest, data)
                }
                _ => data,
            }
        };
        // Freed after the lock is released.
        drop(freed);
    }

    /// Frees every kept allocation and returns how many there were: for when every window is
    /// hidden or the system reports memory pressure (spec §13.1). Buffers in use are untouched and
    /// still return to the (now empty) list when dropped; later takes allocate as needed.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn release_kept(&self) -> usize {
        let kept = std::mem::take(&mut *self.free());
        // The guard was a temporary of the line above, so the allocations are freed unlocked.
        kept.len()
    }

    /// Allocations waiting for reuse. Test-only: nothing outside the tests needs the count.
    #[cfg(test)]
    pub(crate) fn free_count(&self) -> usize {
        self.free().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::PooledBuffer;

    #[test]
    fn releasing_the_kept_buffers_frees_them_and_the_pool_keeps_working() {
        let pool = BufferPool::new(4);
        let live = PooledBuffer::new(pool.take(64), 4, 4, &pool);
        kept(&pool, 1024);
        kept(&pool, 2048);
        assert_eq!(pool.free_count(), 2);
        assert_eq!(pool.release_kept(), 2);
        assert_eq!(pool.free_count(), 0, "nothing is kept after a release");
        assert_eq!(pool.release_kept(), 0);
        assert_eq!(pool.take(512).len(), 512, "takes still work");
        drop(live);
        assert_eq!(
            pool.free_count(),
            1,
            "a buffer in use during the release still returns"
        );
    }

    #[test]
    fn a_dropped_buffer_is_reused_without_a_new_allocation() {
        let pool = BufferPool::new(4);
        let mut data = pool.take(512 * 512 * 4);
        assert_eq!(data.len(), 512 * 512 * 4);
        data.fill(0xAB); // a rendered tile, so the zero-fill check below can fail
        let ptr = data.as_ptr();
        drop(PooledBuffer::new(data, 512, 512, &pool));
        assert_eq!(pool.free_count(), 1);
        let again = pool.take(512 * 512 * 4);
        assert_eq!(again.as_ptr(), ptr, "the same allocation came back");
        assert!(
            again.iter().all(|&b| b == 0),
            "a reused buffer comes back zero-filled"
        );
    }

    #[test]
    fn the_free_list_is_capped_and_small_requests_reuse_large_buffers() {
        let pool = BufferPool::new(2);
        for _ in 0..3 {
            let data = pool.take(16);
            pool.give(data);
        }
        let bufs: Vec<Vec<u8>> = (0..3).map(|_| pool.take(1024)).collect();
        for b in bufs {
            pool.give(b);
        }
        assert_eq!(pool.free_count(), 2, "at most max_free buffers are kept");
        let small = pool.take(100);
        assert_eq!(small.len(), 100);
        assert!(
            small.capacity() >= 1024,
            "a kept large buffer, not a new 100-byte one"
        );
        assert_eq!(pool.free_count(), 1, "the request spent a kept buffer");
    }

    /// Gives the pool an allocation of `capacity` bytes; returns its address.
    fn kept(pool: &BufferPool, capacity: usize) -> *const u8 {
        let v: Vec<u8> = Vec::with_capacity(capacity);
        let ptr = v.as_ptr();
        pool.give(v);
        ptr
    }

    #[test]
    fn a_request_takes_the_smallest_free_buffer_that_fits() {
        let pool = BufferPool::new(4);
        kept(&pool, 64);
        kept(&pool, 4096);
        let fits = kept(&pool, 1024);
        let got = pool.take(100);
        assert_eq!(
            got.as_ptr(),
            fits,
            "the 1,024-byte buffer, not the first one that fits"
        );
        assert_eq!(got.len(), 100);
        assert!((1024..4096).contains(&got.capacity()));
        assert_eq!(pool.free_count(), 2);
    }

    #[test]
    fn a_full_pool_swaps_its_smallest_buffer_for_a_larger_one_and_drops_a_smaller_one() {
        let pool = BufferPool::new(2);
        kept(&pool, 16);
        let small = kept(&pool, 32);
        let large = kept(&pool, 1024);
        assert_eq!(pool.free_count(), 2, "still capped at max_free");
        let got = pool.take(1000);
        assert_eq!(
            got.as_ptr(),
            large,
            "the 1,024-byte buffer replaced the 16-byte one"
        );
        pool.give(got);
        kept(&pool, 8);
        assert_eq!(
            pool.free_count(),
            2,
            "a buffer smaller than every kept one is dropped"
        );
        let fits_small = pool.take(20);
        assert_eq!(fits_small.as_ptr(), small);
        let fits_large = pool.take(1000);
        assert_eq!(fits_large.as_ptr(), large);
        assert_eq!(pool.free_count(), 0);
    }

    #[test]
    fn zero_sized_requests_and_returns_leave_the_free_list_alone() {
        let pool = BufferPool::new(2);
        pool.give(Vec::new());
        assert_eq!(
            pool.free_count(),
            0,
            "a Vec without capacity holds nothing to reuse"
        );
        pool.give(pool.take(16));
        assert_eq!(pool.free_count(), 1, "a real allocation is kept");
        assert!(pool.take(0).is_empty());
        assert_eq!(
            pool.free_count(),
            1,
            "an empty request does not spend a kept allocation"
        );
    }

    #[test]
    fn a_lock_poisoned_by_a_panicking_job_is_recovered() {
        let pool = BufferPool::new(2);
        pool.give(pool.take(16));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = pool.free.lock().unwrap();
            panic!("a job panicked while holding the free list");
        }));
        assert!(pool.free.is_poisoned());
        assert_eq!(pool.free_count(), 1, "the kept allocation survived");
        assert_eq!(pool.take(16).len(), 16);
        pool.give(pool.take(32));
        assert_eq!(pool.free_count(), 1);
    }

    #[test]
    fn a_buffer_outliving_its_pool_just_frees() {
        let pool = BufferPool::new(1);
        let buf = PooledBuffer::new(pool.take(64), 4, 4, &pool);
        drop(pool);
        assert_eq!(buf.as_slice().len(), 64);
        drop(buf); // must not panic
    }
}
