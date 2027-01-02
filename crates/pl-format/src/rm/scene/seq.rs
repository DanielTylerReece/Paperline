// SPDX-License-Identifier: AGPL-3.0-or-later
//! CRDT sequence order (R3 §2.8; spec §7.1 "CRDT order").
//!
//! An entry stores `span` consecutive ids `id .. id + span - 1`: a text run of k characters,
//! a format code (1), a live scene item (1) or a deleted run of N ids.
//!
//! 1. **Split** each entry at every boundary an origin references: a left origin at offset k
//!    cuts after k, a right origin at offset k cuts before k. Pieces chain left (piece j's
//!    left is the last id of piece j - 1) and keep the entry's right origin (R3 §2.4 storage
//!    invariant). Only referenced boundaries are cut, so a deleted run of 2^63 ids costs one
//!    piece per reference, never per id.
//! 2. **Constrain**: left origin before the piece, the piece before its right origin; `0:0`
//!    is the start (as a left) or the end (as a right). An origin naming no stored id is read
//!    as start/end and reported.
//! 3. **Order** with Kahn's algorithm and a stack. When a piece is placed, the pieces it
//!    releases are pushed so that the highest-priority one is placed next, and each released
//!    piece is followed by everything it releases in turn. Priority among siblings released
//!    together: higher author first (spec §7.1, R3 §2.8), then, within one author, lower
//!    counter (older) first — rmscene f7b322f9 sorts each wave by `(1, -author, counter)`.
//!    A cycle (malformed files only) is broken at the highest unplaced id and reported.
//!
//! **Divergence from rmscene.** rmscene (`crdt_sequence.py` `toposort_items`, `main` d7d86ca)
//! uses the same priority key but one global ready heap, so a continuation can lose to a
//! sibling that was already waiting: B (2:20) and C (1:21) after A, D (1:25) after B gives
//! A B C D there and A B D C here. Its heap is a determinism choice (it matches its earlier
//! `sorted()` waves), not a device observation; YATA-style integration (Yjs `Item.integrate`
//! with its tie direction reversed to higher author first) keeps a continuation with its run, as
//! the stack does. Pinned by
//! `a_continuation_is_placed_before_a_sibling_already_waiting`.
//!
//! RISK: the sibling rule and the traversal are on the on-device check list (spec §7.4). A wrong
//! rule mis-orders only siblings with one left origin that their right origins do not order
//! (concurrent edits on two replicas, or same-author inserts at one position), so in M1
//! (read-only) it costs a rendering difference; settle it before M4 writes text.
//!
//! The result depends only on the set of entries, never on their order on disk, as long as
//! ids are unique. A duplicate id (malformed input) keeps the FIRST entry and is reported;
//! rmscene keeps the last (its dict is built in file order). Both are defensible.
//!
//! Memory is linear in the number of entries (at most three pieces and two edges per entry);
//! nothing is sized by a span or a counter.

use crate::crdt::CrdtId;
use std::cmp::Ordering;
use std::collections::btree_map::{BTreeMap, Entry as Slot};

/// One stored item of a sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    /// First id.
    pub(crate) id: CrdtId,
    /// Ids covered; 0 is read as 1.
    pub(crate) span: u64,
    /// Left origin (`0:0` = start).
    pub(crate) left: CrdtId,
    /// Right origin (`0:0` = end).
    pub(crate) right: CrdtId,
}

/// A piece of an entry: ids `first .. first + len - 1`, starting `offset` ids into `entry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Index of the entry in the input slice.
    pub(crate) entry: usize,
    /// Offset of `first` from the entry's id.
    pub(crate) offset: u64,
    /// Ids in this piece (at least 1).
    pub(crate) len: u64,
    /// First id of this piece.
    pub(crate) first: CrdtId,
}

/// A sequence in reading order.
#[derive(Debug, Default)]
pub(crate) struct Ordered {
    /// Every piece of every kept entry, in order.
    pub(crate) pieces: Vec<Piece>,
    /// An origin was missing, an id was duplicated or the constraints were cyclic.
    pub(crate) unresolved: bool,
}

/// "No piece" in the index tables below.
const NONE: usize = usize::MAX;

