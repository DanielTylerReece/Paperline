# Vendored crates

Third-party crates Paperline builds from this directory instead of crates.io, each wired in with `[patch.crates-io]` in the root `Cargo.toml`. They are not workspace members (`[workspace] exclude`) and keep their own licences: `scripts/check-spdx.sh` skips `vendor/`, and `vendor/rustfmt.toml` stops rustfmt (and the pre-commit hook's format check) from rewriting them. Every file is byte-identical to the upstream release except the changes listed here.

## lyon_tessellation 1.0.23

| | |
|---|---|
| Upstream | crates.io `lyon_tessellation` 1.0.23, `.crate` sha256 `fd4872650e70dc907dd4f7ebc449d7d657a0d2658e423b2e724970870bbbf75b` (the checksum `Cargo.lock` recorded before vendoring). Packaged from https://github.com/nical/lyon commit `db98d26a1a90076a7a894262dcb51117eef643c8`, `crates/tessellation` (`.cargo_vcs_info.json`) |
| Licence | MIT OR Apache-2.0 (used under MIT). The crate tarball ships no licence files: `LICENSE-MIT` and `LICENSE-APACHE` are the lyon repository root's files at that commit (git blobs `e6d4b179949c58d7a4143d661ccdfecabcebcf54`, `47f4fd0e8982271e9b7662380fae36a1ac007cf1`) |
| Changes | Marked `PAPERLINE PATCH` (diff below). `src/monotone.rs`: the monotone fix (G20). `src/fill.rs` (G20 round 4): two read-only counters, `FillTessellator::recoveries()` (error recoveries in the last tessellation) and `FillTessellator::largest_snap()` (the largest distance a vertex was moved onto an edge), and a scale-aware `is_near`. Added: the two licence files. Left out: the crate's own `Cargo.lock` (cargo ignores it for a path dependency, and lockfile scanners would report lyon's dev-dependencies). Nothing else differs |
| Why | Task G20. `FillTessellator` can emit overlapping triangles, so a translucent stroke darkens over itself (spec §8.4), and a simple polygon (an erase area) gets a triangle reaching outside it. `AdvancedMonotoneTessellator::vertex` flushes a side's run, `flush_side_impl` resets that side's `reference_point` to the flushed run's last vertex, and the vertex that triggered the flush is pushed without being folded back in. The opposite side's next flush relaxes `conservative_reference_x` to that short value, forgetting a still-pending vertex, so the opposite side batches a convex chain across it. A leftover case of lyon issue #623 (https://github.com/nical/lyon/issues/623, fixed in part by PR #624). Smallest reproduction: `M 10 0 L -9 1 L 1 3 L -9 6 L -4 5 L 5 4 L 1 2 Z` (area 30.5), which 1.0.23 fills as `(0,1,2) (4,2,5) (2,1,3) (3,2,5) (5,3,6)`, area 35.5. |
| Why `fill.rs` (round 4) | **Error recovery.** When `scan_active_edges` finds the active edges out of order (`IncorrectActiveEdgeOrder`), `recover_from_error` re-sorts them, then reconciles only the span *count*: it flushes and pops spans from the end of the list. The span that vanished is next to the disturbance, so spans to its right are fed the wrong edges' vertices (overlapping triangles) and the popped span's area is never triangulated (a hole: 5.9 and 7.1 units² on two pen strokes). <br><br>**Trigger.** At page scale, a crossing near an edge's lower end rounds onto the end's f32 row 1-2 steps past it. `is_near`'s fixed radius (3.16e-5, a squared distance under 1e-9) is smaller than one f32 step once \|c\| ≥ 512, so lyon extends the edge to the crossing instead of snapping (the "flip"). A second edge ending at the same point then breaks the order. <br><br>**The changes.** The scale-aware `is_near` also accepts points within 4·m·`f32::EPSILON` per axis (m the larger coordinate magnitude), as the above-the-sweep-line fix-up already does with `next_after`. Up to \|c\| ≈ 47 that box lies inside the fixed circle (4·m·ε·√2 < 3.16e-5), so nothing changes there. The counters change nothing: pl-render reads `recoveries()` after a fill and fills a piece that recovered again with lyon's horizontal sweep (`FillOptions::with_sweep_orientation`), keeping that fill; only if it does not complete, or the page budget refuses its mesh, is the vertical fill made again and kept. `largest_snap()` is observation only (lyon's vertex-on-edge snap, within half the tolerance, is its designed behaviour): only pl-render's tests read it, to bound which unfilled cells a snap can explain |
| Upstream status | No release or `main` commit fixes either (1.0.23 is the newest release; `main` at `2b484f04`, 2026-12-02, has the same `monotone.rs` and `fill.rs`). No issue covers the recovery's span bookkeeping (searched: IncorrectActiveEdgeOrder, recover_from_error, flip, precision, holes, overlapping triangles). No upstream report filed yet |
| Guards | pl-render `ink::outline` tests. Monotone fix: `lyon_never_batches_a_monotone_chain_across_a_pending_corner`, `lyons_default_fill_of_the_monotone_case_covers_its_area_once`, `lyon_fills_random_monotone_polygons_exactly` and `a_double_reversal_with_discs_at_both_ends_covers_every_cell_once` fail against unpatched 1.0.23. Scale-aware `is_near`: `a_pencil_crossing_two_f32_steps_past_an_edge_end_at_page_scale_fills_without_a_recovery` and `a_paintbrush_crossing_one_f32_step_past_an_edge_end_at_page_scale_fills_without_a_recovery` assert that the vertical sweep does not recover on two pen strokes 1.0.23 recovered on (overlaps and a dropped span), and fail without it. Recovery counter and pl-render's refill trigger: `a_fill_lyon_recovered_in_is_made_again_with_the_horizontal_sweep`, a stroke the vertical sweep still recovers on (14 cells twice and 14 dropped), fails with the refill off or without `recoveries()`. The refill path past its trigger (forced, a unit check): `the_horizontal_refill_forced_past_its_trigger_fills_without_a_fault`, `a_refill_that_does_not_complete_keeps_the_vertical_fill`, `a_refill_refused_or_panicking_halfway_keeps_the_vertical_fill`, `every_budget_that_holds_the_vertical_fill_draws_the_stroke_whatever_becomes_of_its_refill` and `a_refill_whose_copy_is_refused_leaves_no_trace_in_the_meshes` |

**Advisories: check by hand.** With the path patch, `Cargo.lock`'s `lyon_tessellation` entry has no crates.io `source` or `checksum`, so OSV-Scanner (the nightly `osv` job) cannot match it to the crates.io package, and cargo-deny's advisory check may not either. Until this copy is removed, check lyon_tessellation's advisories (RustSec, GitHub advisories for nical/lyon) by hand at each dependency review.

**REMOVAL TRIGGER:** a `lyon_tessellation` release containing equivalent fixes for the monotone stage and the error recovery (or the precision flip that leads to it), and a way to learn that a fill recovered (the counter pl-render's refill reads; without it, keep a vendored counter). Then bump the `=` pin in the root `Cargo.toml`, delete the `[patch.crates-io]` entry and `vendor/lyon_tessellation/`, and run the guard tests against the release as published. Some check only the result and must pass as they are. The others also assert what this lyon does on one stroke; there a failed premise says nothing about the release, and is re-checked as follows (all in `crates/pl-render/src/ink/outline/tests/fill_checks.rs` unless noted):

| Guard | On the new release |
|---|---|
| The four monotone tests (the random polygons' is in `outline.rs`) | Must pass unchanged |
| The refill path: forced, not completed, refused or panicking halfway, its copy refused | Must pass unchanged, except where the premise is that lyon recovers on a stroke: that stroke is the trigger test's (`recovering_paintbrush`) |
| The two page-scale `..._fills_without_a_recovery` tests | No fault, with and without the refill: must pass. The counts (no recovery, no horizontal fill) hold only if the release fixes the flip; if it fixes the recovery's bookkeeping instead, lyon may still recover there: drop the counts and keep the fault checks |
| The trigger test, `a_fill_lyon_recovered_in_is_made_again_with_the_horizontal_sweep` | Its premise is that lyon recovers on `recovering_paintbrush` and leaves faults. If that fails, find another stroke (below) and replace that function's stroke and tolerance (the refill-path tests and `the_kept_snap_is_the_kept_fills` use it too) |
| The sliver test, `a_vertex_snapped_onto_an_edge_covers_at_most_its_tolerance_sliver_twice` | Re-check its premise, that lyon's snap puts the cell at (−4.159, −5.121) in 3 triangles. If it fails, take a walk for which the soak counts a cell covered twice within lyon's tolerance (1 in 40,000), and derive the edge, the vertex and the bound from it. If the release no longer takes a vertex near an edge to lie on it, retire the test and the oracle's tolerance band with it |
| The oracle's snap bound (`a_snap_can_empty`, `sweeps::take_kept_snap`) | Reads `largest_snap()`. Without it in the release, bound the edges by lyon's tolerance alone (the oracle before G20b) and drop the two tests of the bound, `a_cell_left_out_next_to_an_edge_is_a_fault_unless_lyon_snapped_that_far` and `the_kept_snap_is_the_kept_fills` |

**Finding a recovering stroke** (how G20 round 6 found the present one): draw strokes as the soak does (`soak_random_strokes_fill_without_holes_overlap_or_overreach`, seeded), put each through `faults_both_ways`, and take one whose vertical fill recovered (`vertical_recovered == 1`) and has faults with the refill off, and none as the product fills it. Expect to need many: seeds 1 and 2 at 20,000 cases gave 25 recoveries, none with a fault the 0.25 grid sees; seed 1 at 100,000 cases, stopped after 94 recoveries, gave 5 with one. If a search that long finds no recovery, or none with a fault, the refill may have become unnecessary: then decide whether to retire it with its tests and the need for a recovery counter, rather than keep a trigger no test reaches.

The exact diff from upstream:

```diff
--- a/src/monotone.rs (lyon_tessellation 1.0.23, crates.io)
+++ b/src/monotone.rs (vendor/lyon_tessellation)
@@ -328,6 +328,16 @@
                 self.tess.monotone_vertex(v);
                 opposite_side_ev.conservative_reference_x = opposite_side_ev.reference_point.x;
             }
+
+            // PAPERLINE PATCH (G20, 2026-12-12; vendor/README.md): flush_side reset reference_point
+            // to the flushed run's last vertex, but `pos` (pushed below) is pending in this side's
+            // run: keep it in the run's extent, or the opposite side's next flush relaxes
+            // conservative_reference_x past it and a batched convex chain on the opposite side can
+            // cover it (overlapping triangles; a leftover case of lyon issue #623).
+            match side {
+                Side::Left => side_ev.reference_point.x = side_ev.reference_point.x.max(pos.x),
+                Side::Right => side_ev.reference_point.x = side_ev.reference_point.x.min(pos.x),
+            }
         }
 
         side_ev.push(MonotoneVertex { pos, id, side });
--- a/src/fill.rs (lyon_tessellation 1.0.23, crates.io)
+++ b/src/fill.rs (vendor/lyon_tessellation)
@@ -130,6 +130,9 @@
     merge_split_event: bool,
     above: Range<ActiveEdgeIdx>,
     winding_before_point: WindingState,
+    // PAPERLINE PATCH (G20 round 4, 2026-12-12; vendor/README.md): the largest distance, this
+    // tessellation, between a vertex and an edge it was taken to lie on. Observation only.
+    largest_snap: f32,
 }
 
 impl ActiveEdgeScan {
@@ -143,6 +146,7 @@
             merge_split_event: false,
             above: 0..0,
             winding_before_point: WindingState::new(),
+            largest_snap: 0.0,
         }
     }
 
@@ -549,6 +553,9 @@
 
     scan: ActiveEdgeScan,
     events: EventQueue,
+    // PAPERLINE PATCH (G20 round 4, 2026-12-12; vendor/README.md): error recoveries, this
+    // tessellation. Observation only.
+    recoveries: u32,
 }
 
 impl Default for FillTessellator {
@@ -584,9 +591,24 @@
 
             scan: ActiveEdgeScan::new(),
             events: EventQueue::new(),
+            recoveries: 0,
         }
     }
 
+    // PAPERLINE PATCH (G20 round 4, 2026-12-12; vendor/README.md): what the last tessellation
+    // could not do exactly, read by the caller to decide whether to tessellate again.
+    /// How many times the last tessellation fell back on error recovery. Its output may then
+    /// overlap itself or leave holes.
+    pub fn recoveries(&self) -> u32 {
+        self.recoveries
+    }
+
+    /// The largest distance, in the last tessellation, between a vertex and an active edge it
+    /// was taken to lie on (within half the tolerance); 0 when no vertex was moved onto an edge.
+    pub fn largest_snap(&self) -> f32 {
+        self.scan.largest_snap
+    }
+
     /// Compute the tessellation from a path iterator.
     pub fn tessellate(
         &mut self,
@@ -772,6 +794,7 @@
         }
 
         self.reset();
+        self.recoveries = 0; // PAPERLINE PATCH (G20 round 4)
 
         if let Some(store) = attrib_store {
             self.attrib_buffer.resize(store.num_attributes(), 0.0);
@@ -793,6 +816,7 @@
         builder.begin_geometry();
 
         let mut scan = mem::replace(&mut self.scan, ActiveEdgeScan::new());
+        scan.largest_snap = 0.0; // PAPERLINE PATCH (G20 round 4)
 
         let result = self.tessellator_loop(attrib_store, &mut scan, builder);
 
@@ -1392,6 +1416,7 @@
                 active_edge.from,
                 active_edge.to
             );
+            scan.largest_snap = scan.largest_snap.max((ex - current_x).abs()); // PAPERLINE PATCH (G20 round 4)
             scan.edges_to_split.push(active_edge_idx);
             return Ok(true);
         }
@@ -2077,6 +2102,7 @@
     #[inline(never)]
     fn recover_from_error(&mut self, _error: InternalError, output: &mut dyn FillGeometryBuilder) {
         tess_log!(self, "Attempt to recover error {:?}", _error);
+        self.recoveries += 1; // PAPERLINE PATCH (G20 round 4)
 
         self.sort_active_edges();
 
@@ -2280,7 +2306,17 @@
 
 #[inline]
 pub(crate) fn is_near(a: Point, b: Point) -> bool {
-    (a - b).square_length() < 0.000000001
+    let d = a - b;
+    if d.square_length() < 0.000000001 {
+        return true;
+    }
+    // PAPERLINE PATCH (G20 round 4, 2026-12-12; vendor/README.md): also within a few f32 steps
+    // at the points' magnitude, as the above-the-sweep-line fixup already is (next_after). The
+    // fixed radius is smaller than one f32 step past |c| = 512, so a crossing that rounds just
+    // past an edge's end was flipped instead of snapped, which could break the active edge order.
+    let m = a.x.abs().max(a.y.abs()).max(b.x.abs()).max(b.y.abs());
+    let r = 4.0 * m * f32::EPSILON;
+    d.x.abs() <= r && d.y.abs() <= r
 }
 
 #[inline]
```

To check the tree against upstream: download the 1.0.23 `.crate`, verify its sha256 above, unpack it, and `diff -ru` it against `vendor/lyon_tessellation`. The only differences must be the hunks above, the two licence files and the missing `Cargo.lock`.
