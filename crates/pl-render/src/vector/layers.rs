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

/// Most masks open at once: the depth of vector targets and the cap of every raster plan.
pub(crate) const MAX_MASKS: usize = 64;

/// A layer's plan and what its masks cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The operations.
    pub(crate) ops: Vec<Op>,
    /// The total weight of the eraser fills its masks hold (an eraser in two masks counts twice).
    pub(crate) cost: u64,
    /// False when the exact plan was over its budget and masks were merged instead.
    pub(crate) exact: bool,
    /// Blocks of the layer (`block_0` and one per eraser run).
    pub(crate) blocks: usize,
    /// What the exact plan costs (equal to `cost` when `exact`).
    pub(crate) exact_cost: u64,
}

/// [`plan_within`] at most [`MAX_MASKS`] deep, every eraser weighing 1, without a budget (the
/// brief's tests; backends plan through `LayerItems::plan`).
#[cfg(test)]
pub(crate) fn plan(is_eraser: &[bool]) -> Vec<Op> {
    plan_within(is_eraser, &vec![1; is_eraser.len()], MAX_MASKS, u64::MAX).ops
}

/// The plan of a layer whose item `i` (z-order) erases when `is_eraser[i]`, with eraser masks at
/// most `depth` deep (held to `1..=MAX_MASKS`). `weights[i]` is the cost of filling eraser `i`
/// into a mask once (its segments; missing weights count 1).
///
/// An eraser removes only what lies below it in its own layer, so item `i` must be drawn under
/// exactly the erasers that follow it. The items are grouped as `block_0, mask_1, block_1, …,
/// mask_n, block_n` (a mask is a maximal run of erasers; a run with no item below it erases
/// nothing and is dropped); block `j` needs masks `j+1..=n`.
/// - When the `n` masks fit the depth, they nest: `BeginMask(m_n) … BeginMask(m_1) Draw(block_0)
///   Pop Draw(block_1) Pop … Draw(block_n)`, each eraser filled once.
/// - Deeper layers are planned in chunks, still exactly: one mask holding the union of every
///   mask after the chunk opens first, the chunk's `depth - 1` masks nest inside it, its blocks
///   are drawn, the union closes, and the rest is planned the same way. At depth 1 a chunk is one
///   block: block `j` is drawn alone under one mask holding every later eraser, so an eraser
///   is filled once for each block below it (O(n²) fills for n alternating runs).
///
/// When the exact plan's cost would pass `budget`, the earliest masks are merged instead until
/// at most `depth` remain (each eraser filled once, `exact` false): [I] a block moved under a
/// merged mask is then also erased by the eraser run that lay below it. Only hostile layers
/// (thousands of alternating write and erase runs at high resolution) reach that.
pub(crate) fn plan_within(is_eraser: &[bool], weights: &[u64], depth: usize, budget: u64) -> Plan {
    let depth = depth.clamp(1, MAX_MASKS);
    let (first, masked) = runs(is_eraser);
    let mut blocks: Vec<&[usize]> = vec![&first];
    blocks.extend(masked.iter().map(|(_, block)| block.as_slice()));
    let masks: Vec<&[usize]> = masked.iter().map(|(mask, _)| mask.as_slice()).collect();
    // prefix[j] = total weight of masks 1..=j.
    let mut prefix = vec![0_u64];
    for mask in &masks {
        let w = mask
            .iter()
            .map(|&i| weights.get(i).copied().unwrap_or(1))
            .fold(0_u64, u64::saturating_add);
        let last = prefix.last().copied().unwrap_or(0);
        prefix.push(last.saturating_add(w));
    }
    let exact_cost = exact_cost(&prefix, masks.len(), depth);
    if exact_cost <= budget {
        let mut b = Builder {
            blocks: &blocks,
            masks: &masks,
            prefix: &prefix,
            ops: Vec::new(),
            cost: 0,
            budget,
        };
        if b.exact(0, masks.len(), depth).is_some() {
            return Plan {
                ops: b.ops,
                cost: b.cost,
                exact: true,
                blocks: blocks.len(),
                exact_cost,
            };
        }
    }
    let mut plan = merged(
        first.clone(),
        masked.clone(),
        depth,
        prefix.last().copied().unwrap_or(0),
    );
    plan.blocks = blocks.len();
    plan.exact_cost = exact_cost;
    plan
}

