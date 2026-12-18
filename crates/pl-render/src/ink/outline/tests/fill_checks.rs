// SPDX-License-Identifier: AGPL-3.0-or-later
//! The fill checks of Task G20 (tests only): the cases that pinned lyon_tessellation's defects
//! and pl-render's fixes, the fault oracle ([`fault_counts`]: overlap, holes against the outline's
//! own winding, overreach, with lyon's tolerance band), the random monotone polygons, and the
//! seeded soak. The proptests stay in `outline.rs`, where their persisted seeds are keyed
//! (`proptest-regressions/ink/outline.txt`).

use super::*;

/// G20 (`proptest-regressions/ink/outline.txt`, shrunk): a double reversal whose segments are
/// all shorter than its radius, so every point carries a disc. The start square cap's corner
/// lies inside the disc at point 2, and lyon_tessellation 1.0.23's monotone stage batched that
/// disc's convex chain across it: two overlapping triangles, 10 cells covered twice (fixed by
/// the vendored patch, vendor/README.md).
const G20_STEPS: [(f32, f32); 3] = [
    (1.232_885_7, -1.092_412_8),
    (-3.473_555, 2.079_500_2),
    (3.223_410_1, -3.385_817),
];
const G20_R0: f32 = 4.974_226_5;
const G20_TAPER: f32 = 0.448_874_47;
const G20_TOL: f32 = 0.058_433_805;

#[test]
fn a_double_reversal_with_discs_at_both_ends_covers_every_cell_once() {
    for square in [true, false] {
        let (pts, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
        let reach = reach_bound(&g, G20_R0 + G20_TAPER, G20_TOL);
        let (v, ix, _) = fill_all(g, G20_TOL);
        assert!(!v.is_empty() && ix.iter().all(|&i| usize::from(i) < v.len()));
        let (twice, holes, inside) = coverage_fast(&v, &wide(&ix), &pts, G20_R0, 0.25);
        assert!(
            inside > 1500,
            "square {square}: {inside} cells checked for holes"
        );
        assert_eq!(
            (twice, holes),
            (0, 0),
            "square {square}: a stroke never darkens over itself"
        );
        for vert in &v {
            let d = pts
                .windows(2)
                .map(|w| dist_to_segment(vert.p0, w[0], w[1]))
                .fold(f32::MAX, f32::min);
            assert!(
                d <= reach,
                "square {square}: {:?} at {d} > {reach}",
                vert.p0
            );
        }
    }
}

/// The points of every subpath of `path`, in order (a closed subpath's start once).
pub(super) fn subpath_points(path: &Path) -> Vec<Vec<[f32; 2]>> {
    use lyon_tessellation::path::Event;
    let mut subpaths = Vec::new();
    for e in path.iter() {
        match e {
            Event::Begin { at } => subpaths.push(vec![[at.x, at.y]]),
            Event::Line { to, .. } => subpaths.last_mut().unwrap().push([to.x, to.y]),
            Event::End { .. } => {}
            _ => panic!("outlines are straight lines only"),
        }
    }
    subpaths
}

#[test]
fn no_disc_vertex_lies_within_lyons_snap_radius_of_the_outline() {
    // lyon 1.0.23 moves a crossing within 3.2e-5 of an edge's end onto that end (`is_near`, a
    // squared distance under 1e-9; the vendored copy also within 4·m·`f32::EPSILON` per axis
    // at magnitude m, a few f32 steps). A disc corner on, or µm from, an offset point or a cap
    // corner puts such crossings at a stroke's ends, and the fix-ups there can lead to lyon's
    // `IncorrectActiveEdgeOrder` recovery and holes or double cover (G20 soak).
    for square in [true, false] {
        let (_, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
        let w = prepared(&g, G20_TOL);
        assert_eq!(w.discs, [true; 4], "the premise: a disc at every point");
        let cap = if square { End::Square } else { End::Round };
        let subpaths = subpath_points(&w.outline_path(0, w.kept.len() - 1, cap, cap));
        let (outline, discs) = subpaths.split_first().unwrap();
        assert_eq!(discs.len(), 4);
        let nearest = discs
            .iter()
            .flatten()
            .flat_map(|d| outline.iter().map(|o| (d[0] - o[0]).hypot(d[1] - o[1])))
            .fold(f32::MAX, f32::min);
        assert!(
            nearest > 1e-3,
            "square {square}: a disc vertex {nearest} from the outline"
        );
    }
}

/// The geometry gap the G20 soak found (seed 1): a square-cap walk whose first segment is
/// 0.079 long while its radius grows from 4.78 to 5.36. The fold's cancelled winding reaches
/// past the fold disc at the second point, between its inscribed chords (5.257 out) and its
/// circle (5.36): (4.749, −2.379), 1.96 from the centreline, was left unfilled. Fold discs are
/// circumscribed since ([`fold_disc_radius`]).
#[test]
fn a_fold_disc_covers_the_whole_circle_of_its_point() {
    let seg = |p0, p1, r0, r1| Seg {
        p0,
        p1,
        r0,
        r1,
        rgba: 0x1234_564D,
    };
    let (a, b, c) = (
        [0.0, 0.0],
        [-0.034_642_577, -0.071_387_485],
        [2.947_764_4, -3.163_118_8],
    );
    let segs = vec![
        seg(a, b, 4.7796, 5.360_837_5),
        seg(b, c, 5.360_837_5, 5.942_075),
    ];
    let g = StrokeGeom {
        class: InkClass::Translucent,
        blend: Blend::Multiply,
        cap: Cap::Square,
        grain: 0.5,
        area: false,
        segs,
    };
    let tol = 0.105_962_08;
    let (v, ix, _) = fill_all(g.clone(), tol);
    let gap = [4.749_039_6, -2.379_436_5];
    let hits = ix
        .chunks(3)
        .filter(|t| {
            point_in_triangle(
                gap,
                v[t[0] as usize].p0,
                v[t[1] as usize].p0,
                v[t[2] as usize].p0,
            )
        })
        .count();
    assert_eq!(
        hits, 1,
        "the point between the disc's chords and its circle"
    );
    let reach = reach_bound(&g, 5.942_075, tol);
    assert_eq!(stroke_faults(g, tol, reach), None);
}

/// The regions covered twice by the triangles `ix` over `v`: the intersection of every pair
/// of triangles whose boxes overlap (Sutherland–Hodgman in f64), keeping those of positive
/// area. Triangles sharing an edge or a corner meet in no area.
fn overlaps(v: &[InkVertex], ix: &[u16]) -> Vec<Vec<[f64; 2]>> {
    let tris: Vec<[[f64; 2]; 3]> = ix
        .chunks(3)
        .map(|t| {
            let c = [0, 1, 2].map(|k| v[t[k] as usize].p0.map(f64::from));
            let turn = (c[1][0] - c[0][0]) * (c[2][1] - c[0][1])
                - (c[1][1] - c[0][1]) * (c[2][0] - c[0][0]);
            if turn < 0.0 { [c[0], c[2], c[1]] } else { c }
        })
        .collect();
    let bbox = |t: &[[f64; 2]; 3]| {
        let xs = t.map(|p| p[0]);
        let ys = t.map(|p| p[1]);
        [
            xs.iter().copied().fold(f64::MAX, f64::min),
            ys.iter().copied().fold(f64::MAX, f64::min),
            xs.iter().copied().fold(f64::MIN, f64::max),
            ys.iter().copied().fold(f64::MIN, f64::max),
        ]
    };
    let boxes: Vec<[f64; 4]> = tris.iter().map(bbox).collect();
    let mut out = Vec::new();
    for i in 0..tris.len() {
        for j in i + 1..tris.len() {
            let (a, b) = (boxes[i], boxes[j]);
            if a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1] {
                continue;
            }
            let mut poly = tris[i].to_vec();
            for k in 0..3 {
                let (e0, e1) = (tris[j][k], tris[j][(k + 1) % 3]);
                let side = |p: [f64; 2]| {
                    (e1[0] - e0[0]) * (p[1] - e0[1]) - (e1[1] - e0[1]) * (p[0] - e0[0])
                };
                let mut next = Vec::new();
                for (m, &p) in poly.iter().enumerate() {
                    let q = poly[(m + 1) % poly.len()];
                    let (sp, sq) = (side(p), side(q));
                    if sp >= 0.0 {
                        next.push(p);
                    }
                    if (sp >= 0.0) != (sq >= 0.0) {
                        let t = sp / (sp - sq);
                        next.push([p[0] + t * (q[0] - p[0]), p[1] + t * (q[1] - p[1])]);
                    }
                }
                poly = next;
                if poly.len() < 3 {
                    break;
                }
            }
            if poly.len() >= 3 && polygon_area(&poly) > 1e-9 {
                out.push(poly);
            }
        }
    }
    out
}

/// The area of the simple polygon `poly`.
fn polygon_area(poly: &[[f64; 2]]) -> f64 {
    (0..poly.len())
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        .abs()
        / 2.0
}

/// The distance from `q` to the nearest edge of the closed subpaths `paths`.
fn distance_to_outline(paths: &[Vec<[f32; 2]>], q: [f64; 2]) -> f64 {
    paths
        .iter()
        .flat_map(|poly| (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()])))
        .map(|(a, b)| {
            let (a, b) = (a.map(f64::from), b.map(f64::from));
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l2 = dx * dx + dy * dy;
            let t = if l2 == 0.0 {
                0.0
            } else {
                (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
            };
            (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy)
        })
        .fold(f64::MAX, f64::min)
}

