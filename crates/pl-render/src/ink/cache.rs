// SPDX-License-Identifier: AGPL-3.0-or-later
//! The ink mesh cache (spec §8.3): tessellated pages up to 64 MiB, weighed by their mesh bytes,
//! visible pages pinned so off-screen pages are evicted first. Task C6.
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

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use quick_cache::sync::Cache;
use quick_cache::{DefaultHashBuilder, Lifecycle, OptionsBuilder, Weighter};

use crate::geom::DocKey;
use crate::ink::{AnchoredGroup, HighlightRect, ImagePlacement, InkMesh, InkVertex, PageInk};
use crate::pool::MemoryMode;

/// The mesh cache's full budget in bytes (spec §8.3: ink meshes 64 MiB).
pub const MESH_BUDGET: u64 = 64 << 20;

/// `estimated_items` for the cache: at most 62 keeps quick_cache at one shard even if the explicit
/// shard count were lost, and one shard means an entry up to 97 % of the whole budget is admitted
/// (a sharded cache refuses one heavier than 97 % of a shard, and `get` would then miss silently).
const ESTIMATED_PAGES: usize = 32;

/// A page's mesh weight in bytes (CR3): Σ vertices × 32 + indices × 2 over its meshes, plus
/// highlights × 24 and image placements × 56 (each item's size in memory).
pub fn weight_of(ink: &PageInk) -> u64 {
    let bytes = |count: usize, size: usize| (count as u64).saturating_mul(size as u64);
    ink.meshes
        .iter()
        .fold(0_u64, |w, m| {
            w.saturating_add(bytes(m.vertices.len(), size_of::<InkVertex>()))
                .saturating_add(bytes(m.indices.len(), size_of::<u16>()))
        })
        .saturating_add(bytes(ink.highlights.len(), size_of::<HighlightRect>()))
        .saturating_add(bytes(ink.images.len(), size_of::<ImagePlacement>()))
}

/// What a cached page really holds: the capacity, not the length, of every list (a closed mesh keeps
/// up to a quarter of its length spare), plus the page's own struct and the shared pointer, so the
/// cache's budget bounds its heap (review M3) and even an empty page weighs something and can be
/// evicted (quick_cache never evicts an entry of weight 0). [`weight_of`] stays the length-based
/// measure CR3 defines.
fn entry_weight(ink: &PageInk) -> u64 {
    let bytes = |count: usize, size: usize| (count as u64).saturating_mul(size as u64);
    ink.meshes
        .iter()
        .fold(0_u64, |w, m| {
            w.saturating_add(bytes(m.vertices.capacity(), size_of::<InkVertex>()))
                .saturating_add(bytes(m.indices.capacity(), size_of::<u16>()))
        })
        .saturating_add(bytes(ink.meshes.capacity(), size_of::<InkMesh>()))
        .saturating_add(bytes(ink.highlights.capacity(), size_of::<HighlightRect>()))
        .saturating_add(bytes(ink.images.capacity(), size_of::<ImagePlacement>()))
        .saturating_add(bytes(ink.anchored.capacity(), size_of::<AnchoredGroup>()))
        .saturating_add((size_of::<PageInk>() + 2 * size_of::<usize>()) as u64)
}

#[derive(Clone)]
struct InkWeighter;

impl Weighter<(DocKey, u32), Arc<PageInk>> for InkWeighter {
    fn weight(&self, _key: &(DocKey, u32), ink: &Arc<PageInk>) -> u64 {
        entry_weight(ink)
    }
}

/// The visible pages: never evicted while they are listed.
#[derive(Clone, Default)]
struct Pins(Arc<RwLock<HashSet<(DocKey, u32)>>>);

impl Lifecycle<(DocKey, u32), Arc<PageInk>> for Pins {
    type RequestState = ();

    fn is_pinned(&self, key: &(DocKey, u32), _ink: &Arc<PageInk>) -> bool {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }
}

/// Tessellated pages by document and page (spec §8.3): weighed by their mesh bytes; pages listed by
/// [`MeshCache::set_visible`] are pinned, so off-screen pages go first. Pinned pages still count
/// towards the weight; if the visible pages alone outweigh the budget they all stay. `Send + Sync`.
pub struct MeshCache {
    full: u64,
    budget: Mutex<u64>,
    pins: Pins,
    inner: Cache<(DocKey, u32), Arc<PageInk>, InkWeighter, DefaultHashBuilder, Pins>,
}

impl MeshCache {
    /// A cache of `budget` bytes ([`MESH_BUDGET`] in the app), one shard, so any page up to 97 % of
    /// the budget is admitted.
    pub fn new(budget: u64) -> MeshCache {
        let pins = Pins::default();
        let inner = match OptionsBuilder::new()
            .estimated_items_capacity(ESTIMATED_PAGES)
            .weight_capacity(budget)
            .shards(1)
            .build()
        {
            Ok(options) => Cache::with_options(
                options,
                InkWeighter,
                DefaultHashBuilder::default(),
                pins.clone(),
            ),
            // Unreachable: both required options are set. The fallback is one shard as well.
            Err(_) => Cache::with(
                ESTIMATED_PAGES,
                budget,
                InkWeighter,
                DefaultHashBuilder::default(),
                pins.clone(),
            ),
        };
        MeshCache {
            full: budget,
            budget: Mutex::new(budget),
            pins,
            inner,
        }
    }