/// Ids an entry covers: at least 1, never past the end of the counter space.
fn span(e: &Entry) -> u64 {
    e.span
        .max(1)
        .min((u64::MAX - e.id.counter).saturating_add(1))
}

/// Sibling priority: `Less` places `a` before `b` (higher author, then lower counter).
fn priority(a: CrdtId, b: CrdtId) -> Ordering {
    b.author.cmp(&a.author).then(a.counter.cmp(&b.counter))
}

/// Pushes onto `stack` the pieces that become free once `from` is placed, highest priority on
/// top. `edges` is grouped by source and, within a source, in priority order.
fn release(
    edges: &[(usize, usize)],
    from: usize,
    indegree: &mut [usize],
    placed: &[bool],
    batch: &mut Vec<usize>,
    stack: &mut Vec<usize>,
) {
    let lo = edges.partition_point(|e| e.0 < from);
    let hi = edges.partition_point(|e| e.0 <= from);
    batch.clear();
    for &(_, to) in edges.get(lo..hi).unwrap_or_default() {
        if let Some(d) = indegree.get_mut(to) {
            *d = d.saturating_sub(1);
            if *d == 0 && !placed.get(to).copied().unwrap_or(true) {
                batch.push(to);
            }
        }
    }
    stack.extend(batch.iter().rev());
}