/// A round-cap walk the G20 soak drew (round 2, seed 2): vertex V (−4.157, −5.004) lies 0.0047
/// left of edge E from (−4.189, −5.821) to (−4.148, −4.907). lyon takes a vertex within its
/// snap radius s (half its tolerance, here 0.0695) of an active edge to lie on it (lyon's
/// `fill.rs`, "vertex on an edge"), so its fill follows E.from → V → E.to there and covers part
/// of the sliver between E and that path twice: a cell at (−4.159, −5.121) lies in 3
/// triangles. That is lyon's designed tolerance, not a fault. The bound it implies: what a
/// snap moves lies in the triangle (E.from, V, E.to), within s of E and of area at most
/// |E|·s/2. This test pins that bound (0.0318 here), not the absence of the snap.
#[test]
fn a_vertex_snapped_onto_an_edge_covers_at_most_its_tolerance_sliver_twice() {
    let pts: [[f32; 2]; 16] = [
        [0.0, 0.0],
        [-3.0757883, 0.7390365],
        [0.66653633, -2.1717627],
        [2.382195, -4.6764855],
        [2.377861, -3.9450026],
        [2.6159687, -3.3997228],
        [1.9843388, -7.143625],
        [1.5758085, -4.740266],
        [2.607544, -4.3058915],
        [1.377675, -7.2871594],
        [3.163308, -6.0249496],
        [1.8901927, -3.1771266],
        [4.224125, 0.4815941],
        [6.1308956, -1.1718543],
        [8.074913, -4.4559374],
        [11.075254, -6.714879],
    ];
    let radii: [f32; 16] = [
        4.9327917, 5.0499024, 5.1670127, 5.2841234, 5.401234, 5.5183444, 5.635455, 5.752566,
        5.869676, 5.986787, 6.1038976, 6.2210083, 6.3381186, 6.4552293, 6.57234, 6.6894503,
    ];
    let segs = (0..15)
        .map(|i| Seg {
            p0: pts[i],
            p1: pts[i + 1],
            r0: radii[i],
            r1: radii[i + 1],
            rgba: 0x1234_564D,
        })
        .collect();
    let g = StrokeGeom {
        class: InkClass::Translucent,
        blend: Blend::Multiply,
        cap: Cap::Round,
        grain: 0.5,
        area: false,
        segs,
    };
    let tol = 0.139_005_08;
    let snap = f64::from(tol) / 2.0;
    let (v, ix, _) = fill_all(g.clone(), tol);
    let in_triangles = ix
        .chunks(3)
        .filter(|t| {
            point_in_triangle(
                [-4.159_263_6, -5.120_635],
                v[t[0] as usize].p0,
                v[t[1] as usize].p0,
                v[t[2] as usize].p0,
            )
        })
        .count();
    assert_eq!(
        in_triangles, 3,
        "the premise: lyon's snap covers the cell twice"
    );
    let (a, b) = (
        [-4.189_094_5_f64, -5.820_637],
        [-4.147_828_f64, -4.906_727_3],
    );
    let bound = (b[0] - a[0]).hypot(b[1] - a[1]) * snap / 2.0;
    let twice = overlaps(&v, &ix);
    let area: f64 = twice.iter().map(|p| polygon_area(p)).sum();
    assert!(
        area > 0.0 && area <= bound,
        "covered twice: {area} > {bound}"
    );
    // Everything covered twice lies within the snap radius of the outline lyon was given.
    let outline = outline_subpaths(&g, tol).unwrap();
    for p in &twice {
        for &q in p {
            let d = distance_to_outline(&outline, q);
            assert!(d <= snap + 1e-4, "{q:?} is {d} from the outline");
        }
    }
    let reach = reach_bound(&g, radii[15], tol);
    assert_eq!(stroke_faults(g, tol, reach), None);
}

/// A segment as the soak prints it: start, end, their radii and the start's colour.
type RawSeg = ([f32; 2], [f32; 2], f32, f32, u32);

/// A translucent stroke from raw segments.
fn raw_stroke(cap: Cap, raw: &[RawSeg]) -> StrokeGeom {
    StrokeGeom {
        class: InkClass::Translucent,
        blend: Blend::Multiply,
        cap,
        grain: 0.0,
        area: false,
        segs: raw
            .iter()
            .map(|&(p0, p1, r0, r1, rgba)| Seg {
                p0,
                p1,
                r0,
                r1,
                rgba,
            })
            .collect(),
    }
}

/// The faults ([`stroke_faults`], with the [`reach_bound`] at its largest radius) of the fill
/// of `g` at `tol` made by lyon's vertical sweep alone (the refill off), and as the product
/// makes it (vertical, refilled horizontally if lyon recovered), each with the sweeps' counts.
fn faults_both_ways(g: &StrokeGeom, tol: f32) -> [(Option<String>, sweeps::Counts); 2] {
    let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
    let reach = reach_bound(g, r_max, tol);
    let alone = Limits {
        refill: false,
        ..Limits::DEFAULT
    };
    [alone, Limits::DEFAULT].map(|limits| {
        sweeps::take();
        let faults = stroke_faults_with(g.clone(), tol, reach, limits);
        (faults, sweeps::take())
    })
}

/// A pencil stroke the G20 soak drew (round 2, seed 1) at (336.6, 1772.8): a crossing rounds
/// onto an edge end's f32 row 2 steps past it, too far for lyon 1.0.23's fixed snap radius at
/// this scale, so lyon extends the edge instead; a second edge ending there then breaks the
/// active edge order, and lyon's recovery drops the last span instead of the vanished one: 10
/// cells twice and a 5.9 units² hole (G20 round 4). The vendored lyon's scale-aware `is_near`
/// snaps that crossing, so the vertical fill no longer recovers: the test pins `is_near`, and
/// fails without it. The refill's trigger is pinned by
/// [`a_fill_lyon_recovered_in_is_made_again_with_the_horizontal_sweep`].
fn page_scale_pencil() -> (StrokeGeom, f32) {
    let g = raw_stroke(
        Cap::Round,
        &[
            (
                [336.58212, 1772.775],
                [341.53778, 1769.182],
                1.98254,
                0.25,
                305419888,
            ),
            (
                [341.53778, 1769.182],
                [341.55014, 1769.7902],
                0.25,
                3.047926,
                305419776,
            ),
            (
                [341.55014, 1769.7902],
                [340.73383, 1768.9392],
                3.047926,
                0.8570251,
                305419790,
            ),
            (
                [340.73383, 1768.9392],
                [335.15152, 1765.9141],
                0.8570251,
                1.21282,
                305419806,
            ),
            (
                [335.15152, 1765.9141],
                [335.27155, 1770.0735],
                1.21282,
                1.408567,
                305419896,
            ),
            (
                [335.27155, 1770.0735],
                [339.30362, 1767.2681],
                1.408567,
                3.1115472,
                305419933,
            ),
            (
                [339.30362, 1767.2681],
                [339.71423, 1764.3475],
                3.1115472,
                0.81472415,
                305419879,
            ),
            (
                [339.71423, 1764.3475],
                [345.78497, 1765.528],
                0.81472415,
                2.5353737,
                305419857,
            ),
            (
                [345.78497, 1765.528],
                [340.0351, 1760.6978],
                2.5353737,
                1.3898364,
                305419783,
            ),
            (
                [340.0351, 1760.6978],
                [342.54898, 1766.7417],
                1.3898364,
                4.277206,
                305419902,
            ),
            (
                [342.54898, 1766.7417],
                [342.48206, 1771.3275],
                4.277206,
                0.35268936,
                305419928,
            ),
            (
                [342.48206, 1771.3275],
                [336.2387, 1777.5504],
                0.35268936,
                4.277206,
                305419840,
            ),
            (
                [336.2387, 1777.5504],
                [330.18417, 1776.7892],
                4.277206,
                4.277206,
                305419893,
            ),
            (
                [330.18417, 1776.7892],
                [323.26065, 1775.5302],
                4.277206,
                3.2646942,
                305419953,
            ),
        ],
    );
    (g, 0.015_219_092)
}

#[test]
fn a_pencil_crossing_two_f32_steps_past_an_edge_end_at_page_scale_fills_without_a_recovery() {
    let (g, tol) = page_scale_pencil();
    let [(alone, n), (kept, m)] = faults_both_ways(&g, tol);
    assert_eq!((n.vertical, n.vertical_recovered), (1, 0), "{n:?}");
    assert_eq!(alone, None);
    assert_eq!((m.horizontal, kept), (0, None), "{m:?}");
}

/// A paintbrush stroke the G20 soak drew (round 2, seed 2) at (−507.5, 1123.0): the same
/// recovery in lyon 1.0.23 after a crossing 1 f32 step past an edge end (1 cell twice and a 7.1
/// units² hole), which the scale-aware `is_near` snaps: pinned like [`page_scale_pencil`].
#[test]
fn a_paintbrush_crossing_one_f32_step_past_an_edge_end_at_page_scale_fills_without_a_recovery() {
    let g = raw_stroke(
        Cap::Round,
        &[
            (
                [-507.50684, 1122.9706],
                [-507.8006, 1123.9886],
                7.174317,
                3.2449818,
                2375921407,
            ),
            (
                [-507.8006, 1123.9886],
                [-508.52368, 1121.9238],
                3.2449818,
                9.932952,
                4294967295,
            ),
            (
                [-508.52368, 1121.9238],
                [-508.3718, 1122.4332],
                9.932952,
                3.2002478,
                1197636863,
            ),
            (
                [-508.3718, 1122.4332],
                [-509.11874, 1124.0437],
                3.2002478,
                0.640077,
                305420031,
            ),
            (
                [-509.11874, 1124.0437],
                [-509.94083, 1125.695],
                0.640077,
                5.7959356,
                305420031,
            ),
            (
                [-509.94083, 1125.695],
                [-509.83902, 1125.5282],
                5.7959356,
                2.4345725,
                305420031,
            ),
            (
                [-509.83902, 1125.5282],
                [-509.3453, 1123.4619],
                2.4345725,
                0.6625476,
                4294967295,
            ),
            (
                [-509.3453, 1123.4619],
                [-508.19086, 1122.6815],
                0.6625476,
                0.7994461,
                2965161983,
            ),
            (
                [-508.19086, 1122.6815],
                [-506.8904, 1122.0903],
                0.7994461,
                5.3253736,
                1147108095,
            ),
            (
                [-506.8904, 1122.0903],
                [-507.07837, 1122.3036],
                5.3253736,
                4.9707413,
                557933055,
            ),
            (
                [-507.07837, 1122.3036],
                [-508.99548, 1122.8171],
                4.9707413,
                5.2848883,
                524247039,
            ),
            (
                [-508.99548, 1122.8171],
                [-506.89362, 1123.1243],
                5.2848883,
                8.020104,
                4294967295,
            ),
            (
                [-506.89362, 1123.1243],
                [-506.22473, 1124.0365],
                8.020104,
                0.34575844,
                305420031,
            ),
            (
                [-506.22473, 1124.0365],
                [-506.6575, 1123.5459],
                0.34575844,
                6.499924,
                1820432127,
            ),
            (
                [-506.6575, 1123.5459],
                [-505.19208, 1125.5785],
                6.499924,
                9.228146,
                305420031,
            ),
            (
                [-505.19208, 1125.5785],
                [-503.6868, 1127.6312],
                9.228146,
                2.5295448,
                3857313023,
            ),
            (
                [-503.6868, 1127.6312],
                [-505.6439, 1129.8126],
                2.5295448,
                3.5942824,
                4294967295,
            ),
            (
                [-505.6439, 1129.8126],
                [-503.68307, 1129.3921],
                3.5942824,
                2.440852,
                305420031,
            ),
        ],
    );
    let [(alone, n), (kept, m)] = faults_both_ways(&g, 0.010_314_355);
    assert_eq!((n.vertical, n.vertical_recovered), (1, 0), "{n:?}");
    assert_eq!(alone, None);
    assert_eq!((m.horizontal, kept), (0, None), "{m:?}");
}

