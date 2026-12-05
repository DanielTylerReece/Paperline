// SPDX-License-Identifier: AGPL-3.0-or-later
//! Root index lines against the catalogue (spec §6.2 step 4).

use std::collections::{HashMap, HashSet};

use pl_format::ids::{DocId, Hash};
use pl_format::index::Index;
use pl_store::catalogue::{CatalogueSnapshot, DocRetry, DocState};
use uuid::Uuid;

/// One document to (re)fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DocJob {
    pub(crate) id: DocId,
    pub(crate) index_hash: Hash,
    /// Fetch `.metadata` and `.content` even when their hashes did not change (new documents, retries).
    pub(crate) refetch_json: bool,
    /// The document's stored retry, which the next failure doubles.
    pub(crate) retry: Option<DocRetry>,
    /// The catalogue already has a row for it (its stored file rows are kept when its index fails).
    pub(crate) known: bool,
    /// Bytes its index may take ([`index_weight`] of its root line), weighed against the mirror's budget and
    /// passed to the transport as that request's cap.
    pub(crate) index_weight: u32,
    /// The file count its root line declares (`None` without a root line: `refetch`), checked against the index read.
    pub(crate) declared_files: Option<u32>,
}

/// Weight of a document index whose root line declares few files: real indexes of up to about 1,600 files fit
/// under it, and the 16 documents fetched at once then take 16 MiB of the mirror's 128 MiB budget, so the floor
/// never slows a real library; it also keeps a server that writes too small a file count from failing every
/// ordinary document.
pub(crate) const MIN_INDEX_WEIGHT: u32 = 1 << 20;
/// The longest document index the transport reads whole (B2's index limit, the index Global Constraints).
pub(crate) const MAX_INDEX_WEIGHT: u32 = 64 << 20;
/// The longest valid document-index line: `<64 hex>:<type, 8>:<name>:<subfiles, 10 digits>:<size, 20 digits>\n`.
pub(crate) const MAX_INDEX_LINE: u64 =
    64 + 1 + 8 + 1 + super::files::MAX_NAME_BYTES as u64 + 1 + 10 + 1 + 20 + 1;
/// The version line and a schema 4 summary (`0:<id>:<count>:<total>`).
pub(crate) const INDEX_HEAD: u64 = 2 + 2 + 36 + 1 + 10 + 1 + 20 + 1;

/// The bytes a document index may take, from the file count its root line declares (`subfiles`): the header, then
/// each line at most the longest valid one, at least [`MIN_INDEX_WEIGHT`], at most [`MAX_INDEX_WEIGHT`]. A root
/// line's `size` is the document's total file size, not its index's, so the count is what bounds the index. Not
/// authenticated (A5 note): it only weighs the download against the mirror's budget, and an index larger than its
/// weight fails that document.
pub(crate) fn index_weight(subfiles: u32) -> u32 {
    let bytes = INDEX_HEAD.saturating_add(u64::from(subfiles).saturating_mul(MAX_INDEX_LINE));
    let clamped = bytes.clamp(u64::from(MIN_INDEX_WEIGHT), u64::from(MAX_INDEX_WEIGHT));
    u32::try_from(clamped).unwrap_or(MAX_INDEX_WEIGHT)
}

/// What a changed root means for the catalogue.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) fetch: Vec<DocJob>,
    pub(crate) removed: Vec<DocId>,
    /// Distinct documents in the root.
    pub(crate) lines: usize,
    /// Lines skipped: names that are not canonical (lowercase hyphenated) UUIDs, repeated ids.
    pub(crate) skipped: usize,
}

/// A state the document's own files explain (`Downloading` is a payload in progress). Any other state came from a
/// `.metadata` or `.content` (a failed read, a quarantine, a newer format) or from a blob the server lacks, so when
/// the document's line changes both files are read again, from the cache when they did not change, and the state
/// is worked out afresh instead of being lost with only one of them re-read.
fn explained_by_its_files(state: DocState) -> bool {
    matches!(
        state,
        DocState::MetadataOnly | DocState::Ready | DocState::Downloading { .. }
    )
}

