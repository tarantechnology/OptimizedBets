//! Pure betting math (no I/O, std only). See docs/CONTRACT.md for the API.

/// Sentinel returned by [`decimal_to_american`] for invalid decimal odds
/// (`<= 1.0`, NaN) and as the saturation bound for extreme favourites.
pub const AMERICAN_INVALID: i32 = -100_000;

/// Convert American odds to decimal odds. `+150 -> 2.5`, `-200 -> 1.5`.
/// A value of 0 (invalid) is treated as even money (2.0).
#[inline]
pub fn american_to_decimal(american: i32) -> f64 {
    let a = american as f64;
    if american > 0 {
        1.0 + a / 100.0
    } else if american < 0 {
        1.0 + 100.0 / -a
    } else {
        2.0
    }
}

/// Convert decimal odds to American odds, rounded to the nearest integer.
///
/// `d >= 2.0` gives `+round((d-1)*100)`, otherwise `-round(100/(d-1))`.
/// The result is never in `(-100, 100)` (values rounding into that band clamp
/// to +/-100). Invalid input (`d <= 1.0` or NaN) returns [`AMERICAN_INVALID`]
/// (-100000); results with magnitude beyond 100000 saturate there too.
#[inline]
pub fn decimal_to_american(decimal: f64) -> i32 {
    if decimal.is_nan() || decimal <= 1.0 {
        return AMERICAN_INVALID;
    }
    let b = decimal - 1.0;
    if decimal >= 2.0 {
        let v = (b * 100.0).round().min(1.0e9);
        (v as i32).max(100)
    } else {
        let v = (100.0 / b).round().min(-(AMERICAN_INVALID as f64));
        -(v as i32).max(100)
    }
}

/// Implied probability (with vig) of American odds: `1 / decimal`.
#[inline]
pub fn implied_prob_american(american: i32) -> f64 {
    1.0 / american_to_decimal(american)
}

/// Implied probability of decimal odds: `1 / d`. Returns 1.0 if `d <= 1.0`
/// or NaN (a certain outcome) so callers never see inf/NaN.
#[inline]
pub fn implied_prob_decimal(decimal: f64) -> f64 {
    if decimal.is_nan() || decimal <= 1.0 {
        1.0
    } else {
        1.0 / decimal
    }
}

/// Convert a probability to American odds. `p` is clamped to
/// `[1e-6, 1 - 1e-6]` (NaN is treated as 0.5), so this never panics.
#[inline]
pub fn prob_to_american(p: f64) -> i32 {
    let p = if p.is_nan() { 0.5 } else { p.clamp(1e-6, 1.0 - 1e-6) };
    decimal_to_american(1.0 / p)
}

/// Remove the vig proportionally: `p_i / sum(p)`. If the sum is not positive
/// and finite, a vector of zeros is returned.
pub fn devig_multiplicative(implied: &[f64]) -> Vec<f64> {
    let sum: f64 = implied.iter().sum();
    if !(sum.is_finite() && sum > 0.0) {
        return vec![0.0; implied.len()];
    }
    implied.iter().map(|p| p / sum).collect()
}