/// A paintbrush stroke the G20 soak drew (seed 1 at 100,000 cases, round 6) at (−697.6,
/// 1199.8), and its tolerance: five points that turn back on themselves while the radius jumps
/// from 4.6 to 10.1 and back. lyon's vertical sweep still recovers on it with the scale-aware
/// `is_near` (an active edge found out of order), and that fill covers 14 cells twice and leaves
/// 14 cells of the outline out; the horizontal sweep fills it with no recovery and no fault. That
/// is true of the vendored lyon: another release may need another stroke (vendor/README.md).
fn recovering_paintbrush() -> (StrokeGeom, f32) {
    let g = raw_stroke(
        Cap::Round,
        &[
            (
                [-698.4855, 1198.8372],
                [-697.57825, 1200.0009],
                3.5107703,
                4.6260223,
                2056102143,
            ),
            (
                [-697.57825, 1200.0009],
                [-696.71625, 1199.8198],
                4.6260223,
                10.113971,
                3806784255,
            ),
            (
                [-696.71625, 1199.8198],
                [-697.41656, 1199.8197],
                10.113971,
                4.578614,
                2662120191,
            ),
            (
                [-697.41656, 1199.8197],
                [-698.40405, 1199.3365],
                4.578614,
                5.8062983,
                4294967295,
            ),
        ],
    );
    (g, 0.024_650_767)
}

/// This pins the refill's trigger on [`recovering_paintbrush`]: with the refill off,
/// `recoveries()` lost or `exact()` wrong, the faulty vertical fill is kept and the test fails.
#[test]
fn a_fill_lyon_recovered_in_is_made_again_with_the_horizontal_sweep() {
    let (g, tol) = recovering_paintbrush();
    let [(alone, n), (kept, m)] = faults_both_ways(&g, tol);
    assert_eq!(
        (n.vertical, n.vertical_recovered),
        (1, 1),
        "the premise: lyon recovers in the vertical sweep"
    );
    assert!(alone.is_some(), "the premise: the vertical fill has faults");
    assert_eq!(
        (
            m.vertical_recovered,
            m.horizontal,
            m.horizontal_recovered,
            m.horizontal_incomplete
        ),
        (1, 1, 0, 0),
        "{m:?}"
    );
    assert_eq!(kept, None, "the refilled stroke");
}

/// The strokes the forced-refill tests fill, with their tolerances and reach bounds: the G20
/// double reversal with both caps, near the origin, and [`page_scale_pencil`].
fn refill_cases() -> Vec<(StrokeGeom, f32, f32)> {
    let mut cases: Vec<_> = [true, false]
        .into_iter()
        .map(|square| {
            let (_, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, square);
            let reach = reach_bound(&g, G20_R0 + G20_TAPER, G20_TOL);
            (g, G20_TOL, reach)
        })
        .collect();
    let (g, tol) = page_scale_pencil();
    let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
    let reach = reach_bound(&g, r_max, tol);
    cases.push((g, tol, reach));
    cases
}

/// A unit check of the refill path, not of its trigger: [`sweeps::Force::Refill`] bypasses
/// the trigger and makes every fill again with the horizontal sweep although lyon did not
/// recover (the trigger is pinned by
/// [`a_fill_lyon_recovered_in_is_made_again_with_the_horizontal_sweep`]). The horizontal fill
/// of the same path is a valid mesh with no fault and no recovery.
#[test]
fn the_horizontal_refill_forced_past_its_trigger_fills_without_a_fault() {
    for (g, tol, reach) in refill_cases() {
        let _forced = sweeps::force(sweeps::Force::Refill);
        sweeps::take();
        assert_eq!(stroke_faults(g, tol, reach), None, "tol {tol}");
        let n = sweeps::take();
        assert!(n.vertical >= 1 && n.horizontal == n.vertical, "{n:?}");
        assert_eq!(
            (n.horizontal_recovered, n.horizontal_incomplete),
            (0, 0),
            "{n:?}"
        );
    }
}

/// A refill that does not complete keeps the vertical fill (Minor 1 of the G20 review): with
/// [`sweeps::Force::FailedRefill`] every horizontal refill is taken as failed, and the mesh is
/// exactly the one the vertical sweep alone makes, with nothing left out and the budget not
/// marked truncated.
#[test]
fn a_refill_that_does_not_complete_keeps_the_vertical_fill() {
    let mesh = |g: &StrokeGeom, tol: f32, limits: Limits| {
        let run = fill_with(Run::pending(g.class, g.blend, vec![g.clone()]), tol, limits);
        assert!(run.overflow.is_empty(), "only small strokes here");
        assert!(
            !truncated(&run.budget),
            "tol {tol}: the budget was marked truncated"
        );
        (run.vertices, run.indices)
    };
    let alone = Limits {
        refill: false,
        ..Limits::DEFAULT
    };
    for (g, tol, _) in refill_cases() {
        let expected = mesh(&g, tol, alone);
        assert!(!expected.1.is_empty());
        let _forced = sweeps::force(sweeps::Force::FailedRefill);
        sweeps::take();
        let kept = mesh(&g, tol, Limits::DEFAULT);
        let n = sweeps::take();
        assert!(
            n.vertical >= 1 && n.horizontal == n.vertical && n.horizontal_incomplete == n.vertical,
            "{n:?}"
        );
        assert!(
            kept == expected,
            "tol {tol}: the kept fill is not the vertical one"
        );
    }
}

/// The events of the test's own thread as `LEVEL field=value …` lines (pl-render has no
/// tracing-subscriber; the same minimal subscriber as template_draw's tests).
#[derive(Clone, Default)]
struct Logs(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        use std::fmt::Write as _;
        let mut line = event.metadata().level().to_string();
        event.record(
            &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                let _ = write!(line, " {}={value:?}", field.name());
            },
        );
        self.0.lock().unwrap().push(line);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Strokes filled on a budget of their own ([`fill_on`]): their meshes, whether the budget was
/// marked truncated, what the sweeps counted and what was logged.
struct Filled {
    meshes: Vec<(Vec<InkVertex>, Vec<u16>)>,
    truncated: bool,
    counts: sweeps::Counts,
    logs: Vec<String>,
}

/// Fills `strokes` at `tol` on a budget of `bytes` that already holds their segment lists, as
/// queued strokes' does, with `force`. Once the meshes are released, the budget must have back
/// exactly what it gave, whatever became of the fills.
fn fill_on(
    strokes: &[StrokeGeom],
    tol: f32,
    bytes: u64,
    limits: Limits,
    force: sweeps::Force,
) -> Filled {
    let budget = Some(crate::ink::builder::InkBudget::new(bytes));
    let mut run = Run::new(strokes[0].class, strokes[0].blend, &budget);
    run.pending = strokes.to_vec();
    assert!(run.pending.iter().all(|g| charge(&budget, queued_bytes(g))));
    let logs = Logs::default();
    sweeps::take();
    let mut run = {
        let _forced = sweeps::force(force);
        let _capture = tracing::subscriber::set_default(logs.clone());
        fill_with(run, tol, limits)
    };
    let runs: Vec<Run> = std::mem::take(&mut run.overflow);
    let runs: Vec<Run> = std::iter::once(run).chain(runs).collect();
    let filled = Filled {
        meshes: runs
            .iter()
            .map(|r| (r.vertices.clone(), r.indices.clone()))
            .collect(),
        truncated: truncated(&budget),
        counts: sweeps::take(),
        logs: std::mem::take(&mut *logs.0.lock().unwrap()),
    };
    for run in runs {
        release(&budget, run.vertices);
        release(&budget, run.indices);
    }
    let what = format!("{force:?} on {bytes} bytes");
    assert!(
        charge(&budget, bytes),
        "{what}: a charge was not given back"
    );
    assert!(
        !charge(&budget, 1),
        "{what}: more was given back than taken"
    );
    filled
}

/// The log line of a stroke with one kept fill that lyon recovered in.
const KEPT: &str = "DEBUG message=fill kept although lyon recovered in it fills=1 area=false";

/// [`Limits::DEFAULT`] without the refill: the vertical fill alone.
const ALONE: Limits = Limits {
    refill: false,
    ..Limits::DEFAULT
};

/// A refill stopped halfway keeps the vertical fill too (G20b): the budget refuses the refill more
/// vertices after granting some, or the refill panics after such a grant. The mesh is exactly the
/// one the vertical sweep alone makes, the budget is not marked truncated and gets every byte back,
/// and a fill kept although lyon recovered in it is logged once. A panic has its own warning, which
/// says that the stroke is drawn.
#[test]
fn a_refill_refused_or_panicking_halfway_keeps_the_vertical_fill() {
    const PANICKED: &str = "WARN message=outline tessellation panicked in a refill; the stroke is \
                            drawn with its first fill";
    /// Room for these strokes and the refill's first growths, not for it to double for long.
    const BUDGET: u64 = 1 << 20;
    let mut recoveries = 0;
    let forced = refill_cases().into_iter().map(|(g, tol, _)| (g, tol));
    for (g, tol) in forced.chain([recovering_paintbrush()]) {
        let g = [g];
        let first = fill_on(&g, tol, BUDGET, ALONE, sweeps::Force::Off);
        assert!(!first.meshes[0].1.is_empty() && !first.truncated);
        for fault in [sweeps::Force::RefusedRefill, sweeps::Force::PanickedRefill] {
            let panics = u64::from(fault == sweeps::Force::PanickedRefill);
            let kept = fill_on(&g, tol, BUDGET, Limits::DEFAULT, fault);
            let n = kept.counts;
            let what = format!("{fault:?}, tol {tol}, {n:?}");
            assert_eq!(
                (
                    n.vertical,
                    n.horizontal,
                    n.horizontal_incomplete,
                    n.horizontal_refused,
                    n.horizontal_panicked
                ),
                (1, 1, 1, 1 - panics, panics),
                "{what}"
            );
            assert!(
                kept.meshes == first.meshes,
                "{what}: the kept fill is not the vertical one"
            );
            assert!(!kept.truncated, "{what}: marked truncated");
            recoveries += n.vertical_recovered;
            let mut expected = Vec::new();
            expected.extend((panics > 0).then_some(PANICKED));
            expected.extend((n.vertical_recovered > 0).then_some(KEPT));
            assert_eq!(kept.logs, expected, "{what}");
        }
    }
    assert!(recoveries > 0, "the premise: a kept fill lyon recovered in");
}

/// What [`draws_whatever_becomes_of_the_refill`] saw: the budgets that hold the vertical fills
/// alone, and of those, per fault, the ones that lost a stroke.
#[derive(Debug, Default)]
struct Budgets {
    fits: u64,
    lost: Vec<u64>,
    refused: u64,
    panicked: u64,
    dropped: u64,
}