    /// The cached ink of `page` of `doc`.
    pub fn get(&self, doc: DocKey, page: u32) -> Option<Arc<PageInk>> {
        self.inner.get(&(doc, page))
    }

    /// Caches `ink` as `page` of `doc`, evicting unpinned pages (least recently useful first) to
    /// stay within the budget.
    pub fn insert(&self, doc: DocKey, page: u32, ink: Arc<PageInk>) {
        self.inner.insert((doc, page), ink);
    }

    /// Makes `pages` the visible pages of `doc` (pinned); its other pages become evictable.
    pub fn set_visible(&self, doc: DocKey, pages: &[u32]) {
        let mut pins = self.pins.0.write().unwrap_or_else(PoisonError::into_inner);
        pins.retain(|(d, _)| *d != doc);
        pins.extend(pages.iter().map(|&p| (doc, p)));
    }

    /// Drops every page of `doc` and its pins (the document closed).
    pub fn evict_doc(&self, doc: DocKey) {
        self.inner.retain(|(d, _), _| *d != doc);
        self.pins
            .0
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(d, _)| *d != doc);
    }

    /// The full budget in [`MemoryMode::Normal`], half of it when hidden or under pressure (spec
    /// §8.3); shrinking evicts unpinned pages at once.
    pub fn set_mode(&self, mode: MemoryMode) {
        let target = match mode {
            MemoryMode::Normal => self.full,
            MemoryMode::Hidden | MemoryMode::Pressure => self.full / 2,
        };
        let mut budget = self.budget.lock().unwrap_or_else(PoisonError::into_inner);
        if *budget != target {
            self.inner.set_capacity(target);
            *budget = target;
        }
    }

    /// The weight of every cached page in bytes (its meshes, highlights, images and headers).
    pub fn weight(&self) -> u64 {
        self.inner.weight()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::ink::{Blend, PageInk};
    use crate::pens::InkClass;
    use pl_format::rm::scene::SceneFlags;

    /// A page with one mesh of `vertices` vertices and `indices` indices, `highlights` highlights and
    /// `images` images.
    fn page(vertices: usize, indices: usize, highlights: usize, images: usize) -> PageInk {
        let v = InkVertex {
            p0: [0.0; 2],
            p1: [0.0; 2],
            r0: 1.0,
            r1: 1.0,
            rgba: 0xFF,
            corner: 0,
        };
        PageInk {
            meshes: vec![InkMesh {
                vertices: vec![v; vertices],
                indices: vec![0; indices],
                bbox: Rect::default(),
                class: InkClass::Capsule,
                layer: 0,
                blend: Blend::Normal,
                epoch: 0,
            }],
            highlights: vec![
                HighlightRect {
                    rect: Rect::default(),
                    rgba: 0,
                    layer: 0
                };
                highlights
            ],
            anchored: Vec::new(),
            images: vec![
                ImagePlacement {
                    asset: [0; 16],
                    quad: [[0.0; 2]; 4],
                    layer: 0,
                    before_mesh: 0
                };
                images
            ],
            flags: SceneFlags::default(),
            over_budget: false,
        }
    }

    #[test]
    fn weight_of_counts_vertex_index_highlight_and_image_bytes() {
        assert_eq!(
            (
                size_of::<InkVertex>(),
                size_of::<HighlightRect>(),
                size_of::<ImagePlacement>()
            ),
            (32, 24, 56)
        );
        // 10 × 32 + 15 × 2 + 2 × 24 + 1 × 56 = 454.
        assert_eq!(weight_of(&page(10, 15, 2, 1)), 454);
        assert_eq!(weight_of(&page(0, 0, 0, 0)), 0);
        // An empty page still weighs its headers in the cache, so it can be evicted.
        assert!(entry_weight(&page(0, 0, 0, 0)) > 0);
        assert_eq!(
            entry_weight(&page(10, 15, 2, 1)) - weight_of(&page(10, 15, 2, 1)),
            entry_weight(&page(0, 0, 0, 0))
        );
    }

    #[test]
    fn one_shard_admits_a_page_of_nine_tenths_of_the_budget() {
        let heavy = Arc::new(page(28_000, 0, 0, 0)); // 896,000 bytes + headers
        let budget = 1_000_000;
        let cache = MeshCache::new(budget);
        assert_eq!(cache.inner.num_shards(), 1);
        cache.insert(DocKey(1), 0, Arc::clone(&heavy));
        assert!(cache.get(DocKey(1), 0).is_some());
        // Positive control: quick_cache's default sharding refuses the same page silently.
        let sharded: Cache<(DocKey, u32), Arc<PageInk>, InkWeighter> =
            Cache::with_weighter(1000, budget, InkWeighter);
        assert!(sharded.num_shards() > 1);
        sharded.insert((DocKey(1), 0), heavy);
        assert!(sharded.get(&(DocKey(1), 0)).is_none());
    }

    #[test]
    fn hidden_halves_the_budget_and_normal_restores_it() {
        let ink = Arc::new(page(1000, 1500, 0, 0));
        let w = entry_weight(&ink);
        let cache = MeshCache::new(10 * w);
        for p in 0..9 {
            cache.insert(DocKey(1), p, Arc::clone(&ink));
        }
        assert_eq!(cache.weight(), 9 * w);
        cache.set_mode(MemoryMode::Hidden);
        assert!(cache.weight() <= 5 * w, "{}", cache.weight());
        cache.set_mode(MemoryMode::Pressure);
        assert!(cache.weight() <= 5 * w);
        cache.set_mode(MemoryMode::Normal);
        for p in 10..19 {
            cache.insert(DocKey(1), p, Arc::clone(&ink));
        }
        assert!(
            cache.weight() > 5 * w && cache.weight() <= 10 * w,
            "{}",
            cache.weight()
        );
    }

    #[test]
    fn visible_pages_are_replaced_per_document_and_closing_a_document_drops_only_it() {
        let ink = Arc::new(page(1000, 1500, 0, 0));
        let w = entry_weight(&ink);
        let pinned = |c: &MeshCache, d, p| c.pins.0.read().unwrap().contains(&(DocKey(d), p));
        let cache = MeshCache::new(3 * w);
        cache.set_visible(DocKey(1), &[0]);
        cache.set_visible(DocKey(2), &[7]);
        cache.insert(DocKey(1), 0, Arc::clone(&ink));
        cache.insert(DocKey(2), 7, Arc::clone(&ink));
        cache.insert(DocKey(1), 5, Arc::clone(&ink));
        // Page 0 of document 1 stops being visible and page 5 becomes so; document 2 untouched.
        cache.set_visible(DocKey(1), &[5]);
        assert!(!pinned(&cache, 1, 0) && pinned(&cache, 1, 5) && pinned(&cache, 2, 7));
        // Shrinking to room for one page: the unpinned page goes, the two visible ones stay (the
        // visible pages alone may outweigh the budget).
        cache.set_mode(MemoryMode::Hidden);
        assert!(
            cache.get(DocKey(1), 0).is_none(),
            "no longer pinned, so evicted"
        );
        assert!(cache.get(DocKey(1), 5).is_some() && cache.get(DocKey(2), 7).is_some());
        assert_eq!(cache.weight(), 2 * w);
        // Positive control: while page 0 was pinned, the same shrink kept it.
        let control = MeshCache::new(3 * w);
        control.set_visible(DocKey(1), &[0]);
        control.insert(DocKey(1), 0, Arc::clone(&ink));
        control.insert(DocKey(1), 5, Arc::clone(&ink));
        control.set_mode(MemoryMode::Hidden);
        assert!(control.get(DocKey(1), 0).is_some() && control.get(DocKey(1), 5).is_none());
        // Closing document 1 drops its pages and its pins, and nothing of document 2.
        cache.evict_doc(DocKey(1));
        assert!(cache.get(DocKey(1), 5).is_none());
        assert!(cache.get(DocKey(2), 7).is_some());
        assert_eq!(cache.weight(), w);
        assert!(
            cache
                .pins
                .0
                .read()
                .unwrap()
                .iter()
                .all(|(d, _)| *d == DocKey(2))
        );
    }

    #[test]
    fn a_full_cache_holds_no_more_heap_than_its_budget() {
        // Review M3: pages whose lists keep spare capacity (a mesh keeps up to a quarter of its
        // length spare, `trim`; here twice the length to make it plain). The cache weighs what
        // the pages really hold, so their real capacity stays within its budget.
        let spare = |len: usize, cap: usize| {
            let mut ink = page(len, len, 0, 0);
            for m in &mut ink.meshes {
                m.vertices.reserve_exact(cap - len);
                m.indices.reserve_exact(cap - len);
            }
            Arc::new(ink)
        };
        let budget = 1 << 20;
        let cache = MeshCache::new(budget);
        for p in 0..64 {
            cache.insert(DocKey(1), p, spare(1000, 2000));
        }
        let held: u64 = cache
            .inner
            .iter()
            .map(|(_, ink)| {
                ink.meshes
                    .iter()
                    .map(|m| m.vertices.capacity() as u64 * 32 + m.indices.capacity() as u64 * 2)
                    .sum::<u64>()
            })
            .sum();
        assert!(held > budget / 2, "the cache is full: {held}");
        assert!(held <= budget, "{held} > {budget}");
    }
}
