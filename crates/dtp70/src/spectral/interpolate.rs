//! Lagrange resampling and the 16 x 16 linear solve of the conversion.
//!
//! The operand order of both is that of the vendor chain: the reflectance depends on it
//! to several decimals.

use crate::units::Band;

/// A set of 16 values, one per channel.
pub(crate) type Row = [f64; Band::COUNT];

/// A 16 x 16 matrix, row first.
pub(crate) type Matrix = [Row; Band::COUNT];

/// A pivot below this magnitude makes the matrix singular.
const MIN_PIVOT: f64 = 1e-12;

/// The Lagrange polynomial through the given (x, y) points, at `xv`:
/// the sum over j of y[j] times the product over k other than j of
/// (xv - x[k]) / (x[j] - x[k]).
fn polynomial(points: &[(f64, f64)], xv: f64) -> f64 {
    let mut value = 0.0;
    for (j, &(xj, yj)) in points.iter().enumerate() {
        let mut basis = 1.0;
        for (k, &(xk, _)) in points.iter().enumerate() {
            if k != j {
                basis *= (xv - xk) / (xj - xk);
            }
        }
        value += basis * yj;
    }
    value
}

/// Interpolates the samples `y` at the ascending abscissae `x` (16 points) at `xv`:
///
/// - `xv <= x[0]`: linear through points 0 and 1 (extrapolation);
/// - `xv >= x[15]`: linear through points 14 and 15 (extrapolation);
/// - `xv <= x[1]`: quadratic through points 0 to 2;
/// - `xv > x[14]`: quadratic through points 13 to 15;
/// - otherwise cubic through points i - 2 to i + 1, i the first index with `x[i] >= xv`.
///
/// The result is clamped at 0 from below; at a node it is the node's value. A NaN `xv`
/// gives NaN.
pub(crate) fn interpolate(x: &Row, y: &Row, xv: f64) -> f64 {
    let mut points = [(0.0, 0.0); Band::COUNT];
    for (point, (&px, &py)) in points.iter_mut().zip(x.iter().zip(y)) {
        *point = (px, py);
    }
    let [(x0, _), (x1, _), .., (x14, _), (x15, _)] = points;
    // First point and count of the polynomial's points.
    let (first, count) = if xv <= x0 {
        (0, 2)
    } else if xv >= x15 {
        (Band::COUNT - 2, 2)
    } else if xv <= x1 {
        (0, 3)
    } else if xv > x14 {
        (Band::COUNT - 3, 3)
    } else {
        // Here x[1] < xv <= x[14], so 2 <= i <= 14 and i - 2 to i + 1 is in range.
        let i = x.iter().position(|&px| px >= xv).unwrap_or(Band::COUNT);
        (i.saturating_sub(2), 4)
    };
    let Some(selected) = points.get(first..first + count) else {
        return f64::NAN;
    };
    let value = polynomial(selected, xv);
    if value < 0.0 { 0.0 } else { value }
}

/// Solves `matrix . solution = rhs` by Gaussian elimination with partial pivoting.
///
/// Returns `None` if a pivot is below 1e-12 in magnitude (a singular matrix).
pub(crate) fn solve(matrix: &Matrix, rhs: &Row) -> Option<Row> {
    // [matrix | rhs]
    let mut augmented = matrix.map(|row| {
        let mut extended = [0.0; Band::COUNT + 1];
        for (slot, value) in extended.iter_mut().zip(row) {
            *slot = value;
        }
        extended
    });
    for (row, &value) in augmented.iter_mut().zip(rhs) {
        if let Some(slot) = row.last_mut() {
            *slot = value;
        }
    }

    // Forward elimination
    for k in 0..Band::COUNT {
        let mut pivot_row = k;
        let mut pivot_magnitude = augmented.get(k)?.get(k)?.abs();
        for (i, row) in augmented.iter().enumerate().skip(k + 1) {
            let magnitude = row.get(k)?.abs();
            if magnitude > pivot_magnitude {
                pivot_row = i;
                pivot_magnitude = magnitude;
            }
        }
        if pivot_magnitude < MIN_PIVOT {
            return None;
        }
        augmented.swap(k, pivot_row);

        let (done, remaining) = augmented.split_at_mut(k + 1);
        let pivot_values = done.last()?;
        let pivot = *pivot_values.get(k)?;
        for row in remaining {
            let factor = *row.get(k)? / pivot;
            for (target, source) in row.iter_mut().zip(pivot_values).skip(k) {
                *target -= factor * source;
            }
        }
    }

    // Back substitution
    let mut solution = [0.0; Band::COUNT];
    for (i, row) in augmented.iter().enumerate().rev() {
        let mut sum = *row.last()?;
        for (coefficient, unknown) in row.iter().zip(&solution).skip(i + 1) {
            sum -= coefficient * unknown;
        }
        let diagonal = *row.get(i)?;
        *solution.get_mut(i)? = sum / diagonal;
    }
    Some(solution)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    reason = "tests"
)]
mod tests {
    use super::*;

