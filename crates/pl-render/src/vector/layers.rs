// SPDX-License-Identifier: AGPL-3.0-or-later
//! Turns a layer's z-ordered strokes and erasers into a nested mask plan (spec §8.4). Task C10a.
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

/// One drawing operation of a layer, indices into the layer's item list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    /// Open a soft mask that erases the union of these eraser items.
    BeginMask(Vec<usize>),
    /// Draw item `i` (a stroke or an image).
    Draw(usize),
    /// Close the innermost open mask.
    Pop,
}

/// Most masks open at once.
pub(crate) const MAX_MASKS: usize = 64;

/// `is_eraser[i]` says whether item `i` (z-order) erases. Returns the plan.
///
/// An eraser removes only what lies below it in its own layer, so item `i` is drawn under one
/// mask per run of erasers that follows it. The items are grouped as `block_0, mask_1, block_1,
/// …, mask_n, block_n` (a mask is a maximal run of erasers; a run with no item below it erases
/// nothing and is dropped), the masks open from the last to the first, and each block is drawn
/// after the masks above it have closed:
/// `BeginMask(m_n) … BeginMask(m_1) Draw(block_0) Pop Draw(block_1) Pop … Draw(block_n)`.
///
/// At most [`MAX_MASKS`] masks are open at once: while there are more, the two earliest are
/// merged into one, which moves the block between them under the merged mask. [I] That block is
/// then also erased by the earlier eraser run, which lay below it: an accepted approximation for
/// layers with more than 64 runs of erasers between strokes (spec §8.4 leaves the device's own
/// eraser semantics unverified), traded for a bounded mask depth (each open mask costs a raster
/// layer when the page is rasterised).
pub(crate) fn plan(is_eraser: &[bool]) -> Vec<Op> {
    // block_0, then (mask_j, block_j) for j = 1..=n.
    let mut first: Vec<usize> = Vec::new();
    let mut masked: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (i, &erases) in is_eraser.iter().enumerate() {
        if !erases {
            match masked.last_mut() {
                Some((_, block)) => block.push(i),
                None => first.push(i),
            }
        } else if let Some((mask, block)) = masked.last_mut()
            && block.is_empty()
        {
            // An eraser continues the current run while no item followed it.
            mask.push(i);
        } else if !(first.is_empty() && masked.is_empty()) {
            masked.push((vec![i], Vec::new()));
        }
        // Otherwise the eraser has nothing below it to erase.
    }
    // Merge the two earliest masks until at most MAX_MASKS remain: block_1 moves under the
    // merged mask, which now precedes block_2.
    if masked.len() > MAX_MASKS {
        let excess = masked.len() - MAX_MASKS;
        let mut rest = masked.split_off(excess + 1);
        let mut merged_mask = Vec::new();
        let mut last_block = Vec::new();
        for (k, (mask, block)) in masked.into_iter().enumerate() {
            merged_mask.extend(mask);
            if k == excess {
                last_block = block;
            } else {
                first.extend(block);
            }
        }
        rest.insert(0, (merged_mask, last_block));
        masked = rest;
    }
    let mut ops = Vec::with_capacity(is_eraser.len() + 2 * masked.len());
    ops.extend(
        masked
            .iter()
            .rev()
            .map(|(mask, _)| Op::BeginMask(mask.clone())),
    );
    ops.extend(first.into_iter().map(Op::Draw));
    for (_, block) in masked {
        ops.push(Op::Pop);
        ops.extend(block.into_iter().map(Op::Draw));
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_without_erasers_is_drawn_in_order() {
        assert_eq!(
            plan(&[false, false, false]),
            vec![Op::Draw(0), Op::Draw(1), Op::Draw(2)]
        );
    }

    #[test]
    fn each_stroke_is_masked_only_by_erasers_after_it() {
        // s0 e1 s2 e3 s4: s0 under masks e3 and e1, s2 under e3, s4 under none.
        let ops = plan(&[false, true, false, true, false]);
        assert_eq!(
            ops,
            vec![
                Op::BeginMask(vec![3]),
                Op::BeginMask(vec![1]),
                Op::Draw(0),
                Op::Pop,
                Op::Draw(2),
                Op::Pop,
                Op::Draw(4)
            ]
        );
    }

    #[test]
    fn consecutive_erasers_share_one_mask_and_leading_erasers_erase_nothing() {
        assert_eq!(
            plan(&[true, false, true, true, false]),
            vec![Op::BeginMask(vec![2, 3]), Op::Draw(1), Op::Pop, Op::Draw(4)]
        );
    }

    #[test]
    fn nesting_is_capped_by_merging_the_earliest_masks() {
        let mut items = Vec::new();
        for _ in 0..100 {
            items.push(false);
            items.push(true);
        }
        let ops = plan(&items);
        let mut depth = 0_usize;
        let mut max = 0;
        for op in &ops {
            match op {
                Op::BeginMask(_) => {
                    depth += 1;
                    max = max.max(depth)
                }
                Op::Pop => depth -= 1,
                Op::Draw(_) => {}
            }
        }
        assert!(max <= MAX_MASKS, "{max}");
        assert_eq!(depth, 0, "balanced");
        assert_eq!(ops.iter().filter(|o| matches!(o, Op::Draw(_))).count(), 100);
    }
}