/// Orders one sequence.
pub(crate) fn order(entries: &[Entry]) -> Ordered {
    let mut unresolved = false;

    // Entries by first id. Iterating this map (not the input) keeps everything below
    // independent of the order the entries were stored in.
    let mut starts: BTreeMap<CrdtId, usize> = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        match starts.entry(e.id) {
            Slot::Vacant(slot) => {
                slot.insert(i);
            }
            Slot::Occupied(_) => unresolved = true,
        }
    }
    // The entry holding `id`, and the offset of `id` inside it.
    let locate = |id: CrdtId| -> Option<(usize, u64)> {
        let (start, &i) = starts.range(..=id).next_back()?;
        let e = entries.get(i)?;
        let offset = id.counter.checked_sub(start.counter)?;
        (start.author == id.author && offset < span(e)).then_some((i, offset))
    };

    // 1. Cut positions per entry (a cut at p separates offsets p - 1 and p).
    let mut cuts: Vec<Vec<u64>> = vec![Vec::new(); entries.len()];
    for &i in starts.values() {
        let Some(e) = entries.get(i) else { continue };
        // A left origin at offset k cuts after k, unless k is the entry's last id.
        if !e.left.is_null()
            && let Some((f, k)) = locate(e.left)
            && k < entries.get(f).map_or(0, |fe| span(fe) - 1)
            && let Some(c) = cuts.get_mut(f)
        {
            c.push(k + 1);
        }
        // A right origin at offset k cuts before k, unless k is the entry's first id.
        if !e.right.is_null()
            && let Some((f, k)) = locate(e.right)
            && k > 0
            && let Some(c) = cuts.get_mut(f)
        {
            c.push(k);
        }
    }

    // Pieces, entry by entry in id order; an entry's pieces are contiguous.
    let mut pieces: Vec<Piece> = Vec::with_capacity(starts.len());
    let mut first_piece = vec![NONE; entries.len()];
    for &i in starts.values() {
        let (Some(e), Some(c)) = (entries.get(i), cuts.get_mut(i)) else {
            continue;
        };
        c.sort_unstable();
        c.dedup();
        if let Some(slot) = first_piece.get_mut(i) {
            *slot = pieces.len();
        }
        let total = span(e);
        let mut from = 0u64;
        for &to in c.iter().chain(std::iter::once(&total)) {
            let first = CrdtId {
                author: e.id.author,
                counter: e.id.counter + from,
            };
            pieces.push(Piece {
                entry: i,
                offset: from,
                len: to - from,
                first,
            });
            from = to;
        }
    }
    // The piece of entry `i` that contains offset `k`.
    let piece_at = |i: usize, k: u64| -> Option<usize> {
        let base = *first_piece.get(i)?;
        if base == NONE {
            return None;
        }
        let count = cuts.get(i)?.len() + 1;
        let own = pieces.get(base..base + count)?;
        let j = own.partition_point(|p| p.offset <= k).checked_sub(1)?;
        Some(base + j)
    };

    // 2. Constraints: `left_of[p]` is a piece or START; `right_of[p]` is a piece or NONE (end).
    let n = pieces.len();
    let start = n;
    let mut left_of = vec![start; n];
    let mut right_of = vec![NONE; n];
    for (p, piece) in pieces.iter().enumerate() {
        let Some(e) = entries.get(piece.entry) else {
            continue;
        };
        let left = if piece.offset > 0 {
            Some(p - 1)
        } else if e.left.is_null() {
            None
        } else {
            let found = locate(e.left).and_then(|(f, k)| piece_at(f, k));
            unresolved |= found.is_none();
            found
        };
        if let (Some(q), Some(slot)) = (left, left_of.get_mut(p)) {
            *slot = q;
        }
        if !e.right.is_null() {
            let found = locate(e.right).and_then(|(f, k)| piece_at(f, k));
            unresolved |= found.is_none();
            if let (Some(q), Some(slot)) = (found, right_of.get_mut(p)) {
                *slot = q;
            }
        }
    }

    // Priority: rank 0 is placed first among pieces released together.
    let mut by_rank: Vec<usize> = (0..n).collect();
    let first_of = |p: usize| pieces.get(p).map_or(CrdtId::NULL, |x| x.first);
    by_rank.sort_unstable_by(|&a, &b| priority(first_of(a), first_of(b)).then(a.cmp(&b)));
    let mut rank = vec![0usize; n];
    for (r, &p) in by_rank.iter().enumerate() {
        if let Some(slot) = rank.get_mut(p) {
            *slot = r;
        }
    }

    // Edges `(from, to)`, grouped by `from` and, within a source, in rank order.
    let mut edges: Vec<(usize, usize)> = Vec::with_capacity(2 * n);
    let mut indegree = vec![0usize; n];
    for p in 0..n {
        let left = left_of.get(p).copied().unwrap_or(start);
        edges.push((left, p));
        let right = right_of.get(p).copied().unwrap_or(NONE);
        if right != NONE {
            edges.push((p, right));
        }
    }
    for &(_, to) in &edges {
        if let Some(d) = indegree.get_mut(to) {
            *d += 1;
        }
    }
    edges.sort_unstable_by_key(|&(from, to)| (from, rank.get(to).copied().unwrap_or(usize::MAX)));

    // 3. Kahn with a stack.
    let mut placed = vec![false; n];
    let mut out: Vec<Piece> = Vec::with_capacity(n);
    let mut stack: Vec<usize> = Vec::new();
    let mut batch: Vec<usize> = Vec::new();
    release(
        &edges,
        start,
        &mut indegree,
        &placed,
        &mut batch,
        &mut stack,
    );
    // Pieces are in id order (entry by entry, offsets ascending), so the breaker walks down.
    let mut cursor = n;
    loop {
        while let Some(p) = stack.pop() {
            match placed.get_mut(p) {
                Some(done) if !*done => *done = true,
                _ => continue,
            }
            if let Some(piece) = pieces.get(p) {
                out.push(*piece);
            }
            release(&edges, p, &mut indegree, &placed, &mut batch, &mut stack);
        }
        if out.len() >= n {
            break;
        }
        // A cycle: force the highest unplaced id.
        unresolved = true;
        while cursor > 0 && placed.get(cursor - 1).copied().unwrap_or(true) {
            cursor -= 1;
        }
        match cursor.checked_sub(1) {
            Some(p) => stack.push(p),
            None => break,
        }
    }
    Ordered {
        pieces: out,
        unresolved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: CrdtId = CrdtId::NULL;

    fn id(author: u8, counter: u64) -> CrdtId {
        CrdtId { author, counter }
    }

    fn e(author: u8, counter: u64, span: u64, left: CrdtId, right: CrdtId) -> Entry {
        Entry {
            id: id(author, counter),
            span,
            left,
            right,
        }
    }

    /// The ordered pieces as `(author, first counter, len)`, and the unresolved flag.
    fn order_of(entries: &[Entry]) -> (Vec<(u8, u64, u64)>, bool) {
        let o = order(entries);
        (
            o.pieces
                .iter()
                .map(|p| (p.first.author, p.first.counter, p.len))
                .collect(),
            o.unresolved,
        )
    }

    #[test]
    fn a_chain_comes_out_in_chain_order_whatever_the_input_order() {
        let a = e(1, 10, 1, N, N);
        let b = e(1, 11, 1, id(1, 10), N);
        let c = e(1, 12, 1, id(1, 11), N);
        for input in [vec![a, b, c], vec![c, b, a], vec![b, c, a]] {
            assert_eq!(
                order_of(&input),
                (vec![(1, 10, 1), (1, 11, 1), (1, 12, 1)], false)
            );
        }
    }

    #[test]
    fn concurrent_siblings_with_identical_origins_order_higher_author_first() {
        // Spec §7.1 / R3 §2.8 / rmscene f7b322f9 sort key `(1, -author, counter)`.
        // RISK (unverified on a device, §7.4): see the module doc; this test pins the rule.
        let a = e(1, 10, 1, N, N);
        let from_author_1 = e(1, 20, 1, id(1, 10), N);
        let from_author_2 = e(2, 20, 1, id(1, 10), N);
        assert_eq!(
            order_of(&[a, from_author_1, from_author_2]).0,
            vec![(1, 10, 1), (2, 20, 1), (1, 20, 1)]
        );
    }

    #[test]
    fn a_sibling_is_followed_by_what_was_typed_after_it() {
        // Author 2's run (2:20..21) and author 1's run (1:20..21) both follow A (1:10..14);
        // author 1 then typed 1:22..23 after its own run. The continuation stays with its run.
        // A global ready heap (rmscene) gives the same order here: the continuation follows the
        // sibling placed last, so nothing is waiting when it is released. The traversal itself
        // is pinned by `a_continuation_is_placed_before_a_sibling_already_waiting`.
        let a = e(1, 10, 5, N, N);
        let ab = e(1, 20, 2, id(1, 14), N);
        let cd = e(2, 20, 2, id(1, 14), N);
        let ef = e(1, 22, 2, id(1, 21), N);
        assert_eq!(
            order_of(&[ef, cd, ab, a]).0,
            vec![(1, 10, 5), (2, 20, 2), (1, 20, 2), (1, 22, 2)]
        );
    }

    #[test]
    fn a_continuation_is_placed_before_a_sibling_already_waiting() {
        // B (2:20) and C (1:21) both follow A; D (1:25) was typed after B. The stack places D
        // right after B (YATA-style integration, Yjs `Item.integrate` with ties reversed to
        // higher author first): A B D C. rmscene's global ready heap would take C (1, 21)
        // before D (1, 25) and give A B C D. On-device check list (spec §7.4).
        let a = e(1, 10, 1, N, N);
        let b = e(2, 20, 1, id(1, 10), N);
        let c = e(1, 21, 1, id(1, 10), N);
        let d = e(1, 25, 1, id(2, 20), N);
        assert_eq!(
            order_of(&[d, c, b, a]),
            (vec![(1, 10, 1), (2, 20, 1), (1, 25, 1), (1, 21, 1)], false)
        );
    }

    #[test]
    fn same_author_siblings_order_older_first() {
        // rmscene f7b322f9 sorts each wave by `(1, -author, counter)`: within one author the
        // lower counter (the older item) comes first. RISK (unverified on a device, §7.4).
        let a = e(1, 10, 1, N, N);
        let old = e(1, 11, 1, id(1, 10), N);
        let new = e(1, 30, 1, id(1, 10), N);
        assert_eq!(
            order_of(&[a, new, old]).0,
            vec![(1, 10, 1), (1, 11, 1), (1, 30, 1)]
        );
    }

    #[test]
    fn right_origins_are_constraints_and_split_runs() {
        // "hello" is 1:10..14; X (1:21) was typed between 'l' (1:13) and 'o' (1:14).
        let hello = e(1, 10, 5, N, N);
        let x = e(1, 21, 1, id(1, 13), id(1, 14));
        let world = e(1, 15, 6, id(1, 14), N);
        let o = order(&[world, x, hello]);
        assert_eq!(
            o.pieces
                .iter()
                .map(|p| (p.first.counter, p.len, p.offset))
                .collect::<Vec<_>>(),
            vec![(10, 4, 0), (21, 1, 0), (14, 1, 4), (15, 6, 0)]
        );
        assert!(!o.unresolved);
    }

    #[test]
    fn an_origin_inside_a_deleted_run_splits_it() {
        // Strokes 1:20..24 were erased and stored as one deleted run; a piece of the erased
        // stroke 1:22 (1:40) points inside it (R3 §2.4), between 1:22 and 1:23.
        let before = e(1, 19, 1, N, N);
        let run = e(1, 20, 5, id(1, 19), N);
        let piece = e(1, 40, 1, id(1, 22), id(1, 23));
        let after = e(1, 25, 1, id(1, 24), N);
        let o = order(&[after, piece, run, before]);
        assert_eq!(
            o.pieces
                .iter()
                .map(|p| (p.first.counter, p.len))
                .collect::<Vec<_>>(),
            vec![(19, 1), (20, 3), (40, 1), (23, 2), (25, 1)]
        );
        assert!(!o.unresolved);
    }

    #[test]
    fn a_huge_run_costs_one_piece_per_referenced_boundary() {
        let run = e(1, 100, u64::MAX / 2, N, N);
        let inside = e(2, 5, 1, id(1, 1_000_000_000), N);
        let o = order(&[run, inside]);
        assert_eq!(o.pieces.len(), 3);
        assert_eq!(
            o.pieces.iter().map(|p| p.len).sum::<u64>(),
            u64::MAX / 2 + 1
        );
        // A span running past the counter space is clamped, never overflows.
        let edge = order(&[e(1, u64::MAX - 1, 10, N, N)]);
        assert_eq!(edge.pieces.first().map(|p| p.len), Some(2));
    }

    #[test]
    fn a_missing_origin_reads_as_start_or_end_and_is_reported() {
        let a = e(1, 10, 1, N, N);
        let lost = e(1, 11, 1, id(7, 99), id(7, 98));
        let o = order_of(&[lost, a]);
        assert!(o.1);
        assert_eq!(
            o.0,
            vec![(1, 10, 1), (1, 11, 1)],
            "both start the sequence; the older comes first"
        );
    }

    #[test]
    fn a_cycle_is_broken_deterministically_and_reported() {
        let x = e(1, 10, 1, id(1, 11), N);
        let y = e(1, 11, 1, id(1, 10), N);
        let z = e(1, 12, 1, N, N);
        let selfish = e(1, 13, 1, id(1, 13), N);
        let o = order_of(&[x, y, z, selfish]);
        assert!(o.1);
        assert_eq!(
            o.0.iter().map(|p| p.1).collect::<Vec<_>>(),
            vec![12, 13, 11, 10],
            "each piece exactly once"
        );
    }

    #[test]
    fn a_duplicate_id_keeps_the_first_entry_and_is_reported() {
        let a = e(1, 10, 1, N, N);
        let again = e(1, 10, 3, N, N);
        let o = order(&[a, again]);
        assert!(o.unresolved);
        assert_eq!(
            o.pieces
                .iter()
                .map(|p| (p.entry, p.len))
                .collect::<Vec<_>>(),
            vec![(0, 1)]
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "720 permutations are slow under miri")]
    fn the_order_does_not_depend_on_the_input_order() {
        let set = [
            e(1, 10, 3, N, N),
            e(2, 20, 1, id(1, 11), id(1, 12)),
            e(1, 21, 4, id(1, 12), N),
            e(3, 22, 1, id(1, 23), N),
            e(2, 30, 1, id(1, 12), N),
            e(1, 40, 1, id(1, 12), N),
        ];
        let reference = order_of(&set);
        assert!(!reference.1);
        // Every permutation of the six entries (Heap's algorithm).
        let mut perm = set.to_vec();
        let mut c = [0usize; 6];
        let mut i = 0;
        while i < 6 {
            if c[i] < i {
                if i % 2 == 0 {
                    perm.swap(0, i);
                } else {
                    perm.swap(c[i], i);
                }
                assert_eq!(order_of(&perm), reference);
                c[i] += 1;
                i = 0;
            } else {
                c[i] = 0;
                i += 1;
            }
        }
    }
}
