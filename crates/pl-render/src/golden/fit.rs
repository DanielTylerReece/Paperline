// SPDX-License-Identifier: AGPL-3.0-or-later
//! The optimisers of the pen-calibration fit (spec §8.5 calibration plan): a grid search over a
//! pen's first parameters, then Nelder–Mead over all of them. Task C11b.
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

use std::cmp::Ordering;

/// Reflection coefficient.
const REFLECT: f64 = 1.0;
/// Expansion coefficient.
const EXPAND: f64 = 2.0;
/// Contraction coefficient (outside and inside).
const CONTRACT: f64 = 0.5;
/// Shrink coefficient.
const SHRINK: f64 = 0.5;
/// Half the span a grid gives a parameter whose start is 0 (0.5× to 1.5× of 0 is no span): the
/// grid then runs from −0.05 to 0.05, Nelder–Mead's initial step for such a value.
const ZERO_SPAN: f64 = 0.05;

/// `f(x)` with NaN read as +∞, so every comparison below is total and a NaN point never wins.
fn eval(f: &dyn Fn(&[f64]) -> f64, x: &[f64], evals: &mut u32) -> f64 {
    *evals += 1;
    let v = f(x);
    if v.is_nan() { f64::INFINITY } else { v }
}

/// Minimises `f` with the standard Nelder–Mead simplex method from `x0`: the initial simplex is
/// `x0` and `x0 + step[i]·eᵢ` for each dimension (a missing step is 0), then reflection (1),
/// expansion (2), outside or inside contraction (0.5) and shrink towards the best vertex (0.5).
/// It stops after `max_evals` evaluations of `f`, or once the simplex has shrunk relative to the
/// parameters' scale: every vertex lies within `tol` × |`step[i]`| of the best vertex in each
/// dimension `i` (dimensions without a step are not measured). The scale, not the spread of the
/// values, decides convergence (Task C11b pre-review fix): near a match every vertex can score
/// within a tiny spread long before the parameters are found. Returns the best point, its value
/// and the evaluations made (never more than `max_evals`); a NaN value counts as +∞, and with
/// `max_evals` 0 nothing is evaluated and the value is +∞.
pub(crate) fn nelder_mead(
    f: &dyn Fn(&[f64]) -> f64,
    x0: &[f64],
    step: &[f64],
    max_evals: u32,
    tol: f64,
) -> (Vec<f64>, f64, u32) {
    let n = x0.len();
    let mut evals = 0_u32;
    if max_evals == 0 {
        return (x0.to_vec(), f64::INFINITY, 0);
    }
    let scale: Vec<f64> = (0..n)
        .map(|i| step.get(i).copied().unwrap_or(0.0).abs())
        .collect();
    // True when every vertex is within `tol` of the best (sorted first) in units of `scale`.
    let small = |simplex: &[(Vec<f64>, f64)]| {
        let Some((best, _)) = simplex.first() else {
            return true;
        };
        simplex.iter().skip(1).all(|(x, _)| {
            x.iter()
                .zip(best)
                .zip(&scale)
                .all(|((v, b), s)| *s == 0.0 || (v - b).abs() <= tol * s)
        })
    };
    let mut simplex: Vec<(Vec<f64>, f64)> = Vec::with_capacity(n + 1);
    simplex.push((x0.to_vec(), eval(f, x0, &mut evals)));
    for i in 0..n {
        if evals >= max_evals {
            break;
        }
        let mut x = x0.to_vec();
        if let Some(v) = x.get_mut(i) {
            *v += step.get(i).copied().unwrap_or(0.0);
        }
        let fx = eval(f, &x, &mut evals);
        simplex.push((x, fx));
    }
    let by_value = |a: &(Vec<f64>, f64), b: &(Vec<f64>, f64)| a.1.total_cmp(&b.1);
    while simplex.len() == n + 1 && n > 0 {
        simplex.sort_by(by_value);
        let (Some(best), Some(worst)) = (simplex.first(), simplex.last()) else {
            break;
        };
        let (f_best, f_worst) = (best.1, worst.1);
        let f_second = simplex.get(n - 1).map_or(f_worst, |v| v.1);
        if small(&simplex) || evals >= max_evals {
            break;
        }
        let x_worst = worst.0.clone();
        // The centroid of every vertex but the worst.
        let mut centroid = vec![0.0; n];
        for (x, _) in simplex.iter().take(n) {
            for (c, v) in centroid.iter_mut().zip(x) {
                *c += v / n as f64;
            }
        }
        let towards = |from: &[f64], to: &[f64], t: f64| -> Vec<f64> {
            from.iter().zip(to).map(|(a, b)| a + t * (b - a)).collect()
        };
        // Reflect the worst vertex through the centroid.
        let xr = towards(&centroid, &x_worst, -REFLECT);
        let fr = eval(f, &xr, &mut evals);
        let replace = |simplex: &mut Vec<(Vec<f64>, f64)>, x: Vec<f64>, fx: f64| {
            if let Some(last) = simplex.last_mut() {
                *last = (x, fx);
            }
        };
        if fr < f_best {
            if evals >= max_evals {
                replace(&mut simplex, xr, fr);
                break;
            }
            let xe = towards(&centroid, &x_worst, -REFLECT * EXPAND);
            let fe = eval(f, &xe, &mut evals);
            if fe < fr {
                replace(&mut simplex, xe, fe);
            } else {
                replace(&mut simplex, xr, fr);
            }
            continue;
        }
        if fr < f_second {
            replace(&mut simplex, xr, fr);
            continue;
        }
        if evals >= max_evals {
            if fr < f_worst {
                replace(&mut simplex, xr, fr);
            }
            break;
        }
        // Contract: outside (towards the reflected point) when it beat the worst, else inside.
        let (xc, fc, accept) = if fr < f_worst {
            let xc = towards(&centroid, &xr, CONTRACT);
            let fc = eval(f, &xc, &mut evals);
            (xc, fc, fc <= fr)
        } else {
            let xc = towards(&centroid, &x_worst, CONTRACT);
            let fc = eval(f, &xc, &mut evals);
            (xc, fc, fc < f_worst)
        };
        if accept {
            replace(&mut simplex, xc, fc);
            continue;
        }
        if fr < f_worst {
            // The reflected point still beats the worst vertex: keep it rather than lose it.
            replace(&mut simplex, xr, fr);
        }
        // Shrink every vertex towards the best one; a vertex is replaced only once evaluated.
        let x_best = simplex.first().map(|v| v.0.clone()).unwrap_or_default();
        for vertex in simplex.iter_mut().skip(1) {
            if evals >= max_evals {
                break;
            }
            let x = towards(&x_best, &vertex.0, SHRINK);
            let fx = eval(f, &x, &mut evals);
            *vertex = (x, fx);
        }
    }
    simplex
        .into_iter()
        .min_by(by_value)
        .map_or((x0.to_vec(), f64::INFINITY, evals), |(x, fx)| {
            (x, fx, evals)
        })
}

