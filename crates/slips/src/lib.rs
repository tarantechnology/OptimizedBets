//! DFS slip builder: pure functions, no I/O. See docs/CONTRACT.md.
//!
//! Legs are assumed independent; same-game / same-player legs are excluded
//! (when configured) so that assumption is not violated.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlipRule {
    pub book: String,
    pub legs: usize,
    /// (hits, multiplier). Power = only (legs, m); flex adds lower tiers.
    pub payouts: Vec<(usize, f64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Leg {
    pub id: String,
    pub book: String,
    pub event_id: String,
    pub player: Option<String>,
    pub market: String,
    pub bet: String,
    pub fair_prob: f64,
    pub insufficient_reference: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlipConfig {
    pub max_candidates_per_book: usize,
    pub top_n: usize,
    pub require_different_games: bool,
    pub allow_thin_reference: bool,
    pub min_slip_ev_pct: f64,
}

impl Default for SlipConfig {
    fn default() -> Self {
        Self {
            max_candidates_per_book: 15,
            top_n: 10,
            require_different_games: true,
            allow_thin_reference: false,
            min_slip_ev_pct: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slip {
    pub book: String,
    /// Leg ids.
    pub legs: Vec<String>,
    pub hit_prob_all: f64,
    pub ev_pct: f64,
    pub expected_return_multiple: f64,
    pub breakeven_leg_prob: f64,
}

/// Parse "book:legs:hits=mult[,hits=mult...];..." (whitespace tolerant).
pub fn parse_rules(s: &str) -> Result<Vec<SlipRule>, String> {
    let mut out = Vec::new();
    for seg in s.split(';') {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        let parts: Vec<&str> = seg.split(':').map(str::trim).collect();
        if parts.len() != 3 {
            return Err(format!("rule '{seg}': expected book:legs:hits=mult[,...]"));
        }
        let book = parts[0];
        if book.is_empty() {
            return Err(format!("rule '{seg}': empty book"));
        }
        let legs: usize = parts[1]
            .parse()
            .map_err(|_| format!("rule '{seg}': bad legs '{}'", parts[1]))?;
        if legs == 0 {
            return Err(format!("rule '{seg}': legs must be >= 1"));
        }
        let mut payouts: Vec<(usize, f64)> = Vec::new();
        for tier in parts[2].split(',') {
            let tier = tier.trim();
            if tier.is_empty() {
                continue;
            }
            let (h, m) = tier
                .split_once('=')
                .ok_or_else(|| format!("rule '{seg}': tier '{tier}' not hits=mult"))?;
            let hits: usize = h
                .trim()
                .parse()
                .map_err(|_| format!("rule '{seg}': bad hits '{}'", h.trim()))?;
            let mult: f64 = m
                .trim()
                .parse()
                .map_err(|_| format!("rule '{seg}': bad multiplier '{}'", m.trim()))?;
            if hits == 0 {
                return Err(format!("rule '{seg}': hits must be >= 1"));
            }
            if hits > legs {
                return Err(format!("rule '{seg}': hits {hits} > legs {legs}"));
            }
            if !mult.is_finite() || mult <= 0.0 {
                return Err(format!("rule '{seg}': multiplier must be positive"));
            }
            if payouts.iter().any(|(k, _)| *k == hits) {
                return Err(format!("rule '{seg}': duplicate tier for {hits} hits"));
            }
            payouts.push((hits, mult));
        }
        if !payouts.iter().any(|(k, _)| *k == legs) {
            return Err(format!("rule '{seg}': missing all-hit tier ({legs}={{mult}})"));
        }
        out.push(SlipRule { book: book.to_string(), legs, payouts });
    }
    Ok(out)
}

/// Expected value (fraction of stake) of an entry with independent leg probabilities.
pub fn entry_ev(probs: &[f64], rule: &SlipRule) -> f64 {
    // Poisson-binomial DP: dist[k] = P(exactly k hits).
    let mut dist = vec![0.0; probs.len() + 1];
    dist[0] = 1.0;
    for (i, &p) in probs.iter().enumerate() {
        for k in (0..=i + 1).rev() {
            let stay = dist[k] * (1.0 - p);
            let up = if k > 0 { dist[k - 1] * p } else { 0.0 };
            dist[k] = stay + up;
        }
    }
    let ret: f64 = rule
        .payouts
        .iter()
        .filter(|(k, _)| *k < dist.len())
        .map(|(k, m)| dist[*k] * m)
        .sum();
    ret - 1.0
}

/// Per-leg probability p such that an entry of `legs` identical legs has EV 0.
/// Returns 1.0 if even certain legs cannot break even.
pub fn leg_breakeven(rule: &SlipRule) -> f64 {
    let ev = |p: f64| entry_ev(&vec![p; rule.legs], rule);
    if ev(1.0) <= 0.0 {
        return 1.0;
    }
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if ev(mid) < 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

fn compatible(a: &Leg, b: &Leg, cfg: &SlipConfig) -> bool {
    if a.id == b.id {
        return false;
    }
    if let (Some(pa), Some(pb)) = (&a.player, &b.player) {
        if pa == pb {
            return false;
        }
    }
    if cfg.require_different_games && a.event_id == b.event_id {
        return false;
    }
    true
}

pub fn build_slips(legs: &[Leg], rules: &[SlipRule], cfg: &SlipConfig) -> Vec<Slip> {
    let mut out = Vec::new();
    for rule in rules {
        if rule.legs == 0 {
            continue;
        }
        let mut cands: Vec<&Leg> = legs
            .iter()
            .filter(|l| {
                l.book == rule.book
                    && l.fair_prob.is_finite()
                    && l.fair_prob > 0.0
                    && l.fair_prob < 1.0
                    && (cfg.allow_thin_reference || !l.insufficient_reference)
            })
            .collect();
        cands.sort_by(|a, b| {
            b.fair_prob
                .partial_cmp(&a.fair_prob)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        cands.truncate(cfg.max_candidates_per_book);
        let n = cands.len();
        let k = rule.legs;
        if n < k {
            continue;
        }
        let be = leg_breakeven(rule);
        let mut found: Vec<Slip> = Vec::new();
        let mut idx: Vec<usize> = (0..k).collect();
        loop {
            let ok = (0..k).all(|i| (i + 1..k).all(|j| compatible(cands[idx[i]], cands[idx[j]], cfg)));
            if ok {
                let probs: Vec<f64> = idx.iter().map(|&i| cands[i].fair_prob).collect();
                let ev = entry_ev(&probs, rule);
                let ev_pct = ev * 100.0;
                if ev_pct >= cfg.min_slip_ev_pct {
                    let mut ids: Vec<String> = idx.iter().map(|&i| cands[i].id.clone()).collect();
                    ids.sort();
                    found.push(Slip {
                        book: rule.book.clone(),
                        legs: ids,
                        hit_prob_all: probs.iter().product(),
                        ev_pct,
                        expected_return_multiple: ev + 1.0,
                        breakeven_leg_prob: be,
                    });
                }
            }
            // advance combination
            let mut i = k;
            loop {
                if i == 0 {
                    break;
                }
                i -= 1;
                if idx[i] != i + n - k {
                    idx[i] += 1;
                    for j in i + 1..k {
                        idx[j] = idx[j - 1] + 1;
                    }
                    i = usize::MAX;
                    break;
                }
            }
            if i != usize::MAX {
                break;
            }
        }
        found.sort_by(|a, b| {
            b.ev_pct
                .partial_cmp(&a.ev_pct)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.legs.cmp(&b.legs))
        });
        found.truncate(cfg.top_n);
        out.extend(found);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(s: &str) -> SlipRule {
        parse_rules(s).unwrap().remove(0)
    }

    fn leg(id: &str, ev: &str, player: Option<&str>, p: f64) -> Leg {
        Leg {
            id: id.into(),
            book: "b".into(),
            event_id: ev.into(),
            player: player.map(Into::into),
            market: "pts".into(),
            bet: id.into(),
            fair_prob: p,
            insufficient_reference: false,
        }
    }

    #[test]
    fn breakevens() {
        assert!((leg_breakeven(&rule("a:2:2=3")) - 0.57735).abs() < 1e-5);
        assert!((leg_breakeven(&rule("a:3:3=5")) - 0.58480).abs() < 1e-5);
        assert!((leg_breakeven(&rule("a:3:3=6")) - 0.55032).abs() < 1e-5);
    }

    #[test]
    fn flex_ev() {
        let r = rule("a:3:3=3,2=1");
        let ev = entry_ev(&[0.6, 0.6, 0.6], &r);
        assert!((ev - 0.08).abs() < 1e-12, "{ev}");
    }

    fn cfg() -> SlipConfig {
        SlipConfig::default()
    }

    #[test]
    fn same_game_excluded() {
        let legs = vec![
            leg("a", "e1", Some("A"), 0.7),
            leg("b", "e1", Some("B"), 0.7),
        ];
        let r = [rule("b:2:2=3")];
        assert!(build_slips(&legs, &r, &cfg()).is_empty());
        let mut c = cfg();
        c.require_different_games = false;
        assert_eq!(build_slips(&legs, &r, &c).len(), 1);
    }

    #[test]
    fn same_player_excluded() {
        let legs = vec![
            leg("over", "e1", Some("A"), 0.7),
            leg("under", "e2", Some("A"), 0.7),
        ];
        assert!(build_slips(&legs, &[rule("b:2:2=3")], &cfg()).is_empty());
        let legs = vec![leg("x", "e1", None, 0.7), leg("y", "e2", None, 0.7)];
        assert_eq!(build_slips(&legs, &[rule("b:2:2=3")], &cfg()).len(), 1);
    }

    #[test]
    fn thin_excluded() {
        let mut thin = leg("t", "e2", Some("B"), 0.9);
        thin.insufficient_reference = true;
        let legs = vec![leg("a", "e1", Some("A"), 0.7), thin];
        let r = [rule("b:2:2=3")];
        assert!(build_slips(&legs, &r, &cfg()).is_empty());
        let mut c = cfg();
        c.allow_thin_reference = true;
        assert_eq!(build_slips(&legs, &r, &c).len(), 1);
    }

    #[test]
    fn top_n_and_determinism() {
        let legs: Vec<Leg> = (0..6)
            .map(|i| leg(&format!("l{i}"), &format!("e{i}"), Some(&format!("P{i}")), 0.6 + i as f64 * 0.01))
            .collect();
        let r = [rule("b:2:2=3")];
        let mut c = cfg();
        c.top_n = 3;
        let s1 = build_slips(&legs, &r, &c);
        assert_eq!(s1.len(), 3);
        assert!(s1.windows(2).all(|w| w[0].ev_pct >= w[1].ev_pct));
        assert_eq!(s1[0].legs, vec!["l4".to_string(), "l5".to_string()]);
        let mut rev = legs.clone();
        rev.reverse();
        assert_eq!(s1, build_slips(&rev, &r, &c));
        // ties: equal probs -> lexicographic ids
        let ties: Vec<Leg> = (0..4)
            .map(|i| leg(&format!("t{i}"), &format!("e{i}"), Some(&format!("P{i}")), 0.7))
            .collect();
        let s = build_slips(&ties, &r, &c);
        assert_eq!(s[0].legs, vec!["t0".to_string(), "t1".to_string()]);
        assert!(s[0].ev_pct > 0.0);
    }

    #[test]
    fn min_ev_filters() {
        let legs = vec![leg("a", "e1", Some("A"), 0.5), leg("b", "e2", Some("B"), 0.5)];
        assert!(build_slips(&legs, &[rule("b:2:2=3")], &cfg()).is_empty());
    }

    #[test]
    fn parse_ok_and_errors() {
        let r = parse_rules(" underdog : 2 : 2=3 ; pick6:3:3=3, 2=1 ;").unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].payouts, vec![(3, 3.0), (2, 1.0)]);
        for bad in [
            "a:x:2=3",
            "a:0:1=3",
            "a:2:3=3",
            "a:3:2=1",
            "a:2:2=0",
            "a:2:2=-1",
            "a:2:2=abc",
            "a:2",
            "a:2:2",
        ] {
            assert!(parse_rules(bad).is_err(), "{bad}");
        }
    }
}
