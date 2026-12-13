//! Pure betting math. See docs/CONTRACT.md for the exact public API.
//! STUB — to be implemented.

pub fn american_to_decimal(_american: i32) -> f64 { todo!() }
pub fn decimal_to_american(_decimal: f64) -> i32 { todo!() }
pub fn implied_prob_american(_american: i32) -> f64 { todo!() }
pub fn implied_prob_decimal(_decimal: f64) -> f64 { todo!() }
pub fn prob_to_american(_p: f64) -> i32 { todo!() }
pub fn devig_multiplicative(_implied: &[f64]) -> Vec<f64> { todo!() }
pub fn devig_power(_implied: &[f64]) -> Vec<f64> { todo!() }
pub fn weighted_fair_probs(_markets: &[(Vec<f64>, f64)]) -> Option<Vec<f64>> { todo!() }
pub fn ev_pct(_decimal: f64, _fair_prob: f64) -> f64 { todo!() }
pub fn kelly_fraction(_decimal: f64, _fair_prob: f64) -> f64 { todo!() }
#[derive(Debug, Clone, PartialEq)]
pub struct Arb { pub profit_pct: f64, pub stake_fractions: Vec<f64> }
pub fn arbitrage(_decimals: &[f64]) -> Option<Arb> { todo!() }
pub fn round2(_x: f64) -> f64 { todo!() }
