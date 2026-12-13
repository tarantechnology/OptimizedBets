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
    pub link: Option<String>,
    pub link_kind: Option<&'static str>,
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
    /// The link shared by every leg, else the book's app URL (else null).
    pub link: Option<String>,
    pub link_kind: Option<&'static str>,
}

/// Slip-level link: the legs' common link if they all share one, else the
/// book's app URL.
pub fn slip_link(book: &str, legs: &[SlipLegOut]) -> (Option<String>, Option<&'static str>) {
    if let Some(first) = legs.first().and_then(|l| l.link.as_ref()) {
        if legs.iter().all(|l| l.link.as_ref() == Some(first)) {
            return (Some(first.clone()), legs[0].link_kind);
        }
    }
    match ev::app_link(book) {
        Some(u) => (Some(u.to_string()), Some("app")),
        None => (None, None),
    }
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
    let built = diverse_slips(&legs, rules, slip_cfg);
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
                    link: o.link.clone(),
                    link_kind: o.link_kind,
                })
                .collect();
            let book_title = opps
                .iter()
                .find(|o| o.book == s.book)
                .map(|o| o.book_title.clone())
                .unwrap_or_else(|| builtin_book_title(&s.book).to_string());
            let (link, link_kind) = slip_link(&s.book, &legs);
            Some(SlipOut {
                link,
                link_kind,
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

/// Legs per event kept before the per-book candidate cap.
pub const LEGS_PER_EVENT: usize = 3;
/// Max returned slips (per book) any single leg may appear in.
pub const MAX_SLIPS_PER_LEG: usize = 3;

/// `slips::build_slips` with candidate/result diversity:
/// 1. per book, keep only the top LEGS_PER_EVENT legs (by fair prob) of each
///    event before the `max_candidates_per_book` cap, so one game with many
///    props can't fill every candidate slot;
/// 2. build all qualifying slips, then greedily keep the best ones such that
///    no leg appears in more than MAX_SLIPS_PER_LEG of a book's slips
///    (up to `top_n` per book).
pub fn diverse_slips(legs: &[Leg], rules: &[SlipRule], cfg: &SlipConfig) -> Vec<slips::Slip> {
    let eligible = |l: &Leg| {
        l.fair_prob.is_finite()
            && l.fair_prob > 0.0
            && l.fair_prob < 1.0
            && (cfg.allow_thin_reference || !l.insufficient_reference)
    };
    let mut pool: Vec<Leg> = Vec::new();
    let mut books: Vec<&str> = rules.iter().map(|r| r.book.as_str()).collect();
    books.sort_unstable();
    books.dedup();
    for book in books {
        let mut cands: Vec<&Leg> = legs.iter().filter(|l| l.book == book && eligible(l)).collect();
        cands.sort_by(|a, b| b.fair_prob.total_cmp(&a.fair_prob).then_with(|| a.id.cmp(&b.id)));
        let mut per_event: HashMap<&str, usize> = HashMap::new();
        let mut kept = 0;
        for l in cands {
            if kept >= cfg.max_candidates_per_book {
                break;
            }
            let n = per_event.entry(l.event_id.as_str()).or_default();
            if *n >= LEGS_PER_EVENT {
                continue;
            }
            *n += 1;
            kept += 1;
            pool.push(l.clone());
        }
    }
    let all_cfg = SlipConfig { top_n: usize::MAX, ..cfg.clone() };
    let built = slips::build_slips(&pool, rules, &all_cfg); // sorted by EV desc per book
    let mut out = Vec::new();
    let mut per_book: HashMap<String, (usize, HashMap<String, usize>)> = HashMap::new();
    for s in built {
        let (count, uses) = per_book.entry(s.book.clone()).or_default();
        if *count >= cfg.top_n || s.legs.iter().any(|id| uses.get(id).copied().unwrap_or(0) >= MAX_SLIPS_PER_LEG) {
            continue;
        }
        for id in &s.legs {
            *uses.entry(id.clone()).or_default() += 1;
        }
        *count += 1;
        out.push(s);
    }
    out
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
            "{:>7.2}% EV  {:<14} {:<14} hit_all {:>6.2}%  return x{:.3}  leg_breakeven {:.2}%  {}",
            s.ev_pct,
            s.book,
            s.entry_type,
            s.hit_prob_all * 100.0,
            s.expected_return_multiple,
            s.breakeven_leg_prob * 100.0,
            s.link.as_deref().unwrap_or("")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn leg(id: &str, event: &str, p: f64) -> Leg {
        Leg {
            id: id.into(),
            book: "underdog".into(),
            event_id: event.into(),
            player: Some(id.into()),
            market: "player_points".into(),
            bet: id.into(),
            fair_prob: p,
            insufficient_reference: false,
        }
    }

    #[test]
    fn slip_candidates_and_results_are_diverse() {
        // event A has 10 strong legs, events B..F weaker ones
        let mut legs: Vec<Leg> = (0..10).map(|i| leg(&format!("a{i}"), "A", 0.70 - i as f64 * 0.001)).collect();
        for (j, e) in ["B", "C", "D", "E", "F"].iter().enumerate() {
            for i in 0..3 {
                legs.push(leg(&format!("{e}{i}"), e, 0.62 - j as f64 * 0.002 - i as f64 * 0.001));
            }
        }
        let rules = vec![SlipRule { book: "underdog".into(), legs: 2, payouts: vec![(2, 3.0)] }];
        let cfg = SlipConfig { min_slip_ev_pct: f64::NEG_INFINITY, require_different_games: true, ..SlipConfig::default() };
        let out = diverse_slips(&legs, &rules, &cfg);
        assert_eq!(out.len(), cfg.top_n);
        let mut uses: HashMap<&str, usize> = HashMap::new();
        for s in &out {
            for id in &s.legs {
                *uses.entry(id.as_str()).or_default() += 1;
            }
        }
        assert!(uses.values().all(|n| *n <= MAX_SLIPS_PER_LEG), "{uses:?}");
        // only the top 3 legs of event A were candidates
        assert!(uses.keys().filter(|k| k.starts_with('a')).all(|k| ["a0", "a1", "a2"].contains(k)), "{uses:?}");
    }

    #[test]
    fn exclude_live_drops_started_event_legs() {
        use crate::model::{RawBook, RawMarket, RawOutcome};
        use chrono::{Duration, TimeZone};
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 20, 0, 0).unwrap();
        let fetched = now - Duration::minutes(1); // fetched while live: not stale
        let pb = |key: &str, player: &str, o: i32, u: i32| RawBook {
            key: key.into(),
            title: key.into(),
            last_update: fetched,
            link: None,
            sid: None,
            markets: vec![RawMarket {
                fetched_at: Some(fetched),
                ..RawMarket::new(
                    "player_points",
                    vec![
                        RawOutcome { description: Some(player.into()), ..RawOutcome::new("Over", o, Some(20.5)) },
                        RawOutcome { description: Some(player.into()), ..RawOutcome::new("Under", u, Some(20.5)) },
                    ],
                )
            }],
        };
        let ev = |id: &str, start: i64, player: &str| RawEvent {
            id: id.into(),
            sport_key: "basketball_nba".into(),
            sport_title: "NBA".into(),
            commence_time: now + Duration::minutes(start),
            home_team: format!("H{id}"),
            away_team: format!("A{id}"),
            books: vec![
                pb("draftkings", player, -200, 160),
                pb("fanduel", player, -200, 160),
                pb("underdog", player, -122, -122),
            ],
        };
        let events = [ev("live", -10, "P1"), ev("pre", 60, "P2")];
        let rules = vec![SlipRule { book: "underdog".into(), legs: 2, payouts: vec![(2, 3.0)] }];
        let sc = SlipConfig { min_slip_ev_pct: f64::NEG_INFINITY, allow_thin_reference: true, ..SlipConfig::default() };
        let allow_live = EvConfig { exclude_live: false, ..EvConfig::default() };
        let r = build_report(events.iter(), &allow_live, &rules, &sc, now);
        assert!(!r.slips.is_empty(), "both games usable when live is allowed");
        assert!(r.slips.iter().all(|sl| sl.legs.iter().any(|l| l.player.as_deref() == Some("P1"))));
        let r = build_report(events.iter(), &EvConfig::default(), &rules, &sc, now);
        assert!(r.slips.is_empty(), "started event's legs dropped under EXCLUDE_LIVE");
    }

    #[test]
    fn slip_link_common_else_app() {
        let leg = |link: Option<&str>| SlipLegOut {
            bet: "b".into(),
            player: None,
            market: "player_points".into(),
            point: None,
            outcome: "Over".into(),
            event: "e".into(),
            commence_time: Utc::now(),
            fair_prob: 0.6,
            fair_american: -150,
            reference_count: 2,
            sharp_reference: false,
            link: link.map(str::to_string),
            link_kind: link.map(|_| "event"),
        };
        let same = [leg(Some("https://u/x")), leg(Some("https://u/x"))];
        assert_eq!(slip_link("underdog", &same), (Some("https://u/x".into()), Some("event")));
        let mixed = [leg(Some("https://u/x")), leg(Some("https://u/y"))];
        assert_eq!(slip_link("underdog", &mixed), (Some("https://underdogfantasy.com/pick-em/higher-lower".into()), Some("app")));
        assert_eq!(slip_link("draftkings", &mixed), (None, None));
    }
}
