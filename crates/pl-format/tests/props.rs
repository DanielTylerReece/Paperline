// SPDX-License-Identifier: AGPL-3.0-or-later
//! Property tests for reading (spec §15.4): sequence ordering, the clock, index serialisation,
//! and the index parser on edited (mostly hostile) text with the `index_parse` fuzz oracle.
//! Every PR runs proptest's default 256 cases; the nightly job sets PROPTEST_CASES=20000.

use pl_format::crdt::{CrdtId, Lww};
use pl_format::ids::Hash;
use pl_format::index::{Index, Schema};
use pl_format::rm::blocks::{
    BlockView, GroupItem, ItemEnvelope, Line, LineItem, Point, RootText, SceneTreeOp, TextItem,
    TextValue, TreeNode, encode_block,
};
use pl_format::rm::file::{HEADER, RmFile};
use pl_format::rm::scene::ItemView;
use proptest::prelude::*;
use std::collections::HashSet;

const LAYER_1: CrdtId = CrdtId {
    author: 0,
    counter: 11,
};

fn id(author: u8, counter: u64) -> CrdtId {
    CrdtId { author, counter }
}

/// Fisher-Yates with a 64-bit LCG: a reproducible permutation per seed.
fn permute<T>(items: &mut [T], mut seed: u64) {
    for i in (1..items.len()).rev() {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = (seed >> 33) as usize % (i + 1);
        items.swap(i, j);
    }
}

/// A text run typed in one go: `len` ids from `first`, between `left` and `right`.
#[derive(Clone, Debug)]
struct Run {
    first: CrdtId,
    len: u64,
    left: CrdtId,
    right: CrdtId,
}

/// A replica's text: every id in order (deleted ones included) and the runs that made it.
#[derive(Clone, Debug, Default)]
struct Replica {
    order: Vec<CrdtId>,
    deleted: HashSet<CrdtId>,
    runs: Vec<Run>,
    clock: u64,
}

impl Replica {
    /// Types `len` characters at position `at` of the full sequence: left and right origins are
    /// the neighbours there (R3 §2.4 storage invariant).
    fn insert(&mut self, author: u8, at: usize, len: u64) {
        let at = at % (self.order.len() + 1);
        let left = if at == 0 {
            CrdtId::NULL
        } else {
            self.order[at - 1]
        };
        let right = self.order.get(at).copied().unwrap_or(CrdtId::NULL);
        let first = id(author, self.clock + 1);
        self.clock += len;
        self.order
            .splice(at..at, (0..len).map(|k| id(author, first.counter + k)));
        self.runs.push(Run {
            first,
            len,
            left,
            right,
        });
    }

    fn delete(&mut self, at: usize, len: usize) {
        if self.order.is_empty() {
            return;
        }
        let at = at % self.order.len();
        for i in self.order.iter().skip(at).take(len) {
            self.deleted.insert(*i);
        }
    }

    fn apply(&mut self, author: u8, ops: &[(bool, u16, u8)]) {
        for &(insert, at, len) in ops {
            if insert || self.order.is_empty() {
                self.insert(author, usize::from(at), u64::from(len));
            } else {
                self.delete(usize::from(at), usize::from(len));
            }
        }
    }
}

fn ops() -> impl Strategy<Value = Vec<(bool, u16, u8)>> {
    prop::collection::vec((any::<bool>(), any::<u16>(), 1u8..5), 0..30)
}

fn letter(c: CrdtId) -> char {
    char::from(b'a' + (c.counter % 26) as u8)
}

/// Stores runs as the tablet does: each run split into fragments of equal liveness that chain
/// left and keep the run's right origin; deleted fragments carry `deleted_length`.
fn items_of(runs: &[Run], deleted: &HashSet<CrdtId>) -> Vec<TextItem> {
    let mut out = Vec::new();
    for run in runs {
        let mut k = 0;
        while k < run.len {
            let start = k;
            let dead = deleted.contains(&id(run.first.author, run.first.counter + k));
            while k < run.len
                && deleted.contains(&id(run.first.author, run.first.counter + k)) == dead
            {
                k += 1;
            }
            let first = id(run.first.author, run.first.counter + start);
            let left = if start == 0 {
                run.left
            } else {
                id(run.first.author, first.counter - 1)
            };
            let text: String = (start..k)
                .map(|j| letter(id(run.first.author, run.first.counter + j)))
                .collect();
            out.push(TextItem {
                id: first,
                left,
                right: run.right,
                deleted_length: if dead { (k - start) as u32 } else { 0 },
                value: TextValue::Text(if dead { String::new() } else { text }),
            });
        }
    }
    out
}

