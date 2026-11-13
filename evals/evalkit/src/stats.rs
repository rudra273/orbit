//! Means with 95% percentile-bootstrap intervals, and percentiles.

use crate::Rng;

const RESAMPLES: usize = 2_000;

/// Mean and 95% interval, as (mean, low, high). Fixed seed, so a rerun prints the same interval.
pub fn mean_ci(values: &[f64]) -> (f64, f64, f64) {
    if values.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    let mut rng = Rng::new(0x5eed);
    let mut means: Vec<f64> = (0..RESAMPLES)
        .map(|_| (0..n).map(|_| values[rng.below(n)]).sum::<f64>() / n as f64)
        .collect();
    means.sort_by(f64::total_cmp);
    (mean, means[RESAMPLES * 25 / 1000], means[RESAMPLES * 975 / 1000])
}

/// The `p`-th percentile (0–100) by nearest rank.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[rank.min(sorted.len()) - 1]
}

/// "0.812 [0.740–0.871]".
pub fn fmt_ci(values: &[f64]) -> String {
    let (m, lo, hi) = mean_ci(values);
    if m.is_nan() {
        "–".into()
    } else {
        format!("{m:.3} [{lo:.3}–{hi:.3}]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_contains_the_mean_and_percentiles_use_nearest_rank() {
        let v: Vec<f64> = (0..100).map(|i| f64::from(i % 2)).collect();
        let (m, lo, hi) = mean_ci(&v);
        assert!(lo < m && m < hi && (m - 0.5).abs() < 1e-9);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 50.0), 2.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 95.0), 4.0);
    }
}