/// Searches a grid around `x0`: each listed dimension of `dims` takes `steps` evenly spaced
/// values from 0.5 × `x0` to 1.5 × `x0` (from −0.05 to 0.05 where `x0` is 0; one value, `x0`
/// itself, when `steps` is 0 or 1), the other dimensions stay at `x0`, and every combination is
/// evaluated. Dimensions beyond `x0` and repeated ones are ignored. Returns the best point (the
/// first in grid order on a tie), its value (NaN counts as +∞) and the evaluations made.
pub(crate) fn grid_search(
    f: &dyn Fn(&[f64]) -> f64,
    x0: &[f64],
    dims: &[usize],
    steps: u32,
) -> (Vec<f64>, f64, u32) {
    let mut axes: Vec<usize> = Vec::new();
    for &d in dims {
        if d < x0.len() && !axes.contains(&d) {
            axes.push(d);
        }
    }
    let steps = steps.max(1);
    let values: Vec<Vec<f64>> = axes
        .iter()
        .map(|&d| {
            let v = x0.get(d).copied().unwrap_or(0.0);
            let (lo, hi) = if v == 0.0 {
                (-ZERO_SPAN, ZERO_SPAN)
            } else {
                (0.5 * v, 1.5 * v)
            };
            if steps == 1 {
                return vec![v];
            }
            (0..steps)
                .map(|k| lo + (hi - lo) * f64::from(k) / f64::from(steps - 1))
                .collect()
        })
        .collect();
    let mut evals = 0_u32;
    let mut best: Option<(Vec<f64>, f64)> = None;
    // An odometer over the axes: index[i] is the position on axis i.
    let mut index = vec![0_usize; axes.len()];
    loop {
        let mut x = x0.to_vec();
        for ((&d, axis), &k) in axes.iter().zip(&values).zip(&index) {
            if let (Some(slot), Some(v)) = (x.get_mut(d), axis.get(k)) {
                *slot = *v;
            }
        }
        let fx = eval(f, &x, &mut evals);
        if best
            .as_ref()
            .is_none_or(|(_, fb)| fx.total_cmp(fb) == Ordering::Less)
        {
            best = Some((x, fx));
        }
        // Advance the odometer; done when every axis has wrapped.
        let mut carried = true;
        for (k, axis) in index.iter_mut().zip(&values) {
            *k += 1;
            if *k < axis.len() {
                carried = false;
                break;
            }
            *k = 0;
        }
        if carried {
            break;
        }
    }
    best.map_or((x0.to_vec(), f64::INFINITY, evals), |(x, fx)| {
        (x, fx, evals)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nelder_mead_finds_the_minimum_of_a_shifted_quadratic() {
        let f = |x: &[f64]| (x[0] - 3.0).powi(2) + 2.0 * (x[1] + 1.0).powi(2) + 0.5;
        let (x, fx, evals) = nelder_mead(&f, &[0.0, 0.0], &[0.5, 0.5], 400, 1e-10);
        assert!(
            (x[0] - 3.0).abs() < 1e-3 && (x[1] + 1.0).abs() < 1e-3,
            "{x:?}"
        );
        assert!((fx - 0.5).abs() < 1e-6);
        assert!(evals <= 400);
    }

    #[test]
    fn nelder_mead_makes_progress_on_rosenbrock_within_its_budget() {
        let f = |x: &[f64]| (1.0 - x[0]).powi(2) + 100.0 * (x[1] - x[0] * x[0]).powi(2);
        let (x, fx, evals) = nelder_mead(&f, &[-1.2, 1.0], &[0.1, 0.1], 2000, 1e-12);
        assert!(fx < 1e-6 && (x[0] - 1.0).abs() < 1e-2, "{x:?} {fx}");
        assert!(evals <= 2000);
    }

    #[test]
    fn grid_search_returns_the_best_point_of_the_grid() {
        let f = |x: &[f64]| (x[0] - 1.2).abs() + (x[1] - 0.8).abs();
        let (best, fbest, evals) = grid_search(&f, &[1.0, 1.0], &[0, 1], 9);
        assert_eq!(evals, 81);
        assert!(
            (best[0] - 1.25).abs() < 1e-9 && (best[1] - 0.75).abs() < 1e-9,
            "grid points 0.5..1.5 step 0.125: {best:?}"
        );
        assert!(fbest < 0.11);
    }

    #[test]
    fn the_budget_is_never_exceeded_and_nan_never_wins() {
        let calls = std::cell::Cell::new(0_u32);
        let f = |x: &[f64]| {
            calls.set(calls.get() + 1);
            x.iter().map(|v| (v - 2.0).powi(2)).sum::<f64>()
        };
        for budget in 0..12 {
            calls.set(0);
            let (_, fx, evals) = nelder_mead(&f, &[0.0, 0.0, 0.0], &[0.1, 0.1, 0.1], budget, 1e-12);
            assert!(
                evals <= budget && evals == calls.get(),
                "budget {budget}: {evals}"
            );
            assert_eq!(budget == 0, fx == f64::INFINITY);
        }
        // A NaN region is avoided: the minimum of x² with NaN for x < −1 starts beside it.
        let g = |x: &[f64]| if x[0] < -1.0 { f64::NAN } else { x[0] * x[0] };
        let (x, fx, _) = nelder_mead(&g, &[-0.9], &[-0.5], 200, 1e-14);
        assert!(fx.is_finite() && x[0].abs() < 1e-3, "{x:?} {fx}");
        let (x, fx, _) = grid_search(&g, &[-1.0], &[0], 9);
        assert_eq!((x, fx), (vec![-0.5], 0.25), "-1.5..-1.0 are NaN or worse");
        // Zero dimensions: the start is evaluated once.
        assert_eq!(
            nelder_mead(&|_: &[f64]| 0.5, &[], &[], 10, 1e-3),
            (vec![], 0.5, 1)
        );
    }

    #[test]
    fn nelder_mead_stops_when_the_simplex_is_small_relative_to_its_steps() {
        // Converged: the point is known to about tol × step, well before the cap.
        let f = |x: &[f64]| (x[0] - 3.0).powi(2) + 2.0 * (x[1] + 1.0).powi(2);
        let (x, _, evals) = nelder_mead(&f, &[0.0, 0.0], &[0.5, 0.5], 10_000, 1e-3);
        assert!(evals < 400, "stopped on the size rule: {evals}");
        assert!(
            (x[0] - 3.0).abs() < 5e-3 && (x[1] + 1.0).abs() < 5e-3,
            "{x:?}"
        );
        // A flat objective (every value within any spread) is not "converged": the simplex
        // shrinks until it is small, then stops.
        let flat = |_: &[f64]| 1.0;
        let (x, fx, evals) = nelder_mead(&flat, &[1.0, 2.0], &[1.0, 1.0], 1_000, 1e-3);
        assert!(evals > 3 && evals < 200, "{evals}");
        assert_eq!((x, fx), (vec![1.0, 2.0], 1.0));
        // The scale is the step: a large step with the same tolerance stops at a coarser size.
        let (_, _, coarse) = nelder_mead(&f, &[0.0, 0.0], &[5.0, 5.0], 10_000, 1e-1);
        let (_, _, fine) = nelder_mead(&f, &[0.0, 0.0], &[5.0, 5.0], 10_000, 1e-4);
        assert!(coarse < fine, "{coarse} {fine}");
    }

    #[test]
    fn the_grid_spans_zero_values_and_ignores_bad_dimensions() {
        let seen = std::cell::RefCell::new(Vec::new());
        let f = |x: &[f64]| {
            seen.borrow_mut().push(x.to_vec());
            0.0
        };
        let (_, _, evals) = grid_search(&f, &[0.0, 4.0], &[0, 7, 0], 5);
        assert_eq!(evals, 5, "dimension 7 does not exist and 0 is listed twice");
        let xs: Vec<f64> = seen.borrow().iter().map(|x| x[0]).collect();
        let expected = [-0.05, -0.025, 0.0, 0.025, 0.05];
        assert!(
            xs.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-12) && xs.len() == 5,
            "{xs:?}"
        );
        assert!(seen.borrow().iter().all(|x| x[1] == 4.0));
        seen.borrow_mut().clear();
        assert_eq!(grid_search(&f, &[3.0], &[0], 1).2, 1);
        assert_eq!(grid_search(&f, &[3.0], &[0], 0).2, 1);
        assert_eq!(
            *seen.borrow(),
            [vec![3.0], vec![3.0]],
            "one step is the start itself"
        );
        // No dimension: the start alone.
        assert_eq!(grid_search(&f, &[3.0], &[], 9), (vec![3.0], 0.0, 1));
    }
}
