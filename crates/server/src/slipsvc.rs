//! DFS slip builder wiring: turns EV-engine leg data into `slips` crate legs
//! and renders `/api/slips` (+ `.txt`). Pure functions, no I/O.

use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use serde::Serialize;
use slips::{Leg, SlipConfig, SlipRule};

use crate::catalog::builtin_book_title;
use crate::ev::{self, EvConfig, EvOpportunity};
use crate::model::RawEvent;

#[derive(Debug, Clone, Serialize)]
pub struct RuleOut {
    pub book: String,
    pub legs: usize,
    pub payouts: Vec<(usize, f64)>,
    pub breakeven_leg_prob: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlipLegOut {
    pub bet: String,
    pub player: Option<String>,
    pub market: String,
    pub point: Option<f64>,
    pub outcome: String,
    pub event: String,
    pub commence_time: DateTime<Utc>,
    pub fair_prob: f64,
    pub fair_american: i32,
    pub reference_count: usize,
    pub sharp_reference: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlipOut {
    pub book: String,
    pub book_title: String,
    pub entry_type: String,
    pub ev_pct: f64,
    pub hit_prob_all: f64,
    pub expected_return_multiple: f64,
    pub breakeven_leg_prob: f64,
    pub legs: Vec<SlipLegOut>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SlipsReport {
    pub generated_at: DateTime<Utc>,
    pub scan_age_secs: Option<i64>,
    pub rules: Vec<RuleOut>,
    pub slips: Vec<SlipOut>,
}

impl SlipsReport {
    /// Same report restricted to one book.
    pub fn for_book(&self, book: &str) -> Self {
        Self {
            generated_at: self.generated_at,
            scan_age_secs: self.scan_age_secs,
            rules: self.rules.iter().filter(|r| r.book == book).cloned().collect(),
            slips: self.slips.iter().filter(|s| s.book == book).cloned().collect(),
        }
    }
}

/// Per-book leg breakeven probabilities from the slip rules.
pub fn breakevens(rules: &[SlipRule]) -> HashMap<String, f64> {
    rules.iter().map(|r| (r.book.clone(), slips::leg_breakeven(r))).collect()
}

fn entry_type(r: &SlipRule) -> String {
    let power = r.payouts.iter().all(|(hits, _)| *hits == r.legs);
    format!("{}-pick {}", r.legs, if power { "power" } else { "flex" })
}

fn round_to(x: f64, dp: i32) -> f64 {
    let f = 10f64.powi(dp);
    (x * f).round() / f
}

/// Build slips from every DFS prop quote with a valid leave-one-out fair
/// probability (not just +EV legs). EV_TARGET_BOOKS (if configured) still
/// limits which DFS books get slips.
pub fn build_report<'a>(
    events: impl IntoIterator<Item = &'a RawEvent>,
    ev_cfg: &EvConfig,
    rules: &[SlipRule],
    slip_cfg: &SlipConfig,
    now: DateTime<Utc>,
) -> SlipsReport {
    let leg_cfg = EvConfig {
        min_ev_pct: f64::NEG_INFINITY,
        market: Some("props".into()),
        book_type: Some("dfs".into()),
        sport: None,
        book: None,
        ..ev_cfg.clone()
    };
    let opps: Vec<EvOpportunity> = ev::scan_opportunities(events, &leg_cfg, now);
    let by_id: HashMap<&str, &EvOpportunity> = opps.iter().map(|o| (o.id.as_str(), o)).collect();
    let legs: Vec<Leg> = opps
        .iter()
        .map(|o| Leg {
            id: o.id.clone(),
            book: o.book.clone(),
            event_id: o.event_id.clone(),
            player: o.player.clone(),
            market: o.market.clone(),
            bet: o.bet.clone(),
            fair_prob: o.fair_prob,
            insufficient_reference: o.insufficient_reference,
        })
        .collect();
    let built = slips::build_slips(&legs, rules, slip_cfg);
    let rule_of: HashMap<&str, &SlipRule> = rules.iter().map(|r| (r.book.as_str(), r)).collect();
    let slips = built
        .into_iter()
        .filter_map(|s| {
            let rule = rule_of.get(s.book.as_str())?;
            let legs: Vec<SlipLegOut> = s
                .legs
                .iter()
                .filter_map(|id| by_id.get(id.as_str()))
                .map(|o| SlipLegOut {
                    bet: o.bet.clone(),
                    player: o.player.clone(),
                    market: o.market.clone(),
                    point: o.point,
                    outcome: o.outcome.clone(),
                    event: o.event.clone(),
                    commence_time: o.commence_time,
                    fair_prob: o.fair_prob,
                    fair_american: o.fair_american,
                    reference_count: o.reference_count,
                    sharp_reference: o.sharp_reference,
                })
                .collect();
            let book_title = opps
                .iter()
                .find(|o| o.book == s.book)
                .map(|o| o.book_title.clone())
                .unwrap_or_else(|| builtin_book_title(&s.book).to_string());
            Some(SlipOut {
                book_title,
                entry_type: entry_type(rule),
                ev_pct: odds_math::round2(s.ev_pct),
                hit_prob_all: round_to(s.hit_prob_all, 4),
                expected_return_multiple: round_to(s.expected_return_multiple, 4),
                breakeven_leg_prob: round_to(s.breakeven_leg_prob, 4),
                book: s.book,
                legs,
            })
        })
        .collect();
    SlipsReport {
        generated_at: now,
        scan_age_secs: None,
        rules: rules
            .iter()
            .map(|r| RuleOut {
                book: r.book.clone(),
                legs: r.legs,
                payouts: r.payouts.clone(),
                breakeven_leg_prob: round_to(slips::leg_breakeven(r), 4),
            })
            .collect(),
        slips,
    }
}

/// Fixed-width text: one block per slip.
pub fn to_txt(r: &SlipsReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# OptimizedBets DFS slips  generated_at={}  slips={}  (payouts vary by state/promo: verify in your app)",
        r.generated_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        r.slips.len()
    );
    for rule in &r.rules {
        let pays: Vec<String> = rule.payouts.iter().map(|(h, m)| format!("{h}={m}x")).collect();
        let _ = writeln!(
            out,
            "# rule {:<14} {}-pick pays {:<12} leg breakeven {:.2}%",
            rule.book,
            rule.legs,
            pays.join(","),
            rule.breakeven_leg_prob * 100.0
        );
    }
    for s in &r.slips {
        let _ = writeln!(
            out,
            "{:>7.2}% EV  {:<14} {:<14} hit_all {:>6.2}%  return x{:.3}  leg_breakeven {:.2}%",
            s.ev_pct,
            s.book,
            s.entry_type,
            s.hit_prob_all * 100.0,
            s.expected_return_multiple,
            s.breakeven_leg_prob * 100.0
        );
        for l in &s.legs {
            let _ = writeln!(
                out,
                "          - {:<44} fair {:>6.2}% ({:>5})  refs {:<2} {:<5}  {}",
                l.bet,
                l.fair_prob * 100.0,
                if l.fair_american > 0 { format!("+{}", l.fair_american) } else { l.fair_american.to_string() },
                l.reference_count,
                if l.sharp_reference { "sharp" } else { "" },
                l.event
            );
        }
    }
    out
}