/// Fills `strokes` (lyon recovers in the last one only) on every budget of `kib`, with the
/// vertical sweep alone and, where that fits, with each of `faults`. A budget is lost when the
/// ink is marked truncated or the meshes are neither the vertical fill's nor, for a refill that
/// completed and was copied, the horizontal one's. A kept fill that recovered must be logged once.
fn draws_whatever_becomes_of_the_refill(
    strokes: &[StrokeGeom],
    tol: f32,
    mesh_vertices: usize,
    kib: std::ops::Range<u64>,
    faults: &[sweeps::Force],
) -> Budgets {
    let limits = |refill| Limits {
        mesh_vertices,
        refill,
        ..Limits::DEFAULT
    };
    let ample = 1 << 24;
    let down = fill_on(strokes, tol, ample, limits(false), sweeps::Force::Off).meshes;
    let across = fill_on(
        strokes,
        tol,
        ample,
        limits(true),
        sweeps::Force::GrownRefill,
    )
    .meshes;
    assert!(
        !down[0].1.is_empty() && down != across,
        "the premise: the sweeps make different meshes"
    );
    let mut seen = Budgets {
        lost: vec![0; faults.len()],
        ..Budgets::default()
    };
    for bytes in kib.map(|k| k << 10) {
        let first = fill_on(strokes, tol, bytes, limits(false), sweeps::Force::Off);
        if first.truncated {
            continue;
        }
        assert!(first.meshes == down, "{bytes} bytes");
        seen.fits += 1;
        for (&fault, lost) in faults.iter().zip(&mut seen.lost) {
            let kept = fill_on(strokes, tol, bytes, limits(true), fault);
            let n = kept.counts;
            seen.refused += n.horizontal_refused;
            seen.panicked += n.horizontal_panicked;
            seen.dropped += n.horizontal_dropped;
            let copied = n.horizontal_incomplete + n.horizontal_dropped == 0;
            if kept.truncated || kept.meshes != *(if copied { &across } else { &down }) {
                *lost += 1;
                continue;
            }
            let logged = kept.logs.iter().filter(|l| *l == KEPT).count();
            assert_eq!(logged, usize::from(!copied), "{bytes} bytes, {fault:?}");
        }
    }
    seen
}

/// No refill costs its stroke the budget (G20b rounds 2 and 3): on every budget that holds the
/// stroke filled by the vertical sweep alone, in steps of 1 KiB up to about 2 MiB, the stroke is
/// drawn and nothing is marked truncated, when its refill is refused, panics or completes after
/// the budget granted it more. Before, what the refill was granted stayed charged while the kept
/// fill was copied into the mesh, and 75, 11 and 11 of these budgets then refused the copy.
#[test]
fn every_budget_that_holds_the_vertical_fill_draws_the_stroke_whatever_becomes_of_its_refill() {
    let (g, tol) = recovering_paintbrush();
    let faults = [
        sweeps::Force::RefusedRefill,
        sweeps::Force::PanickedRefill,
        sweeps::Force::GrownRefill,
    ];
    let seen = draws_whatever_becomes_of_the_refill(&[g], tol, MAX_MESH_VERTICES, 1..2000, &faults);
    assert_eq!(seen.lost, [0, 0, 0], "{seen:?}");
    assert!(
        seen.fits > 1000 && seen.refused > 1000 && seen.panicked > 1000 && seen.dropped > 0,
        "the premise: every fault struck: {seen:?}"
    );
}

/// What a refill that completed and was copied grew is given back at once, so it never costs the
/// strokes after it (G20b round 4): on every budget, in steps of 1 KiB from 64 KiB to about 3 MiB,
/// that holds the stroke lyon recovers in and a second one filled by the vertical sweep alone, both
/// are drawn and nothing is marked truncated when the first one's refill completes holding more than
/// its vertical fill did. Before, that memory stayed charged until the fill call ended: 160 of the
/// 2,548 budgets for a square wave after it, and 11 of the 2,748 for the same stroke again, then
/// left the second stroke out.
#[test]
fn a_copied_refill_gives_back_what_it_grew_before_the_next_stroke() {
    let (g, tol) = recovering_paintbrush();
    let wave = chain(&square_wave(12), 3.0, Cap::Round);
    for (after, fits) in [(wave, 2548), (g.clone(), 2748)] {
        let strokes = [g.clone(), after];
        let down = fill_on(&strokes, tol, 1 << 24, ALONE, sweeps::Force::Off).meshes;
        let (mut fit, mut lost, mut copied) = (0, 0, 0);
        for bytes in (64..3000).map(|kib| kib << 10) {
            let first = fill_on(&strokes, tol, bytes, ALONE, sweeps::Force::Off);
            if first.truncated {
                continue;
            }
            assert!(first.meshes == down, "{bytes} bytes");
            fit += 1;
            let kept = fill_on(
                &strokes,
                tol,
                bytes,
                Limits::DEFAULT,
                sweeps::Force::GrownRefill,
            );
            let n = kept.counts;
            copied += u64::from(n.horizontal > n.horizontal_incomplete + n.horizontal_dropped);
            lost += u64::from(kept.truncated);
        }
        assert_eq!(fit, fits, "the premise: budgets that hold both strokes");
        assert!(copied > 1000, "the premise: {copied} refills copied");
        assert_eq!(
            lost,
            0,
            "of {fit} budgets, second stroke {} points",
            strokes[1].segs.len() + 1
        );
    }
}

/// The same where the copy has more to undo: the stroke follows another in the same mesh, opens a
/// mesh of its own after it, or is cut into several.
#[test]
fn a_refill_whose_copy_is_refused_leaves_no_trace_in_the_meshes() {
    let (g, tol) = recovering_paintbrush();
    let plain = chain(&[[0.0, 0.0], [10.0, 0.0]], 4.0, Cap::Square);
    let strokes = [plain, g];
    let grown = [sweeps::Force::GrownRefill];
    for (mesh_vertices, meshes) in [(MAX_MESH_VERTICES, 1), (260, 2), (64, 5)] {
        let limits = Limits {
            mesh_vertices,
            ..ALONE
        };
        let made = fill_on(&strokes, tol, 1 << 24, limits, sweeps::Force::Off).meshes;
        assert!(made.len() >= meshes, "the premise: {} meshes", made.len());
        let seen =
            draws_whatever_becomes_of_the_refill(&strokes, tol, mesh_vertices, 200..600, &grown);
        assert_eq!(seen.lost, [0], "{mesh_vertices} vertices a mesh: {seen:?}");
        assert!(
            seen.dropped > 0,
            "{mesh_vertices} vertices a mesh: {seen:?}"
        );
    }
}

/// Going back to the vertical fill gives back what the refill's id map took as well (the map of a
/// fill cut into several meshes, charged before the copy): the map is charged and allocated for the
/// vertical fill's vertices, two fewer here.
#[test]
fn the_id_map_of_a_refill_whose_copy_is_refused_is_given_back() {
    let (g, tol) = recovering_paintbrush();
    let ample = 1 << 20;
    let budget = Some(crate::ink::builder::InkBudget::new(ample));
    let mut w = try_prepared(&g, tol).unwrap();
    let path = w.outline_path(0, w.kept.len() - 1, End::Round, End::Round);
    w.budget = budget.clone();
    w.sink.budget = budget.clone();
    let mut out = Out {
        head: Run::new(g.class, g.blend, &budget),
        tail: Vec::new(),
        limit: 64,
    };
    let _forced = sweeps::force(sweeps::Force::GrownRefill);
    sweeps::take();
    assert_eq!(w.tessellate(&path, CORNER_FILL, 0), Outcome::Done);
    let across = w.sink.vertices.len();
    // Room for the map of the refill and for little of its mesh.
    let map = across as u64 * REMAP_BYTES_PER_VERTEX;
    assert!(charge(&budget, ample - w.sink.held - map - 100));
    assert!(w.emit(&path, CORNER_FILL, 0, &mut out));
    assert_eq!(sweeps::take().horizontal_dropped, 1, "the premise");
    let down = w.sink.vertices.len();
    assert!(down < across, "the premise: {down} and {across} vertices");
    assert_eq!(w.held_remap, down as u64 * REMAP_BYTES_PER_VERTEX);
    assert_eq!(w.remap.capacity(), down);
    assert!(!truncated(&budget) && out.tail.len() >= 4);
}

/// A refill whose copy the budget accepts gives back at once what it grew: the sink holds what it
/// held before the refill, and the id map its copy charged is freed.
#[test]
fn a_copied_refill_holds_no_more_than_before_it() {
    let (g, tol) = recovering_paintbrush();
    let budget = Some(crate::ink::builder::InkBudget::new(1 << 20));
    let mut w = try_prepared(&g, tol).unwrap();
    let path = w.outline_path(0, w.kept.len() - 1, End::Round, End::Round);
    w.budget = budget.clone();
    w.sink.budget = budget.clone();
    let mut out = Out {
        head: Run::new(g.class, g.blend, &budget),
        tail: Vec::new(),
        limit: 64,
    };
    let _forced = sweeps::force(sweeps::Force::GrownRefill);
    assert_eq!(w.tessellate(&path, CORNER_FILL, 0), Outcome::Done);
    let before = w.refilled.unwrap();
    assert!(
        w.sink.size().held > before.held,
        "the premise: the refill grew"
    );
    assert!(w.emit(&path, CORNER_FILL, 0, &mut out));
    assert!(
        out.tail.len() >= 4 && !truncated(&budget),
        "the premise: copied, cut"
    );
    assert_eq!(w.sink.size(), before);
    assert_eq!((w.held_remap, w.remap.capacity()), (0, 0));
}