/// The visible character ids in reading order, and the unresolved flag.
fn read_text(items: &[TextItem]) -> (Vec<CrdtId>, bool) {
    let view = BlockView::RootText(RootText {
        block_id: CrdtId::NULL,
        items: items.to_vec(),
        styles: Vec::new(),
        pos_x: -468.0,
        pos_y: 234.0,
        width: 936.0,
    });
    let mut bytes = HEADER.to_vec();
    bytes.extend(encode_block(&view, 0x07, 1, 1).unwrap());
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let mut ids = Vec::new();
    for p in scene
        .text()
        .map(|t| t.paragraphs.as_slice())
        .unwrap_or_default()
    {
        for run in &p.runs {
            let n = run.text().chars().count() as u64;
            ids.extend((0..n).map(|k| id(run.first_id().author, run.first_id().counter + k)));
        }
    }
    (ids, scene.flags().unresolved_origins)
}

/// Live ids of layer 1's sequence in z-order.
fn layer_ids(blocks: &[Vec<u8>]) -> (Vec<CrdtId>, bool) {
    let root = BlockView::GroupItem(GroupItem {
        envelope: ItemEnvelope {
            parent: id(0, 1),
            id: id(0, 13),
            left: CrdtId::NULL,
            right: CrdtId::NULL,
            deleted_length: 0,
        },
        node: Some(LAYER_1),
    });
    let mut bytes = HEADER.to_vec();
    bytes.extend(encode_block(&root, 0x04, 1, 1).unwrap());
    for b in blocks {
        bytes.extend_from_slice(b);
    }
    let file = RmFile::parse(&bytes).unwrap();
    let scene = file.scene().unwrap();
    let ids = scene.layers().first().map_or(Vec::new(), |l| {
        l.items
            .iter()
            .filter_map(|i| {
                if let ItemView::Line(l) = i {
                    Some(l.id)
                } else {
                    None
                }
            })
            .collect()
    });
    (ids, scene.flags().unresolved_origins)
}

fn line_block(item: CrdtId, left: CrdtId, deleted: u32, move_id: Option<CrdtId>) -> Vec<u8> {
    let line = (deleted == 0).then(|| Line {
        tool: 15,
        color: 0,
        thickness_scale: 2.0,
        starting_length: 0.0,
        points: vec![Point {
            x: 0.0,
            y: 0.0,
            speed: 1,
            width: 14,
            direction: 0,
            pressure: 128,
        }],
        argb: None,
        move_id,
    });
    let view = BlockView::Line(LineItem {
        envelope: ItemEnvelope {
            parent: LAYER_1,
            id: item,
            left,
            right: CrdtId::NULL,
            deleted_length: deleted,
        },
        line,
    });
    encode_block(&view, 0x05, 2, 2).unwrap()
}