/// Remove the vig with the power method: find `k` with `sum(p_i^k) = 1` by
/// bisection and return `p_i^k`. Handles overround (`k > 1`) and underround
/// (`k < 1`). Inputs are clamped into `(0, 1]`; with fewer than 2 outcomes or
/// a non-positive sum it falls back to [`devig_multiplicative`].
pub fn devig_power(implied: &[f64]) -> Vec<f64> {
    if implied.len() < 2 || implied.iter().any(|p| !p.is_finite()) {
        return devig_multiplicative(implied);
    }
    let ps: Vec<f64> = implied.iter().map(|p| p.clamp(1e-12, 1.0)).collect();
    let f = |k: f64| ps.iter().map(|p| p.powf(k)).sum::<f64>() - 1.0;
    // f is non-increasing in k; f(0) = n - 1 >= 1 > 0. Find hi with f(hi) <= 0.
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    while f(hi) > 0.0 && hi < 1.0e6 {
        lo = hi;
        hi *= 2.0;
    }
    if f(hi) > 0.0 {
        // e.g. several outcomes at p = 1: no solution; fall back.
        return devig_multiplicative(implied);
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if f(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 1e-15 {
            break;
        }
    }
    let k = 0.5 * (lo + hi);
    ps.iter().map(|p| p.powf(k)).collect()
}

/// Weighted consensus fair probabilities.
///
/// Each entry is `(implied probs for all outcomes of one book, weight)`. Each
/// entry is devigged multiplicatively, then a weighted mean is taken per
/// outcome and renormalised to sum to 1.
///
/// Behaviour: the outcome count is taken from the first usable entry (non-empty,
/// weight finite and > 0, positive prob sum). Entries with a different length,
/// non-positive weight, or unusable probs are skipped. Returns `None` if the
/// input is empty, total weight is <= 0, or no valid entry remains.
pub fn weighted_fair_probs(markets: &[(Vec<f64>, f64)]) -> Option<Vec<f64>> {
    let n = markets
        .iter()
        .find(|(p, w)| !p.is_empty() && w.is_finite() && *w > 0.0)?
        .0
        .len();
    let mut acc = vec![0.0; n];
    let mut total = 0.0;
    for (probs, w) in markets {
        if probs.len() != n || !w.is_finite() || *w <= 0.0 {
            continue;
        }
        let sum: f64 = probs.iter().sum();
        if !(sum.is_finite() && sum > 0.0) {
            continue;
        }
        for (a, p) in acc.iter_mut().zip(probs) {
            *a += w * p / sum;
        }
        total += w;
    }
    if total <= 0.0 {
        return None;
    }
    let s: f64 = acc.iter().sum();
    if !(s.is_finite() && s > 0.0) {
        return None;
    }
    Some(acc.into_iter().map(|a| a / s).collect())
}

/// Expected value in percent of a bet at `decimal` odds given `fair_prob`:
/// `(fair_prob * decimal - 1) * 100`.
#[inline]
pub fn ev_pct(decimal: f64, fair_prob: f64) -> f64 {
    (fair_prob * decimal - 1.0) * 100.0
}

/// Full Kelly stake fraction `(b*p - q)/b` with `b = decimal - 1`, `q = 1 - p`.
/// Clamped to `>= 0`; returns 0 if `b <= 0` or inputs are NaN.
#[inline]
pub fn kelly_fraction(decimal: f64, fair_prob: f64) -> f64 {
    let b = decimal - 1.0;
    if b.is_nan() || fair_prob.is_nan() || b <= 0.0 {
        return 0.0;
    }
    ((b * fair_prob - (1.0 - fair_prob)) / b).max(0.0)
}

/// A two-or-more-way arbitrage opportunity.
#[derive(Debug, Clone, PartialEq)]
pub struct Arb {
    /// Guaranteed profit as a percentage of total stake.
    pub profit_pct: f64,
    /// Fraction of the bankroll to place on each outcome (sums to 1).
    pub stake_fractions: Vec<f64>,
}

/// Detect arbitrage across the best decimal price of each outcome.
/// `Some` only if the slice is non-empty, every `d_i > 1` and
/// `sum(1/d_i) < 1`. `profit_pct = (1/sum - 1) * 100`;
/// `stake_fractions_i = (1/d_i) / sum`.
pub fn arbitrage(decimals: &[f64]) -> Option<Arb> {
    if decimals.is_empty() || decimals.iter().any(|d| d.is_nan() || *d <= 1.0) {
        return None;
    }
    let sum: f64 = decimals.iter().map(|d| 1.0 / d).sum();
    if !(sum.is_finite() && sum < 1.0) {
        return None;
    }
    Some(Arb {
        profit_pct: (1.0 / sum - 1.0) * 100.0,
        stake_fractions: decimals.iter().map(|d| (1.0 / d) / sum).collect(),
    })
}

/// Round to 2 decimal places (half away from zero). Non-finite passes through.
#[inline]
pub fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[test]
    fn a2d_basic() {
        close(american_to_decimal(150), 2.5);
        close(american_to_decimal(-200), 1.5);
        close(american_to_decimal(100), 2.0);
        close(american_to_decimal(-100), 2.0);
        close(american_to_decimal(-10000), 1.01);
        close(american_to_decimal(5000), 51.0);
        close(american_to_decimal(0), 2.0);
    }

    #[test]
    fn d2a_basic() {
        assert_eq!(decimal_to_american(2.5), 150);
        assert_eq!(decimal_to_american(1.5), -200);
        assert_eq!(decimal_to_american(2.0), 100);
        assert_eq!(decimal_to_american(1.01), -10000);
        assert_eq!(decimal_to_american(51.0), 5000);
        assert_eq!(decimal_to_american(1.909), -110);
    }

    #[test]
    fn d2a_never_in_dead_band() {
        let mut d = 1.0001;
        while d < 5.0 {
            let a = decimal_to_american(d);
            assert!(a <= -100 || a >= 100, "d={d} a={a}");
            d += 0.0007;
        }
        assert_eq!(decimal_to_american(1.9999), -100);
    }

    #[test]
    fn d2a_invalid() {
        assert_eq!(decimal_to_american(1.0), AMERICAN_INVALID);
        assert_eq!(decimal_to_american(0.5), AMERICAN_INVALID);
        assert_eq!(decimal_to_american(-3.0), AMERICAN_INVALID);
        assert_eq!(decimal_to_american(f64::NAN), AMERICAN_INVALID);
        assert_eq!(decimal_to_american(1.0 + 1e-12), AMERICAN_INVALID);
        assert!(decimal_to_american(f64::INFINITY) >= 100);
    }

    #[test]
    fn roundtrip() {
        for a in [-10000, -1000, -250, -110, 100, 105, 150, 400, 5000] {
            assert_eq!(decimal_to_american(american_to_decimal(a)), a);
        }
    }

    #[test]
    fn implied() {
        close(implied_prob_american(100), 0.5);
        close(implied_prob_american(-200), 2.0 / 3.0);
        close(implied_prob_american(-10000), 1.0 / 1.01);
        close(implied_prob_american(5000), 1.0 / 51.0);
        close(implied_prob_decimal(4.0), 0.25);
        close(implied_prob_decimal(1.0), 1.0);
        close(implied_prob_decimal(f64::NAN), 1.0);
    }

    #[test]
    fn p2a() {
        assert_eq!(prob_to_american(0.5), 100);
        assert_eq!(prob_to_american(0.75), -300);
        assert_eq!(prob_to_american(0.25), 300);
        assert_eq!(prob_to_american(0.0), prob_to_american(1e-6));
        assert!(prob_to_american(1.0) <= -100);
        assert!(prob_to_american(-5.0) >= 100);
        assert!(prob_to_american(2.0) <= -100);
        assert!(prob_to_american(f64::NAN).abs() >= 100);
        let a = prob_to_american(0.999_999_9);
        assert!((AMERICAN_INVALID..=-100).contains(&a));
    }

    #[test]
    fn mult_devig() {
        let p = devig_multiplicative(&[0.5238095, 0.5238095]);
        close(p[0], 0.5);
        close(p.iter().sum::<f64>(), 1.0);
        let p = devig_multiplicative(&[0.5, 0.3, 0.3]);
        close(p.iter().sum::<f64>(), 1.0);
        close(p[0], 0.5 / 1.1);
        assert_eq!(devig_multiplicative(&[]), Vec::<f64>::new());
        assert_eq!(devig_multiplicative(&[0.0, 0.0]), vec![0.0, 0.0]);
    }

    #[test]
    fn power_devig_sums_to_one() {
        for v in [
            vec![0.5238, 0.5238],
            vec![0.9091, 0.1250],
            vec![0.4, 0.35, 0.3],
            vec![0.0099, 0.9999],
            vec![0.45, 0.45], // underround
            vec![0.3, 0.3, 0.3],
            vec![0.7, 0.4, 0.05],
        ] {
            let q = devig_power(&v);
            close(q.iter().sum::<f64>(), 1.0);
            assert!(q.iter().all(|x| (0.0..=1.0).contains(x)));
        }
    }

    #[test]
    fn power_devig_properties() {
        let q = devig_power(&[0.5238, 0.5238]);
        close(q[0], 0.5);
        // favourite-longshot: power method shrinks longshot more than multiplicative
        let v = [0.9091, 0.1250];
        let pw = devig_power(&v);
        let mu = devig_multiplicative(&v);
        assert!(pw[1] < mu[1]);
        assert!(pw[0] > pw[1]);
        // already fair stays fair
        let f = devig_power(&[0.6, 0.4]);
        close(f[0], 0.6);
        // degenerate
        assert_eq!(devig_power(&[]), Vec::<f64>::new());
        close(devig_power(&[0.7])[0], 1.0);
        assert!(devig_power(&[f64::NAN, 0.5]).len() == 2);
        assert!(devig_power(&[1.0, 1.0]).iter().all(|x| x.is_finite()));
    }

    #[test]
    fn weighted_basic() {
        let m = vec![
            (vec![0.5238095, 0.5238095], 1.0),
            (vec![0.6, 0.45], 3.0),
        ];
        let p = weighted_fair_probs(&m).unwrap();
        close(p.iter().sum::<f64>(), 1.0);
        let b = devig_multiplicative(&[0.6, 0.45]);
        close(p[0], (0.5 + 3.0 * b[0]) / 4.0);
    }

    #[test]
    fn weighted_edges() {
        assert!(weighted_fair_probs(&[]).is_none());
        assert!(weighted_fair_probs(&[(vec![0.5, 0.5], 0.0)]).is_none());
        assert!(weighted_fair_probs(&[(vec![0.5, 0.5], -1.0)]).is_none());
        assert!(weighted_fair_probs(&[(vec![], 1.0)]).is_none());
        // mismatched entry skipped
        let p = weighted_fair_probs(&[
            (vec![0.55, 0.55], 1.0),
            (vec![0.4, 0.3, 0.4], 5.0),
            (vec![0.55, 0.55], 1.0),
        ])
        .unwrap();
        assert_eq!(p.len(), 2);
        close(p[0], 0.5);
        // zero-weight entry doesn't set the length
        let p = weighted_fair_probs(&[(vec![0.5, 0.3, 0.3], 0.0), (vec![0.55, 0.55], 1.0)])
            .unwrap();
        assert_eq!(p.len(), 2);
        // all-zero probs are skipped
        assert!(weighted_fair_probs(&[(vec![0.0, 0.0], 1.0)]).is_none());
    }

    #[test]
    fn weighted_three_way() {
        let p = weighted_fair_probs(&[(vec![0.45, 0.30, 0.30], 2.0), (vec![0.5, 0.28, 0.3], 1.0)])
            .unwrap();
        assert_eq!(p.len(), 3);
        close(p.iter().sum::<f64>(), 1.0);
    }

    #[test]
    fn ev() {
        close(ev_pct(2.0, 0.5), 0.0);
        close(ev_pct(2.1, 0.5), 5.0);
        close(ev_pct(1.9, 0.5), -5.0);
        close(ev_pct(51.0, 0.02), 2.0);
        close(ev_pct(1.01, 0.99), (0.99 * 1.01 - 1.0) * 100.0);
    }

    #[test]
    fn kelly() {
        close(kelly_fraction(2.0, 0.5), 0.0);
        close(kelly_fraction(2.0, 0.6), 0.2);
        close(kelly_fraction(2.0, 0.4), 0.0);
        close(kelly_fraction(3.0, 0.5), 0.25);
        assert_eq!(kelly_fraction(1.0, 0.9), 0.0);
        assert_eq!(kelly_fraction(0.5, 0.9), 0.0);
        assert_eq!(kelly_fraction(f64::NAN, 0.5), 0.0);
        close(kelly_fraction(51.0, 0.05), (50.0 * 0.05 - 0.95) / 50.0);
        close(kelly_fraction(1.01, 1.0), 1.0);
    }

    #[test]
    fn arb_present() {
        let a = arbitrage(&[2.1, 2.1]).unwrap();
        close(a.profit_pct, (1.0 / (2.0 / 2.1) - 1.0) * 100.0);
        close(a.stake_fractions.iter().sum::<f64>(), 1.0);
        close(a.stake_fractions[0], 0.5);
        let a = arbitrage(&[3.0, 4.0, 5.0]).unwrap();
        close(a.stake_fractions.iter().sum::<f64>(), 1.0);
        assert!(a.profit_pct > 0.0);
        // equal payout across stakes
        let pay: Vec<f64> = a
            .stake_fractions
            .iter()
            .zip([3.0, 4.0, 5.0])
            .map(|(s, d)| s * d)
            .collect();
        close(pay[0], pay[1]);
        close(pay[1], pay[2]);
    }

    #[test]
    fn arb_absent() {
        assert!(arbitrage(&[]).is_none());
        assert!(arbitrage(&[1.909, 1.909]).is_none());
        assert!(arbitrage(&[2.0, 2.0]).is_none()); // sum == 1 exactly
        assert!(arbitrage(&[1.0, 100.0]).is_none());
        assert!(arbitrage(&[0.5, 100.0]).is_none());
        assert!(arbitrage(&[f64::NAN, 5.0]).is_none());
        assert!(arbitrage(&[1.5, 1.5, 1.5]).is_none());
    }

    #[test]
    fn rounding() {
        close(round2(1.234), 1.23);
        close(round2(1.235_1), 1.24);
        close(round2(-1.236), -1.24);
        close(round2(0.0), 0.0);
        assert!(round2(f64::NAN).is_nan());
        assert!(round2(f64::INFINITY).is_infinite());
    }
}
