#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::Rng;
use paneflow_scroll::oracle::taut_string;

fn energy(path: &[f64], power: i32) -> f64 {
    path.windows(2)
        .map(|pair| (pair[1] - pair[0]).abs().powi(power))
        .sum()
}

fn tube(rng: &mut Rng, count: usize) -> (Vec<f64>, Vec<f64>) {
    let mut lower = Vec::with_capacity(count);
    let mut upper = Vec::with_capacity(count);
    let mut floor = 0.0;
    for _ in 0..count {
        floor += rng.unit() * 6.0;
        let width = 0.5 + rng.unit() * 20.0;
        lower.push(floor);
        upper.push(floor + width);
    }
    (lower, upper)
}

fn feasible(path: &[f64], lower: &[f64], upper: &[f64]) -> bool {
    path.iter()
        .zip(lower.iter().zip(upper))
        .skip(1)
        .take(path.len().saturating_sub(2))
        .all(|(x, (low, high))| *x >= low - 1e-9 && *x <= high + 1e-9)
}

fn projected_descent(lower: &[f64], upper: &[f64], start: f64, end: f64) -> Vec<f64> {
    let count = lower.len();
    let mut path: Vec<f64> = (0..count)
        .map(|index| (lower[index] + upper[index]) / 2.0)
        .collect();
    path[0] = start;
    path[count - 1] = end;
    for _ in 0..200_000 {
        let mut largest_move: f64 = 0.0;
        for index in 1..count - 1 {
            let wanted = (path[index - 1] + path[index + 1]) / 2.0;
            let next = wanted.clamp(lower[index], upper[index]);
            largest_move = largest_move.max((next - path[index]).abs());
            path[index] = next;
        }
        if largest_move < 1e-12 {
            break;
        }
    }
    path
}

#[test]
fn a_wide_tube_gives_the_straight_line() {
    let lower = vec![-100.0; 6];
    let upper = vec![100.0; 6];
    let path = taut_string(&lower, &upper, 0.0, 10.0);
    for (index, x) in path.iter().enumerate() {
        assert!((x - 2.0 * index as f64).abs() < 1e-12);
    }
}

#[test]
fn the_taut_string_matches_an_independent_quadratic_solver() {
    let mut rng = Rng::new(7);
    for _ in 0..30 {
        let count = 4 + (rng.next_u64() % 14) as usize;
        let (lower, upper) = tube(&mut rng, count);
        let start = lower[0];
        let end = upper[count - 1];
        let path = taut_string(&lower, &upper, start, end);
        let reference = projected_descent(&lower, &upper, start, end);
        assert!(feasible(&path, &lower, &upper));
        assert!(
            (energy(&path, 2) - energy(&reference, 2)).abs() < 1e-6,
            "{} against {}",
            energy(&path, 2),
            energy(&reference, 2)
        );
    }
}

#[test]
fn no_feasible_path_has_less_velocity_variation_than_the_taut_string() {
    let mut rng = Rng::new(11);
    for _ in 0..40 {
        let count = 5 + (rng.next_u64() % 40) as usize;
        let (lower, upper) = tube(&mut rng, count);
        let start = lower[0];
        let end = upper[count - 1];
        let path = taut_string(&lower, &upper, start, end);
        for _ in 0..200 {
            let mut other = path.clone();
            for index in 1..count - 1 {
                let nudge = rng.signed() * 3.0;
                other[index] = (other[index] + nudge).clamp(lower[index], upper[index]);
            }
            for power in [2, 3, 4] {
                assert!(energy(&path, power) <= energy(&other, power) + 1e-9);
            }
        }
    }
}