proptest! {
    /// One replica: the scene reads the model's text exactly, whatever order the items are stored in.
    #[test]
    fn one_replica_reads_in_model_order(edits in ops(), shuffle in any::<u64>()) {
        let mut r = Replica::default();
        r.apply(1, &edits);
        let mut items = items_of(&r.runs, &r.deleted);
        permute(&mut items, shuffle);
        let (ids, unresolved) = read_text(&items);
        prop_assert!(!unresolved, "deleted-run expansion keeps every origin resolvable");
        let want: Vec<CrdtId> = r.order.iter().copied().filter(|i| !r.deleted.contains(i)).collect();
        prop_assert_eq!(ids, want);
    }

    /// Two replicas edit concurrently from a common base: the merged order is the same for any
    /// storage order, keeps every live character, and keeps each replica's own order.
    #[test]
    fn concurrent_replicas_order_deterministically(base in ops(), a in ops(), b in ops(), s1 in any::<u64>(), s2 in any::<u64>()) {
        let mut root = Replica::default();
        root.apply(1, &base);
        let (mut ra, mut rb) = (root.clone(), root.clone());
        ra.apply(1, &a);
        rb.apply(2, &b);
        let mut runs = ra.runs.clone();
        runs.extend(rb.runs.iter().skip(root.runs.len()).cloned());
        let deleted: HashSet<CrdtId> = ra.deleted.union(&rb.deleted).copied().collect();
        let (mut x, mut y) = (items_of(&runs, &deleted), items_of(&runs, &deleted));
        permute(&mut x, s1);
        permute(&mut y, s2);
        let (ids_x, unresolved) = read_text(&x);
        let (ids_y, _) = read_text(&y);
        prop_assert!(!unresolved);
        prop_assert_eq!(&ids_x, &ids_y);
        let total: u64 = runs.iter().map(|r| r.len).sum();
        prop_assert_eq!(ids_x.len() as u64, total - deleted.len() as u64);
        for replica in [&ra, &rb] {
            let mine: HashSet<CrdtId> = replica.order.iter().copied().collect();
            let want: Vec<CrdtId> = replica.order.iter().copied().filter(|i| !deleted.contains(i)).collect();
            let got: Vec<CrdtId> = ids_x.iter().copied().filter(|i| mine.contains(i)).collect();
            prop_assert_eq!(got, want);
        }
    }

    /// Strokes appended per W9, erased into deleted runs with pieces pointing inside them:
    /// the layer's z-order does not depend on block order and every origin resolves.
    #[test]
    fn layer_order_does_not_depend_on_block_order(strokes in 1u64..40, erasures in prop::collection::vec(any::<u8>(), 0..6), shuffle in any::<u64>()) {
        let mut blocks = Vec::new();
        let (mut clock, mut last) = (19u64, CrdtId::NULL);
        for s in 0..strokes {
            clock += 1;
            blocks.push(line_block(id(1, clock), last, 0, None));
            last = id(1, clock);
            if erasures.contains(&((s % 256) as u8)) {
                let run = id(1, clock + 1);
                clock += 3;
                blocks.push(line_block(run, last, 3, None));
                last = id(1, clock);
                clock += 1;
                blocks.push(line_block(id(1, clock), id(1, run.counter + 1), 0, None));
            }
        }
        let reference = layer_ids(&blocks);
        prop_assert!(!reference.1);
        let pieces = (0..strokes).filter(|s| erasures.contains(&((s % 256) as u8))).count() as u64;
        prop_assert_eq!(reference.0.len() as u64, strokes + pieces, "every live stroke and piece is drawn");
        let mut shuffled = blocks.clone();
        permute(&mut shuffled, shuffle);
        prop_assert_eq!(layer_ids(&shuffled), reference);
    }

    /// The clock equals the highest counter of every explicit id and every implicit run end
    /// (spec §7.2 W7), anchor sentinels excluded. Each part is one block.
    #[test]
    fn the_clock_is_the_highest_explicit_or_implicit_id(parts in prop::collection::vec((0u8..6, 1u8..4, 1u64..1_000_000, 1u32..50), 1..30)) {
        let mut bytes = HEADER.to_vec();
        let mut want = 0u64;
        for &(kind, author, c, len) in &parts {
            let n = u64::from(len);
            let (block, top) = match kind {
                0 => {
                    let item = TextItem { id: id(author, c), left: CrdtId::NULL, right: CrdtId::NULL, deleted_length: 0, value: TextValue::Text("x".repeat(len as usize)) };
                    let view = BlockView::RootText(RootText { block_id: CrdtId::NULL, items: vec![item], styles: Vec::new(), pos_x: 0.0, pos_y: 0.0, width: 936.0 });
                    (encode_block(&view, 0x07, 1, 1).unwrap(), c + n - 1)
                }
                1 => (line_block(id(author, c), CrdtId::NULL, len, None), (c + n - 1).max(11)),
                2 => {
                    let view = BlockView::TreeNode(TreeNode {
                        node_id: id(author, c),
                        label: Some(Lww { ts: id(author, c + 1), value: String::new() }),
                        visible: None,
                        anchor_id: Some(Lww { ts: id(author, c + 2), value: CrdtId::ANCHOR_BOTTOM }),
                        anchor_type: None,
                        anchor_threshold: None,
                        anchor_origin_x: None,
                    });
                    (encode_block(&view, 0x02, 1, 2).unwrap(), c + 2)
                }
                3 => {
                    let view = BlockView::SceneTree(SceneTreeOp { tree_id: id(author, c), node_id: CrdtId::NULL, is_update: true, parent_id: id(0, 1) });
                    (encode_block(&view, 0x01, 1, 1).unwrap(), c)
                }
                4 => (line_block(id(author, 7), CrdtId::NULL, 0, Some(id(author, c))), c.max(11)),
                _ => {
                    let view = BlockView::GroupItem(GroupItem {
                        envelope: ItemEnvelope { parent: id(0, 1), id: id(author, c), left: CrdtId::NULL, right: CrdtId::NULL, deleted_length: 0 },
                        node: Some(id(author, c + n)),
                    });
                    (encode_block(&view, 0x04, 1, 1).unwrap(), c + n)
                }
            };
            bytes.extend(block);
            want = want.max(top);
        }
        prop_assert_eq!(RmFile::parse(&bytes).unwrap().clock(), want);
    }

    /// Random entry sets: ordinal order, v4 summary consistent, v3 name = hash-of-hashes,
    /// serialisation round trips in both schemas.
    #[test]
    fn index_serialisation(entries in prop::collection::vec(("[a-zA-Z0-9._/-]{1,12}", any::<[u8; 32]>(), 0u32..20, 0u64..1_000_000), 0..40)) {
        let mut seen = HashSet::new();
        let entries: Vec<_> = entries.into_iter().filter(|e| seen.insert(e.0.clone())).collect();
        let text: String = std::iter::once("3\n".to_owned())
            .chain(entries.iter().rev().map(|(n, h, s, z)| format!("{}:80000000:{n}:{s}:{z}\n", Hash(*h).to_hex())))
            .collect();
        let index = Index::parse(text.as_bytes()).unwrap();
        let mut sorted = entries.clone();
        sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        prop_assert_eq!(index.lines().iter().map(|l| l.name.clone()).collect::<Vec<_>>(), sorted.iter().map(|e| e.0.clone()).collect::<Vec<_>>());
        let concat: Vec<u8> = sorted.iter().flat_map(|e| e.1).collect();
        prop_assert_eq!(index.name(Schema::V3), Hash::of(&concat));
        let v4 = index.serialize(Schema::V4);
        let total: u64 = sorted.iter().map(|e| e.3).sum();
        let summary = format!("4\n0:.:{}:{total}\n", sorted.len());
        prop_assert!(v4.starts_with(summary.as_bytes()));
        prop_assert_eq!(index.name(Schema::V4), Hash::of(&v4));
        let v3 = index.serialize(Schema::V3);
        prop_assert_eq!(Index::parse(&v3).unwrap().serialize(Schema::V3), v3.clone());
        let again = Index::parse(&v4).unwrap();
        prop_assert_eq!(again.serialize(Schema::V4), v4.clone());
        prop_assert_eq!(
            again.lines().iter().map(|l| (l.name.clone(), l.hash, l.subfiles, l.size)).collect::<Vec<_>>(),
            index.lines().iter().map(|l| (l.name.clone(), l.hash, l.subfiles, l.size)).collect::<Vec<_>>()
        );
    }
}

