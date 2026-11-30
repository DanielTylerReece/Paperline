// SPDX-License-Identifier: AGPL-3.0-or-later
// Benchmark cases for every pub fn in pl-format; included by divan.rs and gungraun.rs.
// Each task adds cases only between its own two marker lines.
macro_rules! cases {
    ($harness:ident) => {
        pl_bench::benches! { $harness;
            // --- a1: ids ---
            hash_of => pl_format::ids::Hash::of {
                setup: vec![0x5au8; 4096],
                run: |bytes: Vec<u8>| pl_format::ids::Hash::of(&bytes),
            }
            hash_from_hex => pl_format::ids::Hash::from_hex {
                setup: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
                run: |s: String| pl_format::ids::Hash::from_hex(&s),
            }
            hash_to_hex => pl_format::ids::Hash::to_hex {
                setup: pl_format::ids::Hash::EMPTY_SHA256,
                run: |h: pl_format::ids::Hash| pl_format::ids::Hash::to_hex(&h),
            }
            doc_name_new => pl_format::ids::DocName::new::<String> {
                setup: "Synthetic notebook".to_owned(),
                run: |s: String| pl_format::ids::DocName::new::<String>(s),
            }
            doc_name_as_str => pl_format::ids::DocName::as_str {
                setup: pl_format::ids::DocName::new("Synthetic notebook"),
                run: |n: pl_format::ids::DocName| pl_format::ids::DocName::as_str(&n).len(),
            }
            // --- end a1 ---
            // --- a2: rm container ---
            // --- end a2 ---
            // --- a3: block views ---
            // --- end a3 ---
            // --- a4: scene ---
            // --- end a4 ---
            // --- a5: indexes ---
            // --- end a5 ---
            // --- a6: json ---
            metadata_parse => pl_format::json::Metadata::parse {
                setup: br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#.to_vec(),
                run: |bytes: Vec<u8>| pl_format::json::Metadata::parse(&bytes).is_ok(),
            }
            metadata_to_bytes => pl_format::json::Metadata::to_bytes {
                setup: pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::to_bytes(&m).len()),
            }
            metadata_visible_name => pl_format::json::Metadata::visible_name {
                setup: pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000","lastModified":"1767225600000","lastOpened":"1767225600000","lastOpenedPage":3,"parent":"","pinned":true,"type":"DocumentType","visibleName":"Synthetic"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::visible_name(&m).as_str().len()),
            }
            metadata_parent => pl_format::json::Metadata::parent {
                setup: pl_format::json::Metadata::parse(br#"{"parent":"bbbbbbbb-0000-4000-8000-000000000001"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::parent(&m)),
            }
            metadata_kind => pl_format::json::Metadata::kind {
                setup: pl_format::json::Metadata::parse(br#"{"type":"CollectionType"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::kind(&m)),
            }
            metadata_pinned => pl_format::json::Metadata::pinned {
                setup: pl_format::json::Metadata::parse(br#"{"pinned":true}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::pinned(&m)),
            }
            metadata_deleted => pl_format::json::Metadata::deleted {
                setup: pl_format::json::Metadata::parse(br#"{"deleted":false}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::deleted(&m)),
            }
            metadata_is_new => pl_format::json::Metadata::is_new {
                setup: pl_format::json::Metadata::parse(br#"{"new":true}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::is_new(&m)),
            }
            metadata_last_modified_ms => pl_format::json::Metadata::last_modified_ms {
                setup: pl_format::json::Metadata::parse(br#"{"lastModified":"1767225600000"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::last_modified_ms(&m)),
            }
            metadata_created_ms => pl_format::json::Metadata::created_ms {
                setup: pl_format::json::Metadata::parse(br#"{"createdTime":"1767225600000"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::created_ms(&m)),
            }
            metadata_last_opened_ms => pl_format::json::Metadata::last_opened_ms {
                setup: pl_format::json::Metadata::parse(br#"{"lastOpened":"1767225600000"}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::last_opened_ms(&m)),
            }
            metadata_last_opened_page => pl_format::json::Metadata::last_opened_page {
                setup: pl_format::json::Metadata::parse(br#"{"lastOpenedPage":3}"#),
                run: |m: Result<pl_format::json::Metadata, pl_format::ids::FormatError>| m.map(|m| pl_format::json::Metadata::last_opened_page(&m)),
            }
            content_parse => pl_format::json::Content::parse {
                setup: { let pages: Vec<String> = (0..500u32).map(|i| format!(r#"{{"id":"cccccccc-0000-4000-8000-{i:012}","idx":{{"timestamp":"1:2","value":"b{}{}"}},"redir":{{"timestamp":"1:2","value":{i}}},"template":{{"timestamp":"1:2","value":"Blank"}}}}"#, char::from(b'a' + (i / 26 % 26) as u8), char::from(b'a' + (i % 26) as u8))).collect(); format!(r#"{{"cPages":{{"pages":[{}]}},"fileType":"pdf","formatVersion":2,"pageCount":500}}"#, pages.join(",")).into_bytes() },
                run: |bytes: Vec<u8>| pl_format::json::Content::parse(&bytes).is_ok(),
            }
            content_to_bytes => pl_format::json::Content::to_bytes {
                setup: pl_format::json::Content::parse(br#"{"fileType":"notebook"}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::to_bytes(&c).len()),
            }
            content_file_type => pl_format::json::Content::file_type {
                setup: pl_format::json::Content::parse(br#"{"fileType":"pdf"}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::file_type(&c)),
            }
            content_format_version => pl_format::json::Content::format_version {
                setup: pl_format::json::Content::parse(br#"{"formatVersion":2}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::format_version(&c)),
            }
            content_pages => pl_format::json::Content::pages {
                setup: { let pages: Vec<String> = (0..500u32).map(|i| format!(r#"{{"id":"cccccccc-0000-4000-8000-{i:012}","idx":{{"timestamp":"1:2","value":"b{}{}"}},"redir":{{"timestamp":"1:2","value":{i}}},"template":{{"timestamp":"1:2","value":"Blank"}}}}"#, char::from(b'a' + (i / 26 % 26) as u8), char::from(b'a' + (i % 26) as u8))).collect(); pl_format::json::Content::parse(format!(r#"{{"cPages":{{"pages":[{}]}},"fileType":"pdf","formatVersion":2,"pageCount":500}}"#, pages.join(",")).as_bytes()) },
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::pages(&c).len()),
            }
            content_tags => pl_format::json::Content::tags {
                setup: pl_format::json::Content::parse(br#"{"tags":[{"name":"Reading","timestamp":1767225600000},"Legacy"]}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::tags(&c).len()),
            }
            content_page_tags => pl_format::json::Content::page_tags {
                setup: pl_format::json::Content::parse(br#"{"pageTags":[{"name":"Marked","pageId":"aaaaaaaa-0000-4000-8000-000000000001","timestamp":1767225600000}]}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::page_tags(&c).len()),
            }
            content_orientation => pl_format::json::Content::orientation {
                setup: pl_format::json::Content::parse(br#"{"orientation":"portrait"}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::orientation(&c)),
            }
            content_size_in_bytes => pl_format::json::Content::size_in_bytes {
                setup: pl_format::json::Content::parse(br#"{"sizeInBytes":"123456"}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::size_in_bytes(&c)),
            }
            content_document_title => pl_format::json::Content::document_title {
                setup: pl_format::json::Content::parse(br#"{"documentMetadata":{"title":"Placeholder Title"}}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::document_title(&c).is_some()),
            }
            content_document_authors => pl_format::json::Content::document_authors {
                setup: pl_format::json::Content::parse(br#"{"documentMetadata":{"authors":["A. Writer","B. Writer"]}}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::document_authors(&c).len()),
            }
            content_cover_page => pl_format::json::Content::cover_page {
                setup: pl_format::json::Content::parse(br#"{"coverPageNumber":-1}"#),
                run: |c: Result<pl_format::json::Content, pl_format::ids::FormatError>| c.map(|c| pl_format::json::Content::cover_page(&c)),
            }
            // --- end a6 ---
            // --- a7: template ---
            // --- end a7 ---
            // --- a8: rmdoc ---
            // --- end a8 ---
            // --- a9: fixtures ---
            // --- end a9 ---
        }
    };
}