/// The documents to fetch and to remove for the root `index`, against the catalogue `snapshot` at `now_ms`.
pub(crate) fn plan(index: &Index, snapshot: &CatalogueSnapshot, now_ms: i64) -> Plan {
    let known: HashMap<DocId, (Hash, DocState, Option<DocRetry>)> = snapshot
        .docs
        .iter()
        .map(|row| (row.id, (row.index_hash, row.state, row.retry)))
        .collect();
    let mut seen: HashSet<DocId> = HashSet::with_capacity(index.lines().len());
    let mut fetch = Vec::new();
    let mut skipped = 0;
    for line in index.lines() {
        // `parse_str` also takes braced, urn, simple and uppercase forms; a root line names a document only
        // in the canonical form, the one its file names carry.
        let Some(uuid) = Uuid::parse_str(&line.name)
            .ok()
            .filter(|u| u.hyphenated().to_string() == line.name)
        else {
            skipped += 1;
            continue;
        };
        let id = DocId(uuid);
        // Defensive: the index parser already refuses repeated names, and only one form of an id is canonical.
        if !seen.insert(id) {
            skipped += 1;
            continue;
        }
        let job = |refetch_json: bool, retry: Option<DocRetry>, known: bool| DocJob {
            id,
            index_hash: line.hash,
            refetch_json,
            retry,
            known,
            index_weight: index_weight(line.subfiles),
            declared_files: Some(line.subfiles),
        };
        match known.get(&id) {
            None => fetch.push(job(true, None, false)),
            // A DownloadFailed row is fetched again when its retry is due (or its index changed); one without a
            // retry (a payload that failed) waits for Retry or the next open.
            Some((hash, DocState::DownloadFailed, retry))
                if *hash != line.hash || retry.is_some_and(|r| r.after_ms <= now_ms) =>
            {
                fetch.push(job(true, *retry, true));
            }
            Some((hash, state, retry)) if *hash != line.hash => {
                fetch.push(job(!explained_by_its_files(*state), *retry, true));
            }
            Some(_) => {}
        }
    }
    let removed = snapshot
        .docs
        .iter()
        .map(|row| row.id)
        .filter(|id| !seen.contains(id))
        .collect();
    Plan {
        fetch,
        removed,
        lines: seen.len(),
        skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_format::ids::DocName;
    use pl_format::index::Schema;
    use pl_format::json::{DocKind, FileType, Parent};
    use pl_store::catalogue::DocRow;

    fn root_with(names: &[(&str, u8)]) -> Index {
        let mut text = String::from("3\n");
        let mut sorted: Vec<_> = names.to_vec();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (name, byte) in sorted {
            text.push_str(&format!(
                "{}:80000000:{name}:2:10\n",
                Hash([byte; 32]).to_hex()
            ));
        }
        let index = Index::parse(text.as_bytes()).unwrap();
        assert_eq!(index.schema(), Schema::V3);
        index
    }

    fn empty_snapshot() -> CatalogueSnapshot {
        CatalogueSnapshot {
            generation: 0,
            root_hash: None,
            docs: Vec::new(),
            last_full_sync_ms: None,
        }
    }

    #[test]
    fn new_documents_are_fetched_with_their_json_and_odd_lines_are_skipped() {
        let a = "11111111-2222-4333-8444-555555555555";
        let b = "22222222-2222-4333-8444-555555555555";
        let odd = [
            ("not-a-uuid", 3),
            ("{33333333-2222-4333-8444-555555555555}", 4),
            ("4444AAAA-2222-4333-8444-555555555555", 5),
            ("55555555222243338444555555555555", 6),
        ];
        let mut names = vec![(a, 1), (b, 2)];
        names.extend(odd);
        let plan = plan(&root_with(&names), &empty_snapshot(), 0);
        assert_eq!(plan.lines, 2);
        assert_eq!(
            plan.skipped, 4,
            "only the lowercase hyphenated form names a document"
        );
        assert_eq!(plan.fetch.len(), 2);
        assert!(plan.fetch.iter().all(|job| job.refetch_json && !job.known));
        assert!(plan.removed.is_empty());
    }

    fn row(byte: u8, state: DocState, retry: Option<DocRetry>) -> DocRow {
        DocRow {
            id: DocId(Uuid::from_bytes([byte; 16])),
            index_hash: Hash([byte; 32]),
            name: DocName::new("Synthetic"),
            parent: Parent::Root,
            kind: DocKind::Document,
            file_type: FileType::Notebook,
            pinned: false,
            deleted: false,
            page_count: 1,
            size_bytes: 1,
            created_ms: None,
            modified_ms: None,
            last_opened_ms: None,
            tags: Vec::new(),
            page_tags: Vec::new(),
            state,
            is_new: false,
            retry,
        }
    }

    #[test]
    fn stored_documents_are_refetched_by_their_line_hash_their_state_and_their_retry() {
        let due = Some(DocRetry {
            after_ms: 1_000,
            delay_ms: 60_000,
        });
        let waiting = Some(DocRetry {
            after_ms: 5_000,
            delay_ms: 60_000,
        });
        // (stored row, root line hash byte) -> expected job (refetch_json), or None when nothing is fetched.
        let cases = [
            (row(1, DocState::MetadataOnly, None), 1, None),
            (row(2, DocState::Ready, None), 0x22, Some(false)),
            (row(3, DocState::NewerFormat, None), 0x33, Some(true)),
            (row(4, DocState::Quarantined, None), 0x44, Some(true)),
            (row(5, DocState::Incomplete, None), 0x55, Some(true)),
            (row(6, DocState::DownloadFailed, due), 6, Some(true)),
            (row(7, DocState::DownloadFailed, waiting), 7, None),
            (row(8, DocState::DownloadFailed, waiting), 0x88, Some(true)),
            (row(9, DocState::DownloadFailed, None), 9, None),
            (row(10, DocState::NewerFormat, None), 10, None),
        ];
        let removed = row(11, DocState::Ready, None);
        let mut docs: Vec<DocRow> = cases.iter().map(|(row, _, _)| row.clone()).collect();
        docs.push(removed.clone());
        let snapshot = CatalogueSnapshot {
            generation: 1,
            root_hash: None,
            docs,
            last_full_sync_ms: None,
        };
        let names: Vec<String> = cases
            .iter()
            .map(|(row, _, _)| row.id.0.hyphenated().to_string())
            .collect();
        let lines: Vec<(&str, u8)> = names
            .iter()
            .zip(&cases)
            .map(|(name, (_, byte, _))| (name.as_str(), *byte))
            .collect();
        let plan = plan(&root_with(&lines), &snapshot, 2_000);
        for (row, byte, expected) in &cases {
            let job = plan.fetch.iter().find(|job| job.id == row.id);
            assert_eq!(
                job.map(|job| job.refetch_json),
                *expected,
                "{:?} line {byte:#x}",
                row.state
            );
            if let Some(job) = job {
                assert!(job.known);
                assert_eq!(job.index_hash, Hash([*byte; 32]));
                assert_eq!(job.retry, row.retry);
            }
        }
        assert_eq!(plan.removed, vec![removed.id]);
        assert_eq!((plan.lines, plan.skipped), (10, 0));
    }
}

#[cfg(test)]
mod weight_tests {
    use super::*;
    use pl_format::index::Schema;

    #[test]
    fn a_document_index_is_weighed_by_the_files_its_root_line_declares() {
        assert_eq!(
            index_weight(0),
            MIN_INDEX_WEIGHT,
            "a floor for few (or no) declared files"
        );
        assert_eq!(index_weight(1_000), MIN_INDEX_WEIGHT);
        let many = 10_002u32;
        assert_eq!(
            u64::from(index_weight(many)),
            INDEX_HEAD + u64::from(many) * MAX_INDEX_LINE,
            "the header and summary, then each line at most the longest valid one"
        );
        assert_eq!(
            index_weight(u32::MAX),
            MAX_INDEX_WEIGHT,
            "never above the transport's index limit"
        );
        let text = format!(
            "3\n{}:80000000:11111111-2222-4333-8444-555555555555:10002:10\n",
            Hash([7; 32]).to_hex()
        );
        let index = Index::parse(text.as_bytes()).unwrap();
        assert_eq!(index.schema(), Schema::V3);
        let empty = CatalogueSnapshot {
            generation: 0,
            root_hash: None,
            docs: Vec::new(),
            last_full_sync_ms: None,
        };
        let plan = plan(&index, &empty, 0);
        assert_eq!(plan.fetch[0].index_weight, index_weight(many));
        assert_eq!(plan.fetch[0].declared_files, Some(many));
    }
}