/// What `Builder::exact` fills for `n` masks at `depth` (held to 1..), from the prefix sums of
/// the mask weights, without building the plan: the same chunks, summed in O(n / depth).
fn exact_cost(prefix: &[u64], n: usize, depth: usize) -> u64 {
    let depth = depth.max(1);
    let weight = |from: usize, to: usize| {
        if from > to {
            return 0;
        }
        let hi = prefix.get(to).copied().unwrap_or(0);
        let lo = prefix.get(from.saturating_sub(1)).copied().unwrap_or(0);
        hi.saturating_sub(lo)
    };
    let mut cost = 0_u64;
    let mut lo = 0;
    while n - lo > depth {
        let inner = depth - 1;
        // The union of the masks after the chunk, then the chunk's masks nested once each.
        cost = cost
            .saturating_add(weight(lo + inner + 1, n))
            .saturating_add(weight(lo + 1, lo + inner));
        lo += inner + 1;
    }
    cost.saturating_add(weight(lo + 1, n))
}

/// `block_0` and `(mask_j, block_j)` for j = 1..=n.
type Runs = (Vec<usize>, Vec<(Vec<usize>, Vec<usize>)>);

/// Groups a layer into runs; erasers before every other item erase nothing and are dropped.
fn runs(is_eraser: &[bool]) -> Runs {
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
    }
    (first, masked)
}

/// Builds an exact plan.
struct Builder<'a> {
    /// Block `j` (0..=n).
    blocks: &'a [&'a [usize]],
    /// Mask `j` is `masks[j - 1]` (1..=n).
    masks: &'a [&'a [usize]],
    prefix: &'a [u64],
    ops: Vec<Op>,
    cost: u64,
    budget: u64,
}

impl Builder<'_> {
    /// Blocks `lo..=hi` under masks `lo+1..=hi` (later masks are open outside), at most `depth`
    /// deep; `None` once the cost passes the budget. Recursion is at most two calls deep (the
    /// chunk inside a union nests directly); the chunks follow one another in a loop.
    fn exact(&mut self, lo: usize, hi: usize, depth: usize) -> Option<()> {
        let mut lo = lo;
        loop {
            let n = hi - lo;
            if n <= depth {
                for j in (lo + 1..=hi).rev() {
                    self.open(j, j)?;
                }
                self.draw(lo);
                for j in lo + 1..=hi {
                    self.ops.push(Op::Pop);
                    self.draw(j);
                }
                return Some(());
            }
            // `inner` masks nest inside one union of all the masks after them.
            let inner = depth - 1;
            self.open(lo + inner + 1, hi)?;
            self.exact(lo, lo + inner, inner)?;
            self.ops.push(Op::Pop);
            lo += inner + 1;
        }
    }

    /// Opens one mask holding masks `from..=to`.
    fn open(&mut self, from: usize, to: usize) -> Option<()> {
        let w = self
            .prefix
            .get(to)?
            .saturating_sub(*self.prefix.get(from - 1)?);
        self.cost = self.cost.saturating_add(w);
        if self.cost > self.budget {
            return None;
        }
        let ids = (from..=to)
            .filter_map(|j| self.masks.get(j - 1))
            .flat_map(|m| m.iter().copied())
            .collect();
        self.ops.push(Op::BeginMask(ids));
        Some(())
    }

    fn draw(&mut self, block: usize) {
        if let Some(items) = self.blocks.get(block) {
            self.ops.extend(items.iter().copied().map(Op::Draw));
        }
    }
}

