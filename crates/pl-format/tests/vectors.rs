// SPDX-License-Identifier: AGPL-3.0-or-later
//! R2 §3.4 test vectors, reproduced exactly (spec §15.1). Every value was also recomputed with
//! `sha256sum` and `rhash --crc32c` when the plan was written (2026-11-29). DOC is the C0 id
//! `DOC_TEST`.

use pl_format::ids::Hash;
use pl_format::index::{Index, Schema, check_crc32c_header, crc32c_header};

const DOC: &str = "11111111-2222-4333-8444-555555555555";
const CONTENT: &[u8] = b"{}";
const METADATA: &[u8] = br#"{"createdTime":"1767225600000","lastModified":"1767225600000","parent":"","pinned":false,"type":"CollectionType","visibleName":"Test"}"#;
const CONTENT_SHA: &str = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
const METADATA_SHA: &str = "7bc22a055a97c1e0501160b47d9619f9ffc19d5b19f459fd565a3d075c25ab36";
const V3_DOC_NAME: &str = "2e2dd8c0b2103771c6ec4e45a3dd074c582aa1edd087d7412f338a850a6ff971";
const V4_DOC_NAME: &str = "6d52ffa8c511ed3d751adc149e5e301dffff0d6b40e829734dbc26a1ac39989a";

fn hex(h: &str) -> Hash {
    Hash::from_hex(h).unwrap()
}

fn v3_doc() -> String {
    format!("3\n{CONTENT_SHA}:0:{DOC}.content:0:2\n{METADATA_SHA}:0:{DOC}.metadata:0:134\n")
}

fn v4_doc() -> String {
    format!(
        "4\n0:{DOC}:2:136\n{CONTENT_SHA}:0:{DOC}.content:0:2\n{METADATA_SHA}:0:{DOC}.metadata:0:134\n"
    )
}

#[test]
fn crc32c_values() {
    assert_eq!(
        crc32c_header(b"123456789"),
        "crc32c=4waSgw==",
        "the CRC-32C check value 0xE3069283"
    );
    assert_eq!(crc32c_header(b""), "crc32c=AAAAAA==");
    assert_eq!(crc32c_header(CONTENT), "crc32c=KXvQqg==");
    assert_eq!(crc32c_header(METADATA), "crc32c=q+chRg==");
    assert!(check_crc32c_header("crc32c=4waSgw==", b"123456789"));
    assert!(
        check_crc32c_header("md5=AAAA, crc32c=4waSgw==", b"123456789"),
        "GCS sends several hashes in one header"
    );
    assert!(!check_crc32c_header("crc32c=4waSgw==", b"123456780"));
    assert!(!check_crc32c_header("md5=AAAA", b"123456789"));
}

#[test]
fn file_blobs_are_named_by_sha256() {
    assert_eq!(METADATA.len(), 134);
    assert_eq!(Hash::of(CONTENT), hex(CONTENT_SHA));
    assert_eq!(Hash::of(METADATA), hex(METADATA_SHA));
}

#[test]
fn a_v3_doc_index_is_named_by_hash_of_hashes_not_by_its_bytes() {
    let bytes = v3_doc();
    let index = Index::parse(bytes.as_bytes()).unwrap();
    assert_eq!(index.schema(), Schema::V3);
    assert_eq!(index.name(Schema::V3), hex(V3_DOC_NAME));
    assert_eq!(
        Hash::of(bytes.as_bytes()),
        hex("ab5338203981cf7b4a55fdb4cc11a00aef1e3beda432760000dcccd991092305")
    );
    assert_eq!(index.serialize(Schema::V3), bytes.as_bytes());
    assert!(index.verify_name(bytes.as_bytes(), &hex(V3_DOC_NAME)));
}

#[test]
fn the_v3_root() {
    let bytes = format!("3\n{V3_DOC_NAME}:80000000:{DOC}:2:136\n");
    let index = Index::parse(bytes.as_bytes()).unwrap();
    assert_eq!(
        index.name(Schema::V3),
        hex("d9dee6c719f4d08ac8b63ec8f94c50918156c953a38af0bc188681bc9d78b8ed")
    );
    // Not in R2, computed for this plan: the bytes' own sha256, which is NOT the name.
    assert_eq!(
        Hash::of(bytes.as_bytes()),
        hex("9645b86a2b3367271d91e1ad5dfd141435f34b486bf01a816c5fa0d376e7713e")
    );
}

#[test]
fn v4_indexes_are_named_by_the_sha256_of_their_bytes() {
    let doc = v4_doc();
    let index = Index::parse(doc.as_bytes()).unwrap();
    assert_eq!(index.schema(), Schema::V4);
    assert_eq!(index.name(Schema::V4), hex(V4_DOC_NAME));
    assert_eq!(Hash::of(doc.as_bytes()), hex(V4_DOC_NAME));
    let root = format!("4\n0:.:1:136\n{V4_DOC_NAME}:0:{DOC}:2:136\n");
    assert_eq!(
        Index::parse(root.as_bytes()).unwrap().name(Schema::V4),
        hex("a1d00a876eda7c3b2fd18a71201e5f607be30731b279370ff9a5213efa315d2d")
    );
    let rmapi_style = format!("4\n0:.:1:136\n{V3_DOC_NAME}:0:{DOC}:2:136\n");
    assert_eq!(
        Index::parse(rmapi_style.as_bytes())
            .unwrap()
            .name(Schema::V4),
        hex("a1450a5b272338d0eaa386b09fbe40dbed207d9ef51935a20678e1230b984c76")
    );
    assert_eq!(crc32c_header(rmapi_style.as_bytes()), "crc32c=/VYZwA==");
}

#[test]
fn the_v3_doc_index_converts_to_the_v4_vector() {
    let index = Index::parse(v3_doc().as_bytes()).unwrap();
    assert_eq!(index.serialize(Schema::V4), v4_doc().into_bytes());
    assert_eq!(index.name(Schema::V4), hex(V4_DOC_NAME));
}

#[test]
fn the_empty_v3_index_is_named_by_the_empty_sha256() {
    let index = Index::parse(b"3\n").unwrap();
    assert!(index.lines().is_empty());
    assert_eq!(index.name(Schema::V3), Hash::EMPTY_SHA256);
}

#[test]
fn an_rmfakecloud_schema_4_root_named_by_hash_of_hashes_verifies() {
    // R2 §3.3: rmfakecloud with HASH_SCHEMA_VERSION=4 writes a `4` header and summary but keeps
    // 80000000 and names the root with hash-of-hashes.
    let root = format!("4\n0:.:1:136\n{V3_DOC_NAME}:80000000:{DOC}:2:136\n");
    let index = Index::parse(root.as_bytes()).unwrap();
    let hoh = index.name(Schema::V3);
    assert_eq!(
        hoh,
        hex("d9dee6c719f4d08ac8b63ec8f94c50918156c953a38af0bc188681bc9d78b8ed")
    );
    assert!(index.verify_name(root.as_bytes(), &hoh));
    assert!(index.verify_name(root.as_bytes(), &Hash::of(root.as_bytes())));
    assert!(!index.verify_name(root.as_bytes(), &hex(V4_DOC_NAME)));
    assert_eq!(
        index.serialize(Schema::V4),
        root.as_bytes(),
        "kept byte for byte, 80000000 included"
    );
}