/// A fill the budget refuses, at whatever growth, leaves the runs as they were: their number, lists,
/// capacities, box and charges, and the ink is not marked truncated (that is the caller's to do).
/// For a fill added to the current mesh, one that opens a mesh, and one cut into several.
#[test]
fn a_fill_the_budget_refuses_leaves_the_runs_as_they_were() {
    let before = sink(5, &[0, 1, 2, 2, 3, 4]);
    let triangles: Vec<u32> = (0..38).flat_map(|i| [i, i + 1, i + 2]).collect();
    let fill = sink(40, &triangles);
    for (limit, meshes) in [(60, 1), (42, 2), (16, 3)] {
        let (mut refused, mut accepted) = (0, 0);
        for bytes in (0..4000).step_by(2) {
            let ample = 1 << 20;
            let budget = Some(crate::ink::builder::InkBudget::new(ample));
            let mut out = Out {
                head: Run::new(InkClass::Translucent, Blend::Multiply, &budget),
                tail: Vec::new(),
                limit,
            };
            let mut remap = Vec::new();
            assert!(out.append(&before, &mut remap));
            let state = |out: &Out| {
                let r = &out.head;
                let room = (r.vertices.capacity(), r.indices.capacity());
                let mesh = (r.vertices.clone(), r.indices.clone());
                (out.tail.len(), room, mesh, r.bbox)
            };
            let was = state(&out);
            let held = was.1.0 * std::mem::size_of::<InkVertex>() + was.1.1 * 2;
            // Leave exactly `bytes` in the budget.
            assert!(charge(&budget, ample - held as u64 - bytes));
            if out.append(&fill, &mut remap) {
                assert!(out.tail.len() + 1 >= meshes, "{limit}: the premise");
                accepted += 1;
            } else {
                assert!(state(&out) == was, "{limit} vertices a mesh, {bytes} bytes");
                assert!(!truncated(&budget));
                assert!(charge(&budget, bytes), "{limit}, {bytes}: not given back");
                assert!(!charge(&budget, 1), "{limit}, {bytes}: given back twice");
                refused += 1;
            }
        }
        assert!(refused > 100 && accepted > 100, "{refused}, {accepted}");
    }
}

/// A sink cut back holds what it held before, list by list and byte by byte, and the budget gets the
/// rest; one that has not grown keeps its lists.
#[test]
fn a_sink_cut_back_holds_what_it_held_before() {
    const BUDGET: u64 = 1 << 22;
    let budget = Some(crate::ink::builder::InkBudget::new(BUDGET));
    let mut s = sink(0, &[]);
    s.budget = budget.clone();
    let vertex = sink(1, &[]).vertices[0];
    let grow = |s: &mut Sink, vertices: usize| {
        while s.vertices.len() < vertices {
            assert!(s.room_for_vertex());
            s.vertices.push(vertex);
            s.add_triangle(VertexId(0), VertexId(0), VertexId(0));
        }
        assert_eq!(s.refused, None);
    };
    grow(&mut s, 1500);
    let before = s.size();
    grow(&mut s, 5000);
    let grown = s.size();
    assert!(
        grown.vertices > before.vertices
            && grown.indices > before.indices
            && grown.held > before.held,
        "the premise: both lists grew ({before:?}, {grown:?})"
    );
    s.back_to(before);
    assert_eq!(s.size(), before);
    assert!(s.vertices.is_empty() && s.indices.is_empty());
    let left = BUDGET - before.held;
    assert!(charge(&budget, left) && !charge(&budget, 1));
    refund(&budget, left);
    let lists = (s.vertices.as_ptr(), s.indices.as_ptr());
    s.back_to(before);
    assert_eq!((s.vertices.as_ptr(), s.indices.as_ptr()), lists);
    assert_eq!(s.size(), before);
}

/// A panic in the first fill leaves no fill to keep: the stroke is not drawn, the warning says so
/// (not what a refill's says), and the budget gets everything back ([`fill_on`]).
#[test]
fn a_fill_that_panics_is_not_drawn_and_says_so() {
    let (g, tol) = recovering_paintbrush();
    let panics = sweeps::Force::PanickedFill;
    let lost = fill_on(&[g], tol, 1 << 20, Limits::DEFAULT, panics);
    assert!(lost.meshes == [(Vec::new(), Vec::new())] && !lost.truncated);
    assert_eq!((lost.counts.vertical, lost.counts.horizontal), (0, 0));
    let warned = lost.logs.iter().filter(|l| l.starts_with("WARN"));
    let warned: Vec<_> = warned.collect();
    assert_eq!(
        warned,
        ["WARN message=outline tessellation panicked; the stroke is not drawn"]
    );
}

#[test]
fn a_charge_the_refill_is_refused_leaves_the_ink_untruncated() {
    let budget = Some(crate::ink::builder::InkBudget::new(0));
    let mut s = sink(0, &[]);
    s.budget = budget.clone();
    s.quiet = true;
    assert!(!s.take(1) && !truncated(&budget));
    s.quiet = false;
    assert!(!s.take(1) && truncated(&budget));
}

/// A pencil stroke the G20 soak drew (seed 7) around (−85, 1,388): the radius jumps between
/// 7.7 and 0.25 and every segment folds back. Its fold discs started on their normals, so
/// their corners sat µm from offset points; lyon snapped a crossing there, then found an
/// active edge out of order (`IncorrectActiveEdgeOrder`), and its recovery left 3 cells
/// covered twice. Discs now start a quarter step past the normal ([`disc`]).
#[test]
fn a_pencil_stroke_far_from_the_page_origin_covers_every_cell_once() {
    /// A segment: start, end, their radii and the start's colour.
    type Raw = ([f32; 2], [f32; 2], f32, f32, u32);
    let raw: [Raw; 14] = [
        (
            [-86.91967, 1389.5704],
            [-85.859764, 1385.8491],
            6.7673283,
            7.679186,
            305419966,
        ),
        (
            [-85.859764, 1385.8491],
            [-82.8466, 1387.383],
            7.679186,
            7.450006,
            305419975,
        ),
        (
            [-82.8466, 1387.383],
            [-79.783226, 1389.2997],
            7.450006,
            7.6176915,
            305419865,
        ),
        (
            [-79.783226, 1389.2997],
            [-79.09204, 1385.1833],
            7.6176915,
            0.25,
            305419917,
        ),
        (
            [-79.09204, 1385.1833],
            [-81.3751, 1383.6797],
            0.25,
            2.0830836,
            305419776,
        ),
        (
            [-81.3751, 1383.6797],
            [-84.758766, 1380.0591],
            2.0830836,
            2.0951424,
            305419776,
        ),
        (
            [-84.758766, 1380.0591],
            [-87.59971, 1378.9106],
            2.0951424,
            2.2016907,
            305419901,
        ),
        (
            [-87.59971, 1378.9106],
            [-90.35233, 1379.8365],
            2.2016907,
            0.6454572,
            305419776,
        ),
        (
            [-90.35233, 1379.8365],
            [-94.57293, 1380.5305],
            0.6454572,
            2.3665285,
            305419843,
        ),
        (
            [-94.57293, 1380.5305],
            [-98.58147, 1380.1239],
            2.3665285,
            7.2370706,
            305419782,
        ),
        (
            [-98.58147, 1380.1239],
            [-99.39922, 1379.212],
            7.2370706,
            2.5182014,
            305419971,
        ),
        (
            [-99.39922, 1379.212],
            [-96.735435, 1379.6028],
            2.5182014,
            3.6883187,
            305419790,
        ),
        (
            [-96.735435, 1379.6028],
            [-98.26625, 1378.4667],
            3.6883187,
            7.322783,
            305419954,
        ),
        (
            [-98.26625, 1378.4667],
            [-96.63941, 1376.8618],
            7.322783,
            7.679186,
            305419976,
        ),
    ];
    let segs: Vec<Seg> = raw
        .iter()
        .map(|&(p0, p1, r0, r1, rgba)| Seg {
            p0,
            p1,
            r0,
            r1,
            rgba,
        })
        .collect();
    let mut pts: Vec<[f32; 2]> = segs.iter().map(|s| s.p0).collect();
    pts.push(segs[segs.len() - 1].p1);
    let g = StrokeGeom {
        class: InkClass::Translucent,
        blend: Blend::GrainPencil,
        cap: Cap::Round,
        grain: 0.6,
        area: false,
        segs,
    };
    let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
    let reach = reach_bound(&g, r_max, 0.145_833_84);
    assert_eq!(stroke_faults(g, 0.145_833_84, reach), None);
}

/// What is wrong with lyon's fill of the simple polygon `poly` through [`Work::tessellate`] at
/// lyon tolerance `tol`: a count other than `corners − 2` triangles, triangles whose areas do
/// not sum to the polygon's, or a triangle that strictly contains another vertex. `None` when
/// the fill is an exact triangulation.
pub(super) fn polygon_fill_faults(poly: &[[f32; 2]], tol: f32) -> Option<String> {
    let attrs = channels(0x1234_56FF);
    let mut b = Path::builder_with_attributes(4);
    b.begin(point(poly[0][0], poly[0][1]), &attrs);
    for p in &poly[1..] {
        b.line_to(point(p[0], p[1]), &attrs);
    }
    b.end(true);
    let mut w = Work::new(tol, Limits::DEFAULT, None);
    let outcome = w.tessellate(&b.build(), CORNER_FILL, poly.len());
    if outcome != Outcome::Done {
        return Some(format!("{outcome:?}"));
    }
    let wide = |p: [f32; 2]| [f64::from(p[0]), f64::from(p[1])];
    let v: Vec<[f64; 2]> = w.sink.vertices.iter().map(|v| wide(v.p0)).collect();
    let tris: Vec<[usize; 3]> = w
        .sink
        .indices
        .chunks(3)
        .map(|t| [t[0] as usize, t[1] as usize, t[2] as usize])
        .collect();
    let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let polygon = (0..poly.len())
        .map(|i| cross([0.0; 2], wide(poly[i]), wide(poly[(i + 1) % poly.len()])))
        .sum::<f64>()
        .abs()
        / 2.0;
    let covered: f64 = tris
        .iter()
        .map(|t| cross(v[t[0]], v[t[1]], v[t[2]]).abs() / 2.0)
        .sum();
    let mut faults = Vec::new();
    if tris.len() + 2 != poly.len() {
        faults.push(format!(
            "{} triangles for {} corners",
            tris.len(),
            poly.len()
        ));
    }
    if (covered - polygon).abs() > 1e-4 * polygon.max(1.0) {
        faults.push(format!(
            "the triangles cover {covered}, the polygon {polygon}"
        ));
    }
    for t in &tris {
        let [a, b, c] = t.map(|i| v[i]);
        let turn = cross(a, b, c).signum();
        for (j, &q) in v.iter().enumerate() {
            let inside = [(a, b), (b, c), (c, a)]
                .iter()
                .all(|&(e0, e1)| cross(e0, e1, q) * turn > 1e-7);
            if inside && !t.contains(&j) {
                faults.push(format!(
                    "triangle {:?} contains vertex {q:?}",
                    t.map(|i| v[i])
                ));
            }
        }
    }
    (!faults.is_empty()).then(|| faults.join("; "))
}

/// The smallest simple polygon lyon_tessellation 1.0.23 is known to fill wrong (found by the G20
/// investigation's search; y grows downward, lyon's sweep direction). As shipped, its monotone stage batches the
/// right chain (1,2) (5,4) (−4,5) across the pending left corner (1,3): a triangle covering it
/// and reaching outside the polygon. The vendored patch fixes it (vendor/README.md); these two
/// tests fail if the `[patch.crates-io]` entry is dropped before lyon ships an equivalent fix.
const MONOTONE_7: [[f32; 2]; 7] = [
    [10.0, 0.0],
    [-9.0, 1.0],
    [1.0, 3.0],
    [-9.0, 6.0],
    [-4.0, 5.0],
    [5.0, 4.0],
    [1.0, 2.0],
];

