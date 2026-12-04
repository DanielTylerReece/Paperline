// SPDX-License-Identifier: AGPL-3.0-or-later
//! `.rm` parsing: a parsed file encodes back to the input byte for byte (spec §7.2 W1), and its
//! scene and clock never panic.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pl_format::rm::file::RmFile;

fuzz_target!(|data: &[u8]| {
    if let Ok(file) = RmFile::parse(data) {
        assert!(file.encode() == data, "lossless passthrough");
        let _ = file.clock();
        let _ = file.is_newer_than_catalogue();
        if let Ok(scene) = file.scene() {
            let _ = scene.layers().len();
            let _ = scene.text().map(|t| t.paragraphs.len());
            let _ = scene.flags();
        }
    }
});
