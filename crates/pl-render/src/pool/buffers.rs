// SPDX-License-Identifier: AGPL-3.0-or-later
//! A free list of tile allocations, so steady-state rendering allocates nothing (spec §16.4). Task C2a.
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

    /// A zero-filled `Vec` of exactly `len` bytes, reusing a free allocation of at least that capacity.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn take(&self, len: usize) -> Vec<u8> {
        if len == 0 {
            // Needs no allocation, so it must not spend a kept one.
            return Vec::new();
        }
        let reused = {
            let mut free = self.free();
            free.iter()
                .position(|v| v.capacity() >= len)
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

    /// Returns an allocation; dropped when the list already holds `max_free`. A `Vec` without
    /// capacity holds no allocation, so it never takes a slot.
    pub(crate) fn give(&self, data: Vec<u8>) {
        if data.capacity() == 0 {
            return;
        }
        let mut free = self.free();
        if free.len() < self.max_free {
            free.push(data);
        }
    }

    /// Allocations waiting for reuse.
    #[allow(dead_code)] // used by Task C2b, which removes this line
    pub(crate) fn free_count(&self) -> usize {
        self.free().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::PooledBuffer;

    #[test]
    fn a_dropped_buffer_is_reused_without_a_new_allocation() {
        let pool = BufferPool::new(4);
        let data = pool.take(512 * 512 * 4);
        assert_eq!(data.len(), 512 * 512 * 4);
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
        assert_eq!(pool.take(100).len(), 100);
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