    /// The abscissae of `test_dtp70.c` "LagrangeRefl": 400 + 20 i - 0.5, y quadratic.
    fn c_test_points() -> (Row, Row) {
        let x: Row = std::array::from_fn(|i| 400.0 + 20.0 * i as f64 - 0.5);
        let y: Row = x.map(|x| 0.1 + 0.001 * x + 1e-6 * x * x);
        (x, y)
    }

    #[test]
    fn interpolation_is_exact_at_the_nodes() {
        // test_dtp70.c, "lagrange at %d".
        let (x, y) = c_test_points();
        for i in 0..16 {
            assert!((interpolate(&x, &y, x[i]) - y[i]).abs() < 1e-12, "node {i}");
        }
    }

    #[test]
    fn interpolation_is_cubic_inside_and_linear_beyond_the_ends() {
        // test_dtp70.c, "lagrange cubic" and "lagrange linear end".
        let (x, y) = c_test_points();
        assert!((interpolate(&x, &y, 510.0) - (0.1 + 0.51 + 0.2601)).abs() < 1e-9);
        let beyond = y[15] + (y[15] - y[14]) / 20.0 * 0.5;
        assert!((interpolate(&x, &y, 700.0) - beyond).abs() < 1e-12);
    }

    #[test]
    fn interpolation_is_clamped_at_zero() {
        // test_dtp70.c, "lagrange clamp".
        let (x, mut y) = c_test_points();
        y[0] = -0.5;
        assert_eq!(interpolate(&x, &y, 380.0), 0.0);
    }

    #[test]
    fn the_end_segments_are_quadratic() {
        // Hand-made: y = x^2 / 1e5 is reproduced exactly by a quadratic, so the 400 nm
        // point (x[0] < 400 <= x[1]) and the point above x[14] are exact.
        let x: Row = std::array::from_fn(|i| 399.5 + 20.0 * i as f64);
        let y = x.map(|x| x * x / 1e5);
        assert!((interpolate(&x, &y, 410.0) - 410.0 * 410.0 / 1e5).abs() < 1e-12);
        assert!((interpolate(&x, &y, 690.0) - 690.0 * 690.0 / 1e5).abs() < 1e-12);
        // Between the first two points but at or below x[1]: quadratic through 0..=2.
        assert!((interpolate(&x, &y, 419.5) - y[1]).abs() < 1e-12);
    }

    #[test]
    fn a_nan_abscissa_does_not_panic() {
        let (x, y) = c_test_points();
        assert!(interpolate(&x, &y, f64::NAN).is_nan());
    }

    fn identity() -> Matrix {
        std::array::from_fn(|i| std::array::from_fn(|j| if i == j { 1.0 } else { 0.0 }))
    }

    #[test]
    fn solving_with_the_identity_returns_the_right_hand_side() {
        // Hand-made.
        let rhs: Row = std::array::from_fn(|i| i as f64 + 0.5);
        assert_eq!(solve(&identity(), &rhs), Some(rhs));
    }

    #[test]
    fn solving_needs_pivoting_for_a_permutation() {
        // Hand-made: the reversal matrix has a zero on the diagonal everywhere.
        let matrix: Matrix =
            std::array::from_fn(|i| std::array::from_fn(|j| f64::from(i + j == 15)));
        let rhs: Row = std::array::from_fn(|i| i as f64);
        let solution = solve(&matrix, &rhs).unwrap();
        assert_eq!(solution, std::array::from_fn::<f64, 16, _>(|i| (15 - i) as f64));
    }

    #[test]
    fn solving_reproduces_a_known_solution() {
        // Hand-made: a diagonally dominant matrix times a known vector.
        let matrix: Matrix = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                if i == j { 1.0 } else { 0.01 * (((i * 7 + j * 3) % 5) as f64 - 2.0) }
            })
        });
        let known: Row = std::array::from_fn(|i| 0.5 + 0.03 * i as f64);
        let rhs: Row = matrix.map(|row| row.iter().zip(&known).map(|(a, b)| a * b).sum());
        let solution = solve(&matrix, &rhs).unwrap();
        for (found, expected) in solution.iter().zip(&known) {
            assert!((found - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn a_singular_matrix_has_no_solution() {
        // Hand-made: a zero row, then two equal rows.
        let mut matrix = identity();
        matrix[5] = [0.0; 16];
        assert_eq!(solve(&matrix, &[1.0; 16]), None);
        let mut matrix = identity();
        matrix[9] = matrix[3];
        assert_eq!(solve(&matrix, &[1.0; 16]), None);
        // A pivot below 1e-12 counts as zero.
        let mut matrix = identity();
        matrix[0][0] = 1e-13;
        assert_eq!(solve(&matrix, &[1.0; 16]), None);
    }
}
