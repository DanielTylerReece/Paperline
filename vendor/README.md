# Vendored crates

Third-party crates Paperline builds from this directory instead of crates.io, each wired in with `[patch.crates-io]` in the root `Cargo.toml`. They are not workspace members (`[workspace] exclude`) and keep their own licences: `scripts/check-spdx.sh` skips `vendor/`, and `vendor/rustfmt.toml` stops rustfmt (and the pre-commit hook's format check) from rewriting them. Every file is byte-identical to the upstream release except the changes listed here.

## lyon_tessellation 1.0.23

| | |
|---|---|
| Upstream | crates.io `lyon_tessellation` 1.0.23, `.crate` sha256 `fd4872650e70dc907dd4f7ebc449d7d657a0d2658e423b2e724970870bbbf75b` (the checksum `Cargo.lock` recorded before vendoring). Packaged from https://github.com/nical/lyon commit `db98d26a1a90076a7a894262dcb51117eef643c8`, `crates/tessellation` (`.cargo_vcs_info.json`) |
| Licence | MIT OR Apache-2.0 (used under MIT). The crate tarball ships no licence files: `LICENSE-MIT` and `LICENSE-APACHE` are the lyon repository root's files at that commit (git blobs `e6d4b179949c58d7a4143d661ccdfecabcebcf54`, `47f4fd0e8982271e9b7662380fae36a1ac007cf1`) |
| Changes | `src/monotone.rs`: the fix below, marked `PAPERLINE PATCH`. Added: the two licence files. Left out: the crate's own `Cargo.lock` (cargo ignores it for a path dependency, and lockfile scanners would report lyon's dev-dependencies). Nothing else differs |
| Why | Task G20. `FillTessellator` can emit overlapping triangles, so a translucent stroke darkens over itself (spec §8.4), and a simple polygon (an erase area) gets a triangle reaching outside it. `AdvancedMonotoneTessellator::vertex` flushes a side's run, `flush_side_impl` resets that side's `reference_point` to the flushed run's last vertex, and the vertex that triggered the flush is pushed without being folded back in. The opposite side's next flush relaxes `conservative_reference_x` to that short value, forgetting a still-pending vertex, so the opposite side batches a convex chain across it. A leftover case of lyon issue #623 (https://github.com/nical/lyon/issues/623, fixed in part by PR #624). Smallest reproduction: `M 10 0 L -9 1 L 1 3 L -9 6 L -4 5 L 5 4 L 1 2 Z` (area 30.5), which 1.0.23 fills as `(0,1,2) (4,2,5) (2,1,3) (3,2,5) (5,3,6)`, area 35.5. |
| Upstream status | No release or `main` commit fixes it (1.0.23 is the newest release; `main` at `2b484f04`, 2026-12-02, has the same `monotone.rs`). No upstream report filed yet |
| Guards | pl-render `ink::outline` tests `lyon_never_batches_a_monotone_chain_across_a_pending_corner`, `lyons_default_fill_of_the_monotone_case_covers_its_area_once`, `lyon_fills_random_monotone_polygons_exactly` and `a_double_reversal_with_discs_at_both_ends_covers_every_cell_once` fail against unpatched 1.0.23 |

**Advisories: check by hand.** With the path patch, `Cargo.lock`'s `lyon_tessellation` entry has no crates.io `source` or `checksum`, so OSV-Scanner (the nightly `osv` job) cannot match it to the crates.io package, and cargo-deny's advisory check may not either. Until this copy is removed, check lyon_tessellation's advisories (RustSec, GitHub advisories for nical/lyon) by hand at each dependency review.

**REMOVAL TRIGGER:** a `lyon_tessellation` release containing an equivalent fix. Then bump the `=` pin in the root `Cargo.toml`, delete the `[patch.crates-io]` entry and `vendor/lyon_tessellation/`, and keep the guard tests: they must pass on the release as published.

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
```

To check the tree against upstream: download the 1.0.23 `.crate`, verify its sha256 above, unpack it, and `diff -ru` it against `vendor/lyon_tessellation`. The only differences must be the hunk above, the two licence files and the missing `Cargo.lock`.