/// The `index_parse` fuzz target's oracle (`fuzz/fuzz_targets/index_parse.rs`) for any bytes.
/// Returns whether the bytes parsed.
fn index_oracle(data: &[u8]) -> Result<bool, TestCaseError> {
    let verified = Index::parse_verified(data, &Hash::of(data));
    let Ok(index) = Index::parse(data) else {
        prop_assert!(verified.is_err(), "parse_verified agrees with parse");
        return Ok(false);
    };
    for schema in [Schema::V3, Schema::V4] {
        let bytes = index.serialize(schema);
        let again = Index::parse(&bytes);
        prop_assert!(again.is_ok(), "a serialised index parses");
        let again = again.unwrap();
        if schema == index.schema() {
            prop_assert_eq!(again.lines(), index.lines());
        } else {
            // Converting writes the entry type anew; every other field is kept.
            let fields = |i: &Index| -> Vec<(String, Hash, u32, u64)> {
                i.lines()
                    .iter()
                    .map(|l| (l.name.clone(), l.hash, l.subfiles, l.size))
                    .collect()
            };
            prop_assert_eq!(fields(&again), fields(&index));
        }
        prop_assert_eq!(again.name(schema), index.name(schema));
    }
    prop_assert!(index.verify_name(data, &index.name(Schema::V3)));
    prop_assert!(verified == Ok(index), "parse_verified agrees with parse");
    Ok(true)
}

