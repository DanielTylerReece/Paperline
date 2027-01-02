// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.rmdoc` (zip) reading, an untrusted user import: it never panics, and whatever it accepts
//! writes back to an archive that reads as the same entries in the same order. Run with
//! `-rss_limit_mb=2560` (see `fuzz/Cargo.toml`): an accepted archive may inflate far past its size.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pl_format::rmdoc::{read_rmdoc, write_rmdoc};

fuzz_target!(|data: &[u8]| {
    if let Ok(entries) = read_rmdoc(data) {
        let zip = write_rmdoc(&entries).expect("entries read from an .rmdoc write back");
        let again = read_rmdoc(&zip).expect("a written .rmdoc reads back");
        assert!(
            again == entries,
            "the written archive holds the same entries in the same order"
        );
    }
});
