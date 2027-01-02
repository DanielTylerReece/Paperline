// SPDX-License-Identifier: AGPL-3.0-or-later
//! The process's first SQLite connections, opened on several threads at once (G44). The state SQLite
//! builds lazily is a data race there (see `pl_store::sqlite`), which only ThreadSanitizer sees: the
//! nightly `tsan` job runs this file. One test in its own binary, so that no connection was opened
//! before it.

use std::sync::Barrier;

use pl_store::catalogue::StoreHandle;
use pl_store::paths::{AccountKey, Paths};

#[test]
fn the_first_catalogues_of_a_process_open_on_several_threads_at_once() {
    const THREADS: usize = 4;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::for_tests(dir.path());
    let start = Barrier::new(THREADS);
    std::thread::scope(|s| {
        for n in 0..THREADS {
            let account = paths.account_dir(&AccountKey::derive(
                "https://cloud.example.test",
                &format!("user-{n:04}"),
            ));
            let start = &start;
            s.spawn(move || {
                start.wait();
                let store = StoreHandle::open(&account).unwrap();
                assert!(!store.was_rebuilt());
            });
        }
    });
}