#[test]
fn lyon_never_batches_a_monotone_chain_across_a_pending_corner() {
    // Through the outline fill's own call: nonzero, at the default and a fine tolerance.
    for tol in [DEFAULT_TOLERANCE, 1e-3] {
        assert_eq!(
            polygon_fill_faults(&MONOTONE_7, tol),
            None,
            "tolerance {tol}"
        );
    }
}

#[test]
fn lyons_default_fill_of_the_monotone_case_covers_its_area_once() {
    // The same polygon through lyon's public API alone, with its default options (the test G20
    // drafted for an upstream report).
    use lyon_tessellation::VertexBuffers;
    use lyon_tessellation::geometry_builder::simple_builder;
    use lyon_tessellation::math::Point;
    let mut b = Path::builder();
    b.begin(point(MONOTONE_7[0][0], MONOTONE_7[0][1]));
    for p in &MONOTONE_7[1..] {
        b.line_to(point(p[0], p[1]));
    }
    b.end(true);
    let mut buffers: VertexBuffers<Point, u16> = VertexBuffers::new();
    FillTessellator::new()
        .tessellate_path(
            &b.build(),
            &FillOptions::default(),
            &mut simple_builder(&mut buffers),
        )
        .unwrap();
    let v = &buffers.vertices;
    let area: f32 = buffers
        .indices
        .chunks(3)
        .map(|t| {
            let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
            ((b - a).cross(c - a) / 2.0).abs()
        })
        .sum();
    assert!(
        (area - 30.5).abs() < 1e-3,
        "area {area}, triangles {:?} over vertices {:?}",
        buffers.indices,
        v
    );
}