/// The over-budget fallback: the earliest masks merged until at most `depth` remain, so each
/// eraser is filled once (`cost` = the weight of every mask).
fn merged(
    mut first: Vec<usize>,
    mut masked: Vec<(Vec<usize>, Vec<usize>)>,
    depth: usize,
    cost: u64,
) -> Plan {
    if masked.len() > depth {
        let excess = masked.len() - depth;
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
    let mut ops = Vec::new();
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
    Plan {
        ops,
        cost,
        exact: false,
        blocks: 0,
        exact_cost: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replays `ops`: each drawn item with the sorted erasers of its open masks (duplicates kept),
    /// and the deepest nesting. Panics on an unbalanced plan.
    fn simulate(ops: &[Op]) -> (Vec<(usize, Vec<usize>)>, usize) {
        let mut open: Vec<&Vec<usize>> = Vec::new();
        let (mut drawn, mut max) = (Vec::new(), 0);
        for op in ops {
            match op {
                Op::BeginMask(ids) => {
                    open.push(ids);
                    max = max.max(open.len());
                }
                Op::Pop => {
                    open.pop().expect("a Pop without a mask");
                }
                Op::Draw(i) => {
                    let mut set: Vec<usize> = open.iter().flat_map(|m| m.iter().copied()).collect();
                    set.sort_unstable();
                    drawn.push((*i, set));
                }
            }
        }
        assert!(open.is_empty(), "every mask closed");
        (drawn, max)
    }

    /// Every item that is not an eraser is drawn once, in order, under exactly the erasers that
    /// follow it (each once), never more than `depth` masks deep.
    fn assert_exact(is_eraser: &[bool], ops: &[Op], depth: usize) {
        let (drawn, max) = simulate(ops);
        assert!(max <= depth, "{max} masks deep, cap {depth}: {is_eraser:?}");
        let items: Vec<usize> = (0..is_eraser.len()).filter(|&i| !is_eraser[i]).collect();
        assert_eq!(
            drawn.iter().map(|d| d.0).collect::<Vec<_>>(),
            items,
            "{is_eraser:?}"
        );
        for (i, set) in drawn {
            let want: Vec<usize> = (i + 1..is_eraser.len()).filter(|&e| is_eraser[e]).collect();
            assert_eq!(set, want, "item {i} of {is_eraser:?} at depth {depth}");
        }
    }

    #[test]
    fn a_depth_limited_plan_is_exact_for_every_short_layer() {
        for len in 0..=10_usize {
            for bits in 0..1_u32 << len {
                let is_eraser: Vec<bool> = (0..len).map(|i| bits >> i & 1 == 1).collect();
                for depth in [1, 2, 3, MAX_MASKS] {
                    let p = plan_within(&is_eraser, &vec![1; len], depth, u64::MAX);
                    assert!(p.exact);
                    assert_exact(&is_eraser, &p.ops, depth);
                }
            }
        }
    }

    #[test]
    fn at_depth_one_each_block_has_one_mask_of_every_later_eraser() {
        let p = plan_within(
            &[false, true, false, true, false],
            &[0, 5, 0, 7, 0],
            1,
            u64::MAX,
        );
        assert_eq!(
            p.ops,
            vec![
                Op::BeginMask(vec![1, 3]),
                Op::Draw(0),
                Op::Pop,
                Op::BeginMask(vec![3]),
                Op::Draw(2),
                Op::Pop,
                Op::Draw(4)
            ]
        );
        assert_eq!(p.cost, 5 + 7 + 7, "eraser 3 is filled into both masks");
        let nested = plan_within(
            &[false, true, false, true, false],
            &[0, 5, 0, 7, 0],
            2,
            u64::MAX,
        );
        assert_eq!(nested.cost, 12, "nested, each eraser once");
    }

    #[test]
    fn an_exact_plan_over_its_budget_merges_masks_and_only_over_erases() {
        // s0 (e s)×100 at depth 1 needs 5,050 eraser fills exactly; allow 500.
        let mut is_eraser = vec![false];
        for _ in 0..100 {
            is_eraser.extend([true, false]);
        }
        let weights = vec![1; is_eraser.len()];
        let p = plan_within(&is_eraser, &weights, 1, 500);
        assert!(!p.exact);
        assert!(p.cost <= 100, "each eraser filled at most once: {}", p.cost);
        let (drawn, max) = simulate(&p.ops);
        assert!(max <= 1);
        let items: Vec<usize> = (0..is_eraser.len()).filter(|&i| !is_eraser[i]).collect();
        assert_eq!(drawn.iter().map(|d| d.0).collect::<Vec<_>>(), items);
        for (i, set) in drawn {
            for e in (i + 1..is_eraser.len()).filter(|&e| is_eraser[e]) {
                assert!(set.contains(&e), "item {i} keeps eraser {e}");
            }
        }
        // Within budget the same layer is exact.
        let p = plan_within(&is_eraser, &weights, 1, 5_050);
        assert!(p.exact);
        assert_eq!(p.cost, 5_050);
        assert_eq!((p.blocks, p.exact_cost), (101, 5_050));
        let over = plan_within(&is_eraser, &weights, 1, 500);
        assert_eq!(
            (over.blocks, over.exact_cost),
            (101, 5_050),
            "what the exact plan needed"
        );
        assert_exact(&is_eraser, &p.ops, 1);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(200))]
        #[test]
        fn depth_limited_plans_of_long_layers_are_exact(
            is_eraser in proptest::collection::vec(proptest::bool::weighted(0.4), 0..400),
            depth in 1_usize..=7,
        ) {
            let weights = vec![1; is_eraser.len()];
            for d in [depth, MAX_MASKS] {
                let p = plan_within(&is_eraser, &weights, d, u64::MAX);
                proptest::prop_assert!(p.exact);
                proptest::prop_assert_eq!(p.cost, p.exact_cost, "the up-front cost is the plan's");
                assert_exact(&is_eraser, &p.ops, d);
            }
        }
    }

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
    fn nesting_is_capped_at_max_masks_without_merging() {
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
