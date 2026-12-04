// SPDX-License-Identifier: AGPL-3.0-or-later
//! Index parsing: anything that parses serialises to text that parses again with the same
//! entries and names, in both schemas; `parse_verified` against the bytes' own sha256 agrees
//! with `parse` on every input (phase B reads indexes through it).
#![no_main]

use libfuzzer_sys::fuzz_target;
use pl_format::ids::Hash;
use pl_format::index::{Index, Schema};

fuzz_target!(|data: &[u8]| {
    let verified = Index::parse_verified(data, &Hash::of(data));
    if let Ok(index) = Index::parse(data) {
        for schema in [Schema::V3, Schema::V4] {
            let bytes = index.serialize(schema);
            let again = Index::parse(&bytes).expect("a serialised index parses");
            assert_eq!(again.lines().len(), index.lines().len());
            assert!(
                again
                    .lines()
                    .iter()
                    .zip(index.lines())
                    .all(|(a, b)| a.name == b.name && a.hash == b.hash && a.size == b.size)
            );
            assert_eq!(again.name(schema), index.name(schema));
        }
        assert!(index.verify_name(data, &index.name(Schema::V3)));
        assert!(verified == Ok(index), "parse_verified agrees with parse");
    } else {
        assert!(verified.is_err(), "parse_verified agrees with parse");
    }
});