/// One edit `(position, operation, byte)`; the position wraps to the text (or line) count.
/// Byte edits (0-3) mostly break a line; line edits (4-7) mostly keep the text readable.
fn edit(text: &mut Vec<u8>, (at, op, byte): (usize, u8, u8)) {
    let mut lines: Vec<Vec<u8>> = text.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
    let line = at % lines.len();
    let at = at % (text.len() + 1);
    match op {
        0 if at < text.len() => text[at] = byte,
        1 => text.insert(at, byte),
        2 if at < text.len() => {
            text.remove(at);
        }
        3 => text.truncate(at),
        // Swap a line with the next (entries out of order are accepted and sorted).
        4 if line + 1 < lines.len() => {
            lines.swap(line, line + 1);
            *text = lines.join(&b'\n');
        }
        // Drop a line (a schema 4 count then disagrees).
        5 => {
            lines.remove(line);
            *text = lines.join(&b'\n');
        }
        // An empty line (readers skip it) or a repeated line (a repeated name).
        6 => {
            let copy = if byte % 2 == 0 {
                Vec::new()
            } else {
                lines[line].clone()
            };
            lines.insert(line, copy);
            *text = lines.join(&b'\n');
        }
        // Upper-case the hex digits of a line (hashes accept either case).
        7 => {
            lines[line].make_ascii_uppercase();
            *text = lines.join(&b'\n');
        }
        _ => {}
    }
}

/// Valid index text in either schema, then one to three edits (bytes biased towards the format's
/// own characters, or whole lines): every input keeps the oracle above. The runner is deterministic and counts
/// outcomes, so the test also proves that edited text both parses and fails to parse often.
/// Every PR runs 256 cases; `PROPTEST_CASES` raises it (the nightly job sets 20000).
#[test]
fn mutated_index_text_keeps_the_parser_oracle() {
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
    use std::cell::Cell;
    let config = Config {
        failure_persistence: None,
        ..Config::default()
    };
    let cases = config.cases;
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let entries = prop::collection::vec(
        (
            "[a-zA-Z0-9._/-]{1,12}",
            any::<[u8; 32]>(),
            0u32..20,
            0u64..1_000_000,
            any::<bool>(),
        ),
        0..12,
    );
    let byte = prop_oneof![
        prop::sample::select(b":\n0123456789abcdef.48/".to_vec()),
        any::<u8>()
    ];
    let edits = prop::collection::vec((any::<usize>(), 0u8..8, byte), 1..4);
    let (parsed, rejected) = (Cell::new(0u32), Cell::new(0u32));
    runner
        .run(&(entries, any::<bool>(), edits), |(entries, v4, edits)| {
            let mut seen = HashSet::new();
            let text: String = std::iter::once("3\n".to_owned())
                .chain(entries.iter().filter(|e| seen.insert(e.0.clone())).map(
                    |(n, h, s, z, root)| {
                        format!(
                            "{}:{}:{n}:{s}:{z}\n",
                            Hash(*h).to_hex(),
                            if *root { "80000000" } else { "0" }
                        )
                    },
                ))
                .collect();
            let base = Index::parse(text.as_bytes()).unwrap();
            let mut bytes = base.serialize(if v4 { Schema::V4 } else { Schema::V3 });
            for e in edits {
                edit(&mut bytes, e);
            }
            let counter = if index_oracle(&bytes)? {
                &parsed
            } else {
                &rejected
            };
            counter.set(counter.get() + 1);
            Ok(())
        })
        .unwrap();
    let (parsed, rejected) = (parsed.get(), rejected.get());
    println!("{cases} edited indexes: {parsed} parsed, {rejected} rejected");
    assert!(parsed >= cases / 8, "edited indexes that parsed: {parsed}");
    assert!(rejected >= cases / 8, "edited indexes rejected: {rejected}");
}