/// splitmix64: the polygon fuzz's own small generator, so one `u64` seed names a polygon.
pub(super) struct SplitMix(pub(super) u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[lo, hi)`.
    fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// Uniform in `lo..hi`.
    fn below(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo)
    }
}

/// A random simple y-monotone polygon, as the G20 investigation's fuzz drew them: 4 to 24
/// corners at distinct y (multiples of 0.001 in 0.001..10), the inner ones on the left or right
/// chain, placed at random, along an arc, or as
/// spikes into the other chain's hull, each at least 0.05 inside the other chain. In path
/// order: the top, the left chain down, the bottom, the right chain up.
pub(super) fn monotone_polygon(rng: &mut SplitMix) -> Vec<[f32; 2]> {
    // x of `chain` (sorted by y, spanning `y`) at height `y`.
    let at = |chain: &[[f32; 2]], y: f64| {
        chain
            .windows(2)
            .find(|w| f64::from(w[0][1]) <= y && y <= f64::from(w[1][1]))
            .map(|w| {
                let ([x0, y0], [x1, y1]) = (w[0].map(f64::from), w[1].map(f64::from));
                if y1 == y0 {
                    x0
                } else {
                    x0 + (x1 - x0) * (y - y0) / (y1 - y0)
                }
            })
            .unwrap()
    };
    loop {
        let n = rng.below(4, 25) as usize;
        let mut ys: Vec<u64> = Vec::with_capacity(n);
        while ys.len() < n {
            let y = rng.below(1, 10_000);
            if !ys.contains(&y) {
                ys.push(y);
            }
        }
        ys.sort_unstable();
        let ys: Vec<f64> = ys.iter().map(|&y| y as f64 / 1000.0).collect();
        let (top, bottom) = (ys[0], ys[n - 1]);
        let style = rng.below(0, 3);
        let first = [rng.uniform(-1.0, 1.0) as f32, top as f32];
        let last = [rng.uniform(-1.0, 1.0) as f32, bottom as f32];
        let (mut left, mut right) = (vec![first], vec![first]);
        for &y in &ys[1..n - 1] {
            let is_left = rng.uniform(0.0, 1.0) < 0.5;
            let x = match style {
                0 => {
                    let t = (y - top) / (bottom - top);
                    let bulge = (std::f64::consts::PI * t).sin() * rng.uniform(1.0, 6.0);
                    if is_left {
                        -bulge
                    } else {
                        bulge * rng.uniform(-0.9, 1.0)
                    }
                }
                1 if is_left => -rng.uniform(0.5, 6.0),
                1 => rng.uniform(-5.0, 6.0),
                _ => rng.uniform(-6.0, 6.0),
            };
            let p = [x as f32, y as f32];
            if is_left { left.push(p) } else { right.push(p) }
        }
        left.push(last);
        right.push(last);
        let inner = |chain: &[[f32; 2]]| chain[1..chain.len() - 1].to_vec();
        let simple = inner(&left)
            .iter()
            .all(|p| at(&right, f64::from(p[1])) - f64::from(p[0]) >= 0.05)
            && inner(&right)
                .iter()
                .all(|p| f64::from(p[0]) - at(&left, f64::from(p[1])) >= 0.05);
        if simple {
            let mut poly = left;
            poly.extend(inner(&right).iter().rev());
            return poly;
        }
    }
}

/// A Work with `g` loaded, simplified and offset, as `stroke` prepares it; `None` when there is
/// nothing to draw or no segment has a direction (a dot).
fn try_prepared(g: &StrokeGeom, tol: f32) -> Option<Work> {
    let mut w = Work::new(tol, Limits::DEFAULT, None);
    if !w.load(g) {
        return None;
    }
    simplify(&w.nodes, w.tol, &mut w.keep, &mut w.stack);
    w.kept = w
        .nodes
        .iter()
        .zip(&w.keep)
        .filter(|(_, k)| **k)
        .map(|(n, _)| *n)
        .collect();
    w.directions().then(|| {
        w.offsets();
        w
    })
}

/// What [`fault_counts`] found in a fill, on a 0.25 grid. lyon's fill may deviate from the
/// path by its tolerance (`FillOptions::tolerance`, "maximum allowed distance to the path"):
/// it takes a vertex within half the tolerance of an edge to lie on it, and two such snaps can
/// chain (seen: 3 cells 1.0-1.2 snap radii from the outline, no recovery). Within that band:
/// - **A cell covered twice within lyon's tolerance of an outline edge is data, not a
///   failure** (controller ruling, G20 round 6). A vertex snapped onto an edge covers the
///   sliver between them twice: lyon's designed snap behaviour, the same as the origin walk's
///   sliver ([`a_vertex_snapped_onto_an_edge_covers_at_most_its_tolerance_sliver_twice`]).
///   The round-5 soak saw it in 1 stroke of 90,000 (that walk, seed 2), none in 240,000
///   polygons.
/// - **An unfilled cell is data only where lyon's snap can empty it** ([`a_snap_can_empty`]):
///   each outline edge a snap moves across a point changes its winding by one, so a cell of
///   winding w is data only if at least |w| edges within the tolerance of it, and within twice
///   the largest snap lyon made in this fill, would each move its winding towards zero (in a
///   fill without a snap no cell is). That holds next to the outline's boundary; next to an
///   edge with fill on both sides only where other edges cross between it and the cell (seen
///   once in 4,500 strokes: a walk at tolerance 0.24, a winding −1 cell 0.026 from crossing
///   edges, no recovery). Any other unfilled cell inside the outline is a failure, however near
///   an edge.
///
/// **Failures:** a cell covered twice farther than the tolerance from every outline edge; a
/// cell inside the outline lyon was given (nonzero winding) left unfilled that no snap can
/// empty, as above; a vertex past the reach bound; an invalid mesh. **Data only:** the cells
/// within the band above; and cells the capsules' union covers but the outline does not (the
/// shape question G37, decided with device captures).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Faults {
    invalid: bool,
    pub(super) twice: usize,
    dropped: usize,
    twice_near_edges: usize,
    dropped_near_edges: usize,
    gaps: usize,
    far: f32,
    /// The largest distance lyon moved a vertex onto an edge in the fill.
    snap: f32,
}

impl Faults {
    fn failed(self, reach: f32) -> bool {
        self.invalid || self.twice > 0 || self.dropped > 0 || self.far > reach
    }

    fn describe(self, reach: f32) -> Option<String> {
        self.failed(reach).then(|| {
            if self.invalid {
                return "invalid mesh".into();
            }
            format!(
                "{} cells twice, {} cells of the outline dropped (no snap of at most {} can), a \
                 vertex {} out (bound {reach}); within lyon's tolerance {} twice and {} \
                 dropped; {} cells of the capsules' union outside the outline",
                self.twice,
                self.dropped,
                self.snap,
                self.far,
                self.twice_near_edges,
                self.dropped_near_edges,
                self.gaps
            )
        })
    }
}

/// What is wrong with the fill of `g` at `tol` ([`Faults`], with `reach` its
/// [`reach_bound`]); `None` when nothing is.
fn stroke_faults(g: StrokeGeom, tol: f32, reach: f32) -> Option<String> {
    stroke_faults_with(g, tol, reach, Limits::DEFAULT)
}

/// [`stroke_faults`] with explicit limits.
fn stroke_faults_with(g: StrokeGeom, tol: f32, reach: f32, limits: Limits) -> Option<String> {
    fault_counts(&g, tol, reach, limits).describe(reach)
}

/// What is wrong with the fill of `g` at `tol` as `limits` make it ([`mesh_faults`]).
pub(super) fn fault_counts(g: &StrokeGeom, tol: f32, reach: f32, limits: Limits) -> Faults {
    sweeps::take_kept_snap();
    let (v, ix, _) = fill_all_with(g.clone(), tol, limits);
    mesh_faults(g, tol, reach, (&v, &ix), sweeps::take_kept_snap())
}

/// The checks on the triangles `ix` over `v` as the fill of `g` at `tol`, in which lyon moved
/// vertices onto edges by at most `snap`, on a 0.25 grid over its centreline's box widened by
/// `reach`: each cell's triangles, its winding in the outline lyon was given, and (for a cell that
/// fails either) its distance to that outline's nearest edge ([`Faults`]).
fn mesh_faults(
    g: &StrokeGeom,
    tol: f32,
    reach: f32,
    (v, ix): (&[InkVertex], &[u16]),
    snap: f32,
) -> Faults {
    let segs: Vec<([f32; 2], [f32; 2], f32, f32)> =
        g.segs.iter().map(|s| (s.p0, s.p1, s.r0, s.r1)).collect();
    let mut pts: Vec<[f32; 2]> = g.segs.iter().map(|s| s.p0).collect();
    if let Some(last) = g.segs.last() {
        pts.push(last.p1);
    }
    let outline = outline_subpaths(g, tol).unwrap_or_default();
    // lyon's tolerance, plus f32 rounding at page scale.
    let near = f64::from(sane_tolerance(tol)) + 2e-4;
    if v.is_empty() || ix.len() % 3 != 0 || ix.iter().any(|&i| usize::from(i) >= v.len()) {
        return Faults {
            invalid: true,
            snap,
            ..Faults::default()
        };
    }
    let tris: Vec<Tri> = ix
        .chunks(3)
        .map(|t| {
            let (a, b, c) = (
                v[t[0] as usize].p0,
                v[t[1] as usize].p0,
                v[t[2] as usize].p0,
            );
            let bb = [
                a[0].min(b[0]).min(c[0]),
                a[1].min(b[1]).min(c[1]),
                a[0].max(b[0]).max(c[0]),
                a[1].max(b[1]).max(c[1]),
            ];
            (a, b, c, bb)
        })
        .collect();
    let edges: Vec<([f64; 2], [f64; 2])> = outline
        .iter()
        .flat_map(|poly| (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()])))
        .map(|(a, b)| (a.map(f64::from), b.map(f64::from)))
        .collect();
    let capsules = |q: [f32; 2]| {
        segs.iter().any(|&(a, b, r0, r1)| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l2 = dx * dx + dy * dy;
            let t = if l2 == 0.0 {
                0.0
            } else {
                (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
            };
            let d = (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy);
            d < r0 + t * (r1 - r0) - 0.75
        })
    };
    let lo = pts
        .iter()
        .fold([f32::MAX; 2], |m, p| [m[0].min(p[0]), m[1].min(p[1])]);
    let hi = pts
        .iter()
        .fold([f32::MIN; 2], |m, p| [m[0].max(p[0]), m[1].max(p[1])]);
    let step = 0.25;
    let mut f = Faults {
        snap,
        ..Faults::default()
    };
    let mut y = lo[1] - reach + step / 2.0;
    while y < hi[1] + reach {
        // The outline's crossings with this row: the winding at x is the sum over crossings
        // right of x (+1 for an edge going up, −1 going down).
        let yf = f64::from(y);
        let mut crossings: Vec<(f64, i32)> = edges
            .iter()
            .filter_map(|&(a, b)| {
                let dir = if a[1] <= yf && yf < b[1] {
                    1
                } else if b[1] <= yf && yf < a[1] {
                    -1
                } else {
                    return None;
                };
                Some((a[0] + (yf - a[1]) * (b[0] - a[0]) / (b[1] - a[1]), dir))
            })
            .collect();
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total: i32 = crossings.iter().map(|c| c.1).sum();
        let (mut next, mut left) = (0, 0);
        let mut x = lo[0] - reach + step / 2.0;
        while x < hi[0] + reach {
            let xf = f64::from(x);
            while next < crossings.len() && crossings[next].0 <= xf {
                left += crossings[next].1;
                next += 1;
            }
            let winding = total - left;
            let hits = tris
                .iter()
                .filter(|(a, b, c, bb)| {
                    x >= bb[0]
                        && x <= bb[2]
                        && y >= bb[1]
                        && y <= bb[3]
                        && point_in_triangle([x, y], *a, *b, *c)
                })
                .count();
            if hits > 1 {
                if distance_to_outline(&outline, [xf, yf]) > near {
                    f.twice += 1;
                } else {
                    f.twice_near_edges += 1;
                }
            } else if hits == 0 && winding != 0 {
                if a_snap_can_empty(&edges, [xf, yf], winding, near, f64::from(snap)) {
                    f.dropped_near_edges += 1;
                } else {
                    f.dropped += 1;
                }
            } else if hits == 0 && capsules([x, y]) {
                f.gaps += 1;
            }
            x += step;
        }
        y += step;
    }
    f.far = v
        .iter()
        .map(|vert| {
            pts.windows(2)
                .map(|w| dist_to_segment(vert.p0, w[0], w[1]))
                .fold(f32::MAX, f32::min)
        })
        .fold(0.0, f32::max);
    f
}

/// Whether lyon's designed snap can leave a point `q` of winding `w` in the polygons `edges`
/// unfilled, in a fill where it moved no vertex onto an edge by more than `snap`. lyon takes a
/// vertex within half its tolerance of an edge to lie on it, which moves that edge (or the
/// vertex's own edges) across the points between them; each edge moved across `q` changes its
/// winding by one: down if `q` lay on the edge's left (the side whose winding is one higher), up
/// if on its right. So `q` can lose its fill only if at least `|w|` edges that a snap moved across
/// it would each move its winding towards zero. Those edges lie within twice `snap` of it (two
/// snaps can chain) and never farther than `near`, lyon's tolerance; with no snap at all, none
/// does. An edge with fill on both sides qualifies only where other edges cross between it and
/// `q`.
fn a_snap_can_empty(
    edges: &[([f64; 2], [f64; 2])],
    q: [f64; 2],
    w: i32,
    near: f64,
    snap: f64,
) -> bool {
    if snap == 0.0 {
        return false;
    }
    let within = near.min(2.0 * snap);
    let toward = edges
        .iter()
        .filter(|&&(a, b)| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l2 = dx * dx + dy * dy;
            let t = if l2 == 0.0 {
                0.0
            } else {
                (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
            };
            let near_q = (q[0] - a[0] - t * dx).hypot(q[1] - a[1] - t * dy) <= within;
            let left = dx * (q[1] - a[1]) - dy * (q[0] - a[0]) > 0.0;
            near_q && left == (w > 0)
        })
        .count();
    toward >= w.unsigned_abs() as usize
}

/// The oracle (and with it the outline proptest) sees a triangle drawn twice deep inside the
/// stroke. Its corners, as every vertex lyon emits, lie on the outline, so the proptest's check
/// before G20b (each corner of each overlap within lyon's tolerance of the outline) passed it.
#[test]
fn a_triangle_drawn_twice_is_a_fault_although_its_corners_lie_on_the_outline() {
    let (_, g) = walk(&G20_STEPS, G20_R0, G20_TAPER, true);
    let reach = reach_bound(&g, G20_R0 + G20_TAPER, G20_TOL);
    sweeps::take_kept_snap();
    let (v, ix, _) = fill_all(g.clone(), G20_TOL);
    let clean = mesh_faults(&g, G20_TOL, reach, (&v, &ix), sweeps::take_kept_snap());
    assert_eq!(clean.describe(reach), None, "the premise: an exact fill");
    let outline = outline_subpaths(&g, G20_TOL).unwrap();
    let corners = |t: &[u16]| [0, 1, 2].map(|k| v[usize::from(t[k])].p0.map(f64::from));
    let depth = |t: &[u16]| {
        let [a, b, c] = corners(t);
        let centre = [0, 1].map(|k| (a[k] + b[k] + c[k]) / 3.0);
        distance_to_outline(&outline, centre)
    };
    let deepest = ix
        .chunks(3)
        .max_by(|a, b| depth(a).total_cmp(&depth(b)))
        .unwrap();
    let mut doubled = ix.clone();
    doubled.extend_from_slice(deepest);
    for q in corners(deepest) {
        let d = distance_to_outline(&outline, q);
        assert!(
            d < 1e-5,
            "the premise: corner {q:?} is {d} from the outline"
        );
    }
    let f = mesh_faults(&g, G20_TOL, reach, (&v, &doubled), clean.snap);
    assert!(f.twice > 0 && f.describe(reach).is_some(), "{f:?}");
    // Nothing else differs from the clean fill.
    assert_eq!(Faults { twice: 0, ..f }, clean);
}

/// An unfilled cell next to an edge is lyon's doing only if lyon moved a vertex that far in this
/// fill: a strip a fill leaves out along the outline's edge is a fault when lyon snapped nothing,
/// or less than half the cell's distance, and data once a chain of two snaps reaches it, within
/// lyon's tolerance.
#[test]
fn a_cell_left_out_next_to_an_edge_is_a_fault_unless_lyon_snapped_that_far() {
    // The box (−4, −4)..(14, 4), its upper edge drawn `strip` too low. With a reach of 6 the
    // grid's rows lie at multiples of 0.25 plus 0.125: the first in the box 0.125 from that edge.
    let g = chain(&[[0.0, 0.0], [10.0, 0.0]], 4.0, Cap::Square);
    let (tol, reach) = (0.25, 6.0);
    sweeps::take_kept_snap();
    let (v, ix, _) = fill_all(g.clone(), tol);
    assert_eq!(sweeps::take_kept_snap(), 0.0, "the premise: no snap");
    let faults = |strip: f32, snap: f32| {
        let mut v = v.clone();
        for vert in v.iter_mut().filter(|vert| vert.p0[1] < 0.0) {
            vert.p0[1] += strip;
        }
        let f = mesh_faults(&g, tol, reach, (&v, &ix), snap);
        (f.dropped, f.dropped_near_edges)
    };
    let row = 18 * 4;
    assert_eq!(faults(0.0, 0.0), (0, 0));
    assert_eq!(faults(0.2, 0.0), (row, 0), "lyon snapped nothing");
    assert_eq!(faults(0.2, 0.06), (row, 0), "two snaps reach 0.12");
    assert_eq!(faults(0.2, 0.065), (0, row), "two snaps reach 0.13");
    // The second row, 0.375 from the edge, lies past lyon's tolerance whatever it snapped (but
    // for its first and last cells, 0.125 from the box's ends).
    assert_eq!(faults(0.45, 0.125), (row - 2, row + 2));
    assert_eq!(faults(0.45, 9.0), (row - 2, row + 2));
}

/// The snap the oracle bounds an unfilled cell with is the kept fill's: the horizontal one's after
/// a refill, the vertical one's when the refill is off or does not complete, and the largest of a
/// stroke's pieces (here of two strokes).
#[test]
fn the_kept_snap_is_the_kept_fills() {
    let (g, tol) = recovering_paintbrush();
    let mut w = try_prepared(&g, tol).unwrap();
    let path = w.outline_path(0, w.kept.len() - 1, End::Round, End::Round);
    let vertical = w.options;
    let horizontal = vertical.with_sweep_orientation(Orientation::Horizontal);
    let [down, across] = [vertical, horizontal].map(|options| {
        assert_eq!(w.fill_once(&path, CORNER_FILL, 0, &options), Outcome::Done);
        w.tess.largest_snap()
    });
    assert!(
        down > 0.0 && across > 0.0 && down != across,
        "the premise: the sweeps snapped by different distances ({down}, {across})"
    );
    let kept = |g: &StrokeGeom, tol: f32, limits: Limits| {
        fill_all_with(g.clone(), tol, limits);
        sweeps::take_kept_snap()
    };
    let alone = Limits {
        refill: false,
        ..Limits::DEFAULT
    };
    sweeps::take_kept_snap();
    assert_eq!(kept(&g, tol, alone), down);
    assert_eq!(kept(&g, tol, Limits::DEFAULT), across);
    {
        let _forced = sweeps::force(sweeps::Force::FailedRefill);
        assert_eq!(kept(&g, tol, Limits::DEFAULT), down);
    }
    let plain = chain(&[[0.0, 0.0], [10.0, 0.0]], 4.0, Cap::Square);
    assert_eq!(kept(&plain, tol, Limits::DEFAULT), 0.0);
    for pair in [[&g, &plain], [&plain, &g]] {
        fill_all(pair[0].clone(), tol);
        assert_eq!(kept(pair[1], tol, Limits::DEFAULT), across);
    }
}

/// The subpaths of `g`'s whole outline at `tol` as the fill builds it (`None` for a dot).
fn outline_subpaths(g: &StrokeGeom, tol: f32) -> Option<Vec<Vec<[f32; 2]>>> {
    let w = try_prepared(g, tol)?;
    let end = End::from(g.cap);
    let m = w.kept.len().checked_sub(1)?;
    Some(subpath_points(&w.outline_path(0, m, end, end)))
}

/// One value of `strategy`, drawn with `runner`'s generator.
fn draw<S: proptest::strategy::Strategy>(
    runner: &mut proptest::test_runner::TestRunner,
    strategy: &S,
) -> S::Value {
    use proptest::strategy::ValueTree;
    strategy.new_tree(runner).unwrap().current()
}

/// The G20 soak, seeded by `PL_SOAK_SEED` (default 1) so a failure can be re-run. It fills, and
/// checks with [`fault_counts`] (failures: overlap, area of the outline dropped, overreach;
/// cells covered twice within lyon's tolerance of an outline edge, and cells left out within
/// it of the outline's boundary, are lyon's designed snap and only counted, see [`Faults`]):
/// - `PL_SOAK_CASES` (default 20,000) random walks, the outline proptest's strokes, both caps;
/// - as many strokes drawn by the translucent pens' own models from random points anywhere on
///   a page (pencil, paintbrush, highlighter with its square cap, shader: a quarter each), each
///   point's speed, width, tilt and pressure drawn at random, at tolerances from 1/256 to 1/4;
/// - a quarter as many again with smooth widths (each point's values a small step from the
///   previous point's), as real pens give;
/// - six times as many random monotone polygons through lyon alone.
///
/// Prints each class's counts (strokes, with a disc and a disc at an end, failures by kind,
/// lyon's recoveries per sweep and refills that did not complete, and as data the strokes with
/// cells within lyon's tolerance, with capsule-union gaps, and without a snap), the first 20
/// failures and any piece that recovered in both sweeps, then fails if any stroke or polygon did.
#[test]
#[ignore = "soak, an hour in release: PL_SOAK_CASES=20000 PL_SOAK_SEED=1 cargo nextest run \
            --release -p pl-render --lib --run-ignored only -E 'test(soak)' --no-capture"]
fn soak_random_strokes_fill_without_holes_overlap_or_overreach() {
    use pl_format::rm::blocks::{Line, Point};
    use proptest::collection::vec;
    use proptest::prelude::any;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
    let var = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (cases, seed) = (var("PL_SOAK_CASES", 20_000), var("PL_SOAK_SEED", 1));
    let mut key = [0_u8; 32];
    key[..8].copy_from_slice(&seed.to_le_bytes());
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &key);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    const CLASSES: [&str; 11] = [
        "walk, square cap",
        "walk, round cap",
        "pencil",
        "paintbrush",
        "highlighter (square cap)",
        "shader",
        "pencil, smooth widths",
        "paintbrush, smooth widths",
        "highlighter, smooth widths",
        "shader, smooth widths",
        "monotone polygon (lyon alone)",
    ];
    // Per class: strokes, with a disc, with a disc at an end, failures (twice, dropped,
    // overreach or invalid), within lyon's tolerance (twice, dropped), with capsule-union gaps,
    // gap cells, lyon fills, vertical recoveries, horizontal recoveries, horizontal refills that
    // did not complete, kept fills without a snap.
    let mut tally = [[0_u64; 16]; 11];
    let mut failures = Vec::new();
    let mut both = Vec::new();
    let mut largest_snap = 0.0_f32;
    let mut record = |t: &mut [u64; 16], what: &dyn Fn() -> String| {
        let n = sweeps::take();
        t[11] += n.vertical;
        t[12] += n.vertical_recovered;
        t[13] += n.horizontal_recovered;
        t[14] += n.horizontal_incomplete;
        largest_snap = largest_snap.max(n.largest_snap);
        if n.horizontal_recovered > 0 {
            both.push(what());
        }
    };
    let mut check = |class: usize, g: StrokeGeom, tol: f32, reach: f32| {
        let discs = try_prepared(&g, tol).map_or(Vec::new(), |w| w.discs);
        let t = &mut tally[class];
        t[0] += 1;
        t[1] += u64::from(discs.contains(&true));
        t[2] += u64::from(discs.first() == Some(&true) || discs.last() == Some(&true));
        let what = format!("{}; {:?}, tol {tol}, {:?}", CLASSES[class], g.cap, g.segs);
        sweeps::take();
        let f = fault_counts(&g, tol, reach, Limits::DEFAULT);
        record(t, &|| what.clone());
        t[4] += u64::from(f.twice > 0);
        t[5] += u64::from(f.dropped > 0);
        t[6] += u64::from(f.invalid || f.far > reach);
        t[7] += u64::from(f.twice_near_edges > 0);
        t[8] += u64::from(f.dropped_near_edges > 0);
        t[9] += u64::from(f.gaps > 0);
        t[10] += f.gaps as u64;
        t[15] += u64::from(f.snap == 0.0);
        if let Some(m) = f.describe(reach) {
            t[3] += 1;
            failures.push(format!("{m}; {what}"));
        }
    };
    let walks = (
        vec((-4.0f32..4.0, -4.0f32..4.0), 1..16),
        1.0f32..7.0,
        0.0f32..2.0,
        any::<bool>(),
        0.05f32..0.25,
    );
    for _ in 0..cases {
        let (steps, r0, taper, square, tol) = draw(&mut runner, &walks);
        let (_, g) = walk(&steps, r0, taper, square);
        let reach = reach_bound(&g, r0 + taper, tol);
        check(usize::from(!square), g, tol, reach);
    }
    // Each point: a step of up to `scale` in each axis, then speed, width (4 × pixels), tilt
    // and pressure; the line's thickness, its first point and a log2 tolerance.
    let point = (0_u16..100, 4_u16..80, any::<u8>(), any::<u8>());
    let lines = (
        vec(((-1.0f32..1.0, -1.0f32..1.0), point), 2..40),
        0.25f32..8.0,
        0.5f64..3.5,
        (-700.0f32..700.0, 0.0f32..1870.0),
        -8.0f32..-2.0,
    );
    let pens = crate::pens::PenRegistry::builtin();
    for (smooth, count) in [(false, cases / 4), (true, cases / 16)] {
        for (k, tool) in [14, 12, 18, 23].into_iter().enumerate() {
            let class = 2 + k + if smooth { 4 } else { 0 };
            for _ in 0..count {
                let (raw, scale, thickness, (x, y), log_tol) = draw(&mut runner, &lines);
                let mut at = [x, y];
                let mut prev: Option<Point> = None;
                let points: Vec<Point> = raw
                    .iter()
                    .enumerate()
                    .map(|(i, &((dx, dy), (speed, width, direction, pressure)))| {
                        if i > 0 {
                            at = [at[0] + dx * scale, at[1] + dy * scale];
                        }
                        let mut p = Point {
                            x: at[0],
                            y: at[1],
                            speed,
                            width,
                            direction,
                            pressure,
                        };
                        if let (true, Some(q)) = (smooth, prev) {
                            // A small step from the previous point: speed ±5, width ±3 (in
                            // quarter pixels), tilt ±4, pressure ±8.
                            let near = |from: i32, draw: i32, span: i32, lo: i32, hi: i32| {
                                (from + draw * (2 * span + 1) / 256 - span).clamp(lo, hi)
                            };
                            p.speed = near(q.speed.into(), (speed % 256).into(), 5, 0, 99) as u16;
                            p.width = near(q.width.into(), (width % 256).into(), 3, 4, 79) as u16;
                            p.direction =
                                near(q.direction.into(), direction.into(), 4, 0, 255) as u8;
                            p.pressure = near(q.pressure.into(), pressure.into(), 8, 0, 255) as u8;
                        }
                        prev = Some(p);
                        p
                    })
                    .collect();
                let line = Line {
                    tool,
                    color: 9,
                    thickness_scale: thickness,
                    starting_length: 0.0,
                    points,
                    argb: Some(0xFF12_3456),
                    move_id: None,
                };
                let g = pens.geometry(&line).unwrap();
                assert_eq!(g.class, InkClass::Translucent, "tool {tool}");
                let r_max = g.segs.iter().flat_map(|s| [s.r0, s.r1]).fold(0.0, f32::max);
                let tol = log_tol.exp2();
                let reach = reach_bound(&g, r_max, tol);
                check(class, g, tol, reach);
            }
        }
    }
    let mut polygons = SplitMix(seed);
    for _ in 0..cases * 6 {
        let poly = monotone_polygon(&mut polygons);
        let t = &mut tally[10];
        t[0] += 1;
        sweeps::take();
        let fault = polygon_fill_faults(&poly, 1e-3);
        record(t, &|| format!("monotone polygon; {poly:?}"));
        if let Some(f) = fault {
            t[3] += 1;
            failures.push(format!("monotone polygon: {f}; {poly:?}"));
        }
    }
    for f in failures.iter().take(20) {
        println!("FAIL {f}");
    }
    for b in both.iter().take(20) {
        println!("BOTH {b}");
    }
    println!(
        "soak seed {seed}: class: strokes, with a disc, with an end disc | failures (twice, \
         dropped, overreach) | data: within lyon's tolerance (twice, dropped), with capsule-union \
         gaps (cells) | lyon fills, recovered vertically, recovered horizontally too, refills not \
         completed | strokes lyon snapped nothing in"
    );
    for (class, t) in CLASSES.iter().zip(&tally) {
        println!(
            "  {class}: {} {} {} | {} ({} {} {}) | ({} {}) {} ({}) | {} {} {} {} | {}",
            t[0],
            t[1],
            t[2],
            t[3],
            t[4],
            t[5],
            t[6],
            t[7],
            t[8],
            t[9],
            t[10],
            t[11],
            t[12],
            t[13],
            t[14],
            t[15]
        );
    }
    println!(
        "  recovered in both sweeps: {}; largest snap (fraction of lyon's radius): {largest_snap}",
        both.len()
    );
    assert!(failures.is_empty(), "{} soak cases failed", failures.len());
}
