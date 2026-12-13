//! +EV engine (pure, deterministic, no I/O). Methodology per docs/CONTRACT.md
//! "GET /api/ev":
//!
//! 1. Exact-line matching: (event, market, exact line) groups; every offered line
//!    is a candidate.
//! 2. Fair probability is leave-one-out: the target book is never one of its own
//!    references. References are every other non-stale book quoting the complete
//!    outcome set at that exact line; each is devigged multiplicatively and the
//!    results are averaged with sharp books weighted `sharp_weight`.
//! 3. Push-possible lines (whole-number spreads/totals) and 2-way h2h in sports
//!    that can draw are excluded; stale quotes are excluded both as targets and
//!    references; `min_ref_books` is a hard filter.
//! 4. `target_books` only filters the output, never the references.

use std::collections::HashSet;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::catalog::builtin_book_title;
use crate::catalog::book_type;
use crate::model::{RawBook, RawEvent, RawMarket};

// ---------------------------------------------------------------------------
// config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct EvConfig {
    pub min_ev_pct: f64,
    pub min_ref_books: usize,
    pub recommended_ref_books: usize,
    pub stale_secs: i64,
    pub exclude_push_lines: bool,
    /// EXCLUDE_LIVE: events with `commence_time <= now` produce no EV rows,
    /// slip legs, arbs, best prices or per-cell EV (no live bets).
    pub exclude_live: bool,
    /// USER_STATE (lowercase), substituted for `{state}` in bet links.
    pub user_state: String,
    pub sharp_books: Vec<String>,
    pub sharp_weight: f64,
    /// Output allowlist (empty = all books, with `target_filter_configured: false`).
    pub target_books: Vec<String>,
    /// Breakeven per-pick win probability used to value DFS pick'em quotes.
    pub dfs_breakeven_prob: f64,
    /// Per-DFS-book leg breakeven (from SLIP_RULES); overrides the global one.
    pub dfs_breakevens: std::collections::HashMap<String, f64>,
    /// Optional query filters (output only).
    pub sport: Option<String>,
    /// Market key, or `props` for every player-prop market.
    pub market: Option<String>,
    pub book: Option<String>,
    pub book_type: Option<String>,
}

impl Default for EvConfig {
    fn default() -> Self {
        Self {
            min_ev_pct: 0.0,
            min_ref_books: 2,
            recommended_ref_books: 4,
            stale_secs: 300,
            exclude_push_lines: true,
            exclude_live: true,
            user_state: String::new(),
            sharp_books: ["pinnacle", "circasports", "betonlineag", "lowvig", "betcris"]
                .map(String::from)
                .to_vec(),
            sharp_weight: 3.0,
            target_books: Vec::new(),
            dfs_breakeven_prob: 0.5421,
            dfs_breakevens: Default::default(),
            sport: None,
            market: None,
            book: None,
            book_type: None,
        }
    }
}

impl EvConfig {
    pub fn is_sharp(&self, book: &str) -> bool {
        self.sharp_books.iter().any(|b| b == book)
    }
    fn weight(&self, book: &str) -> f64 {
        if self.is_sharp(book) {
            self.sharp_weight
        } else {
            1.0
        }
    }
    fn target_allowed(&self, book: &str) -> bool {
        (self.target_books.is_empty() || self.target_books.iter().any(|b| b == book))
            && self.book.as_deref().is_none_or(|b| b == book)
            && self.book_type.as_deref().is_none_or(|t| t == book_type(book))
    }

    fn market_allowed(&self, market: &str) -> bool {
        match self.market.as_deref() {
            None => true,
            Some("props") => is_prop_market(market),
            Some(m) => m == market,
        }
    }
    /// EXCLUDE_LIVE and the event has started.
    pub fn is_excluded_live(&self, ev: &RawEvent, now: DateTime<Utc>) -> bool {
        self.exclude_live && ev.commence_time <= now
    }

    pub fn params(&self) -> EvParams {
        EvParams {
            min_ev_pct: self.min_ev_pct,
            min_ref_books: self.min_ref_books,
            recommended_ref_books: self.recommended_ref_books,
            stale_secs: self.stale_secs,
            exclude_push_lines: self.exclude_push_lines,
            exclude_live: self.exclude_live,
            sharp_books: self.sharp_books.clone(),
            sharp_weight: self.sharp_weight,
            target_books: self.target_books.clone(),
            target_filter_configured: !self.target_books.is_empty(),
            dfs_breakeven_prob: self.dfs_breakeven_prob,
        }
    }

    /// Leg breakeven probability for a DFS book.
    pub fn dfs_breakeven(&self, book: &str) -> f64 {
        self.dfs_breakevens.get(book).copied().unwrap_or(self.dfs_breakeven_prob)
    }

    pub fn dfs_price_note(&self, book: &str) -> String {
        format!(
            "DFS pick'em: quoted price is indicative; EV is fair_prob vs breakeven win prob {:.4} per pick (real payout depends on entry type/multiplier; verify in your app)",
            self.dfs_breakeven(book)
        )
    }
}

pub const EXCHANGE_PRICE_NOTE: &str = "Exchange fees not included";

/// EV% for a target quote. DFS books are valued against the pick'em
/// breakeven probability instead of their (indicative) price.
pub fn target_ev_pct(cfg: &EvConfig, book: &str, american: i32, fair_prob: f64) -> f64 {
    if book_type(book) == "dfs" {
        odds_math::round2((fair_prob / cfg.dfs_breakeven(book) - 1.0) * 100.0)
    } else {
        odds_math::round2(odds_math::ev_pct(odds_math::american_to_decimal(american), fair_prob))
    }
}

// ---------------------------------------------------------------------------
// output types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct EvParams {
    pub min_ev_pct: f64,
    pub min_ref_books: usize,
    pub recommended_ref_books: usize,
    pub stale_secs: i64,
    pub exclude_push_lines: bool,
    pub exclude_live: bool,
    pub sharp_books: Vec<String>,
    pub sharp_weight: f64,
    pub target_books: Vec<String>,
    pub target_filter_configured: bool,
    pub dfs_breakeven_prob: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvReport {
    pub generated_at: DateTime<Utc>,
    /// Seconds between the last upstream scan and `generated_at`.
    pub scan_age_secs: Option<i64>,
    pub count: usize,
    pub params: EvParams,
    pub opportunities: Vec<EvOpportunity>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvOpportunity {
    pub id: String,
    pub sport: String,
    pub sport_title: String,
    pub event_id: String,
    pub event: String,
    pub home_team: String,
    pub away_team: String,
    pub commence_time: DateTime<Utc>,
    pub live: bool,
    pub market: String,
    pub market_label: String,
    pub outcome: String,
    /// Player name for props, else null.
    pub player: Option<String>,
    pub point: Option<f64>,
    pub bet: String,
    pub book: String,
    pub book_title: String,
    /// "sportsbook" | "exchange" | "dfs".
    pub book_type: String,
    /// Set for DFS books.
    pub price_note: Option<String>,
    pub offered_american: i32,
    pub offered_decimal: f64,
    pub offered_implied_prob: f64,
    pub fair_american: i32,
    pub fair_prob: f64,
    pub ev_pct: f64,
    /// Quarter Kelly %; null for DFS.
    pub kelly_pct: Option<f64>,
    pub reference_books: Vec<String>,
    pub reference_count: usize,
    pub sharp_reference: bool,
    pub insufficient_reference: bool,
    pub odds_timestamp: DateTime<Utc>,
    /// Deep link: outcome (betslip) > market > event (book) > app URL.
    pub link: Option<String>,
    /// "betslip" | "market" | "event" | "app" (null with no link).
    pub link_kind: Option<&'static str>,
}

// ---------------------------------------------------------------------------
// bet links
// ---------------------------------------------------------------------------

/// Fallback app URLs (used when the upstream gives no link).
pub const APP_LINKS: &[(&str, &str)] = &[
    ("prizepicks", "https://app.prizepicks.com/"),
    ("underdog", "https://underdogfantasy.com/pick-em/higher-lower"),
    ("pick6", "https://pick6.draftkings.com/"),
    ("fliff", "https://www.getfliff.com/"),
];

pub fn app_link(book: &str) -> Option<&'static str> {
    APP_LINKS.iter().find(|(k, _)| *k == book).map(|(_, u)| *u)
}

/// Replace `{state}` (case-insensitive) with `state`. Returns None if the
/// link needs a state and USER_STATE is not set (so the next fallback is used).
pub fn sub_state(url: &str, state: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if !lower.contains("{state}") {
        return Some(url.to_string());
    }
    if state.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(url.len());
    let mut i = 0;
    while let Some(j) = lower[i..].find("{state}") {
        out.push_str(&url[i..i + j]);
        out.push_str(state);
        i += j + "{state}".len();
    }
    out.push_str(&url[i..]);
    Some(out)
}

/// Best link for one selection: outcome link (betslip) > market link >
/// book/event link > built-in app URL. `{state}` -> USER_STATE.
pub fn resolve_link(
    book: &RawBook,
    market: &str,
    name: &str,
    player: Option<&str>,
    point: Option<f64>,
    state: &str,
) -> (Option<String>, Option<&'static str>) {
    let usable = |l: &Option<String>| l.as_deref().filter(|u| !u.trim().is_empty()).and_then(|u| sub_state(u.trim(), state));
    let same_point = |a: Option<f64>| match (a, point) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        (None, None) => true,
        _ => false,
    };
    for m in book.markets.iter().filter(|m| m.key == market) {
        let outcome = m
            .outcomes
            .iter()
            .find(|o| o.name == name && o.description.as_deref() == player && same_point(o.point))
            .or_else(|| m.outcomes.iter().find(|o| o.name == name && o.description.as_deref() == player));
        if let Some(l) = outcome.and_then(|o| usable(&o.link)) {
            return (Some(l), Some("betslip"));
        }
        if outcome.is_some() {
            if let Some(l) = usable(&m.link) {
                return (Some(l), Some("market"));
            }
        }
    }
    if let Some(l) = usable(&book.link) {
        return (Some(l), Some("event"));
    }
    match app_link(&book.key) {
        Some(u) => (Some(u.to_string()), Some("app")),
        None => (None, None),
    }
}

// ---------------------------------------------------------------------------
// market indexing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// No points (h2h); 2- or 3-way.
    Moneyline,
    /// Team sides with points; line keyed by the away (first) side's point.
    Spread,
    /// Over/Under at the same point.
    Total,
}

#[inline]
pub fn pkey(p: f64) -> i64 {
    (p * 100.0).round() as i64
}

#[inline]
fn neg(x: f64) -> f64 {
    if x == 0.0 {
        0.0
    } else {
        -x
    }
}

fn round_to(x: f64, dp: i32) -> f64 {
    let f = 10f64.powi(dp);
    (x * f).round() / f
}

/// Player-prop markets (matched per player).
pub fn is_prop_market(market: &str) -> bool {
    market.starts_with("player_")
}

/// Distinct players quoted in a market (sorted); `[None]` for game markets.
pub fn players<'a>(ev: &'a RawEvent, market: &str) -> Vec<Option<&'a str>> {
    let mut v: Vec<Option<&'a str>> = ev
        .books
        .iter()
        .flat_map(|b| b.markets.iter().filter(|m| m.key == market))
        .flat_map(|m| m.outcomes.iter().map(|o| o.description.as_deref()))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

pub fn can_draw(sport_key: &str) -> bool {
    sport_key.starts_with("soccer")
}

/// Line key for the canonical (slot 0) point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub key: i64,
    /// Slot-0 point (None for moneyline).
    pub point: Option<f64>,
}

/// Whether a quote must not be used as a price or a reference:
/// - stale: the book's `last_update` lagged its fetch by more than
///   `stale_secs`, or
/// - started: the event has started (`commence_time <= now`) but the quote was
///   fetched pregame (`fetched_at < commence_time`), i.e. it is a dead
///   pregame line. Quotes fetched while live are fine.
pub fn quote_stale(ev: &RawEvent, ts: DateTime<Utc>, m: &RawMarket, stale_secs: i64, now: DateTime<Utc>) -> bool {
    let fetched = m.fetched_at.unwrap_or(now);
    let lagged = (fetched - ts).num_seconds() > stale_secs;
    let dead_pregame = ev.commence_time <= now && fetched < ev.commence_time;
    lagged || dead_pregame
}

struct BookLines<'a> {
    book: &'a RawBook,
    stale: bool,
    /// Quote timestamp (market last_update, else book last_update).
    ts: DateTime<Utc>,
    /// (line, price per outcome slot)
    lines: Vec<(Line, Vec<Option<i32>>)>,
}

/// A single non-stale price.
#[derive(Debug, Clone, Copy)]
pub struct Quote<'a> {
    pub american: i32,
    pub book: &'a RawBook,
    pub ts: DateTime<Utc>,
}

/// One book's fair-probability references for a line.
#[derive(Debug, Clone)]
pub struct Fair<'a> {
    pub probs: Vec<f64>,
    pub refs: Vec<&'a str>,
    pub sharp: bool,
}

/// All books' quotes for one (event, market), grouped by exact line.
pub struct MarketIndex<'a> {
    pub shape: Shape,
    pub names: Vec<&'a str>,
    books: Vec<BookLines<'a>>,
}

impl<'a> MarketIndex<'a> {
    /// Build the index for (event, market[, player]). Returns None for markets
    /// we can't evaluate (e.g. 2-way h2h in a sport that can draw).
    pub fn new(
        ev: &'a RawEvent,
        market: &str,
        player: Option<&str>,
        stale_secs: i64,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let mut seen_books: Vec<&str> = Vec::new();
        let mut quoted: Vec<(&'a RawBook, &'a RawMarket)> = Vec::new();
        for b in &ev.books {
            if seen_books.contains(&b.key.as_str()) {
                continue; // dedupe duplicated books: first entry quoting the market wins
            }
            if let Some(m) = b.markets.iter().find(|m| m.key == market) {
                if m.outcomes.iter().any(|o| o.description.as_deref() == player) {
                    seen_books.push(&b.key);
                    quoted.push((b, m));
                }
            }
        }
        if quoted.is_empty() {
            return None;
        }
        let all_outcomes =
            || quoted.iter().flat_map(|(_, m)| m.outcomes.iter()).filter(|o| o.description.as_deref() == player);
        let prop = player.is_some() || is_prop_market(market);
        let shape = if prop {
            if all_outcomes().any(|o| o.point.is_some()) {
                Shape::Total
            } else {
                Shape::Moneyline
            }
        } else if market.starts_with("h2h") || all_outcomes().all(|o| o.point.is_none()) {
            Shape::Moneyline
        } else if market.starts_with("totals") || all_outcomes().all(|o| o.name == "Over" || o.name == "Under") {
            Shape::Total
        } else {
            Shape::Spread
        };
        let names: Vec<&'a str> = if prop {
            if all_outcomes().any(|o| o.name == "Over" || o.name == "Under") {
                vec!["Over", "Under"]
            } else {
                vec!["Yes", "No"]
            }
        } else {
            match shape {
                Shape::Moneyline => {
                    let has_draw = all_outcomes().any(|o| o.name == "Draw");
                    if can_draw(&ev.sport_key) && !has_draw {
                        return None;
                    }
                    let mut v = vec![ev.away_team.as_str(), ev.home_team.as_str()];
                    if has_draw {
                        v.push("Draw");
                    }
                    v
                }
                Shape::Spread => vec![ev.away_team.as_str(), ev.home_team.as_str()],
                Shape::Total => vec!["Over", "Under"],
            }
        };

        let books = quoted
            .into_iter()
            .map(|(b, m)| {
                let ts = m.last_update.unwrap_or(b.last_update);
                let stale = quote_stale(ev, ts, m, stale_secs, now);
                let mut lines: Vec<(Line, Vec<Option<i32>>)> = Vec::new();
                for o in m.outcomes.iter().filter(|o| o.description.as_deref() == player) {
                    let Some(slot) = names.iter().position(|n| *n == o.name) else { continue };
                    let line = match (shape, o.point) {
                        (Shape::Moneyline, _) => Line { key: 0, point: None },
                        (Shape::Spread, Some(p)) => {
                            let p0 = if slot == 0 { p } else { neg(p) };
                            Line { key: pkey(p0), point: Some(p0) }
                        }
                        (Shape::Total, Some(p)) => Line { key: pkey(p), point: Some(p) },
                        (_, None) => continue,
                    };
                    let idx = match lines.iter().position(|(l, _)| l.key == line.key) {
                        Some(i) => i,
                        None => {
                            lines.push((line, vec![None; names.len()]));
                            lines.len() - 1
                        }
                    };
                    // first quote wins on duplicates
                    lines[idx].1[slot].get_or_insert(o.price_american);
                }
                BookLines { book: b, stale, ts, lines }
            })
            .collect();
        Some(Self { shape, names, books })
    }

    /// Point of outcome `slot` on `line`.
    pub fn point_for(&self, line: &Line, slot: usize) -> Option<f64> {
        match self.shape {
            Shape::Moneyline => None,
            Shape::Spread => line.point.map(|p| if slot == 0 { p } else { neg(p) }),
            Shape::Total => line.point,
        }
    }

    /// Line key of a quote for outcome `slot` at `point`.
    pub fn line_of(&self, slot: usize, point: Option<f64>) -> Option<Line> {
        match (self.shape, point) {
            (Shape::Moneyline, _) => Some(Line { key: 0, point: None }),
            (Shape::Spread, Some(p)) => {
                let p0 = if slot == 0 { p } else { neg(p) };
                Some(Line { key: pkey(p0), point: Some(p0) })
            }
            (Shape::Total, Some(p)) => Some(Line { key: pkey(p), point: Some(p) }),
            _ => None,
        }
    }

    /// Lines excluded by EV_EXCLUDE_PUSH_LINES: whole numbers (a push is
    /// possible) and anything that is not a whole/half number (quarter /
    /// Asian lines settle as split bets, which the 2-way devig can't price).
    pub fn is_push_line(&self, line: &Line) -> bool {
        self.shape != Shape::Moneyline && (line.key % 100 == 0 || line.key % 50 != 0)
    }

    /// Distinct lines across all books, sorted.
    pub fn lines(&self) -> Vec<Line> {
        let mut v: Vec<Line> = Vec::new();
        for b in &self.books {
            for (l, _) in &b.lines {
                if !v.iter().any(|x| x.key == l.key) {
                    v.push(*l);
                }
            }
        }
        v.sort_by_key(|l| l.key);
        v
    }

    /// Non-stale price of `book` for `slot` on `line`.
    pub fn quote(&self, book: &str, line: &Line, slot: usize) -> Option<Quote<'a>> {
        let b = self.books.iter().find(|b| b.book.key == book && !b.stale)?;
        let (_, prices) = b.lines.iter().find(|(l, _)| l.key == line.key)?;
        prices[slot].map(|american| Quote { american, book: b.book, ts: b.ts })
    }

    /// Every quote (stale included, flagged) for `slot` on `line`, index order.
    pub fn all_quotes(&self, line: &Line, slot: usize) -> Vec<(Quote<'a>, bool)> {
        self.books
            .iter()
            .filter_map(|b| {
                let (_, prices) = b.lines.iter().find(|(l, _)| l.key == line.key)?;
                prices[slot].map(|american| (Quote { american, book: b.book, ts: b.ts }, b.stale))
            })
            .collect()
    }

    /// Weighted multiplicative-devig fair probabilities on `line` from every
    /// non-stale book with a complete market there, excluding `exclude`.
    /// None if fewer than `min_refs` references.
    pub fn fair(&self, line: &Line, exclude: Option<&str>, min_refs: usize, cfg: &EvConfig) -> Option<Fair<'a>> {
        let mut markets: Vec<(Vec<f64>, f64)> = Vec::new();
        let mut refs: Vec<&'a str> = Vec::new();
        for b in &self.books {
            // DFS "prices" are indicative, so DFS books never serve as references.
            if b.stale || Some(b.book.key.as_str()) == exclude || book_type(&b.book.key) == "dfs" {
                continue;
            }
            let Some((_, prices)) = b.lines.iter().find(|(l, _)| l.key == line.key) else { continue };
            let implied: Option<Vec<f64>> =
                prices.iter().map(|p| p.map(odds_math::implied_prob_american)).collect();
            if let Some(implied) = implied {
                markets.push((implied, cfg.weight(&b.book.key)));
                refs.push(&b.book.key);
            }
        }
        if refs.len() < min_refs.max(1) {
            return None;
        }
        let probs = odds_math::weighted_fair_probs(&markets)?;
        let sharp = refs.iter().any(|r| cfg.is_sharp(r));
        Some(Fair { probs, refs, sharp })
    }

    pub fn book_keys(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.books.iter().map(|b| b.book.key.as_str())
    }
}

// ---------------------------------------------------------------------------
// scan
// ---------------------------------------------------------------------------

pub fn market_label(market: &str) -> String {
    let (base, alt) = match market.strip_suffix("_alternate") {
        Some(b) => (b, " (Alt)"),
        None => (market, ""),
    };
    let label = match base {
        "h2h" => "Moneyline".to_string(),
        "spreads" => "Spread".to_string(),
        "totals" => "Total".to_string(),
        "player_points" => "Points".to_string(),
        "player_rebounds" => "Rebounds".to_string(),
        "player_assists" => "Assists".to_string(),
        "player_threes" => "Threes".to_string(),
        "player_points_rebounds_assists" => "Pts+Reb+Ast".to_string(),
        "player_pass_yds" => "Pass Yards".to_string(),
        "player_pass_tds" => "Pass TDs".to_string(),
        "player_rush_yds" => "Rush Yards".to_string(),
        "player_reception_yds" => "Receiving Yards".to_string(),
        "player_receptions" => "Receptions".to_string(),
        "player_shots_on_goal" => "Shots on Goal".to_string(),
        "player_goals" => "Goals".to_string(),
        other => other
            .trim_start_matches("player_")
            .split('_')
            .map(|w| {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    format!("{label}{alt}")
}

/// Format a point: `-3.5`, `+3.5`, `220.5`, `3`.
pub fn fmt_point(p: f64, signed: bool) -> String {
    let body = if p.fract() == 0.0 { format!("{}", p as i64) } else { format!("{p}") };
    if signed && p > 0.0 {
        format!("+{body}")
    } else {
        body
    }
}

/// Human bet label: `Boston Celtics -3.5`, `Over 220.5`, `Away ML`,
/// `LeBron James Over 25.5 Points`.
pub fn bet_label(shape: Shape, market: &str, player: Option<&str>, outcome: &str, point: Option<f64>) -> String {
    if let Some(pl) = player {
        let pt = point.map(|p| format!(" {}", fmt_point(p, false))).unwrap_or_default();
        return format!("{pl} {outcome}{pt} {}", market_label(market));
    }
    match (shape, point) {
        (Shape::Moneyline, _) => outcome.to_string(),
        (Shape::Spread, Some(p)) => format!("{outcome} {}", fmt_point(p, true)),
        (_, Some(p)) => format!("{outcome} {}", fmt_point(p, false)),
        (_, None) => outcome.to_string(),
    }
}

/// Unsorted opportunities for `events`, all filters applied.
pub fn scan_opportunities<'a>(
    events: impl IntoIterator<Item = &'a RawEvent>,
    cfg: &EvConfig,
    now: DateTime<Utc>,
) -> Vec<EvOpportunity> {
    let mut out = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    for ev in events {
        if cfg.sport.as_deref().is_some_and(|s| s != "all" && s != ev.sport_key) {
            continue;
        }
        if cfg.is_excluded_live(ev, now) {
            continue; // no live bets
        }
        let mut markets: Vec<&str> =
            ev.books.iter().flat_map(|b| b.markets.iter().map(|m| m.key.as_str())).collect();
        markets.sort_unstable();
        markets.dedup();
        for market in markets {
            if !cfg.market_allowed(market) {
                continue;
            }
            for player in players(ev, market) {
            let Some(idx) = MarketIndex::new(ev, market, player, cfg.stale_secs, now) else { continue };
            for line in idx.lines() {
                if cfg.exclude_push_lines && idx.is_push_line(&line) {
                    continue;
                }
                for target in idx.book_keys() {
                    if !cfg.target_allowed(target) {
                        continue;
                    }
                    let mut fair: Option<Option<Fair>> = None; // lazily computed per target
                    for (slot, name) in idx.names.iter().enumerate() {
                        let Some(Quote { american, book, ts }) = idx.quote(target, &line, slot) else { continue };
                        let f = fair.get_or_insert_with(|| idx.fair(&line, Some(target), cfg.min_ref_books, cfg));
                        let Some(f) = f.as_ref() else { break };
                        let fp = f.probs[slot];
                        let dfs = book_type(target) == "dfs";
                        // DFS: value the pick against the breakeven probability.
                        let be = cfg.dfs_breakeven(target);
                        let (american, implied) = if dfs {
                            (odds_math::prob_to_american(be), be)
                        } else {
                            (american, odds_math::implied_prob_american(american))
                        };
                        let dec = if dfs { 1.0 / be } else { odds_math::american_to_decimal(american) };
                        let ev_pct = target_ev_pct(cfg, target, american, fp);
                        if ev_pct < cfg.min_ev_pct {
                            continue;
                        }
                        let point = idx.point_for(&line, slot);
                        let pt = point.map(|p| fmt_point(p, false)).unwrap_or_default();
                        let id = match player {
                            Some(pl) => format!("{}|{}|{}|{}|{}|{}", ev.id, market, pl, name, pt, target),
                            None => format!("{}|{}|{}|{}|{}", ev.id, market, name, pt, target),
                        };
                        let btype = book_type(target);
                        if !ids.insert(id.clone()) {
                            continue;
                        }
                        let ref_count = f.refs.len();
                        let link = resolve_link(book, market, name, player, point, &cfg.user_state);
                        out.push(EvOpportunity {
                            id,
                            sport: ev.sport_key.clone(),
                            sport_title: ev.sport_title.clone(),
                            event_id: ev.id.clone(),
                            event: format!("{} @ {}", ev.away_team, ev.home_team),
                            home_team: ev.home_team.clone(),
                            away_team: ev.away_team.clone(),
                            commence_time: ev.commence_time,
                            live: ev.commence_time <= now,
                            market: market.to_string(),
                            market_label: market_label(market),
                            outcome: (*name).to_string(),
                            player: player.map(str::to_string),
                            point,
                            bet: bet_label(idx.shape, market, player, name, point),
                            book: target.to_string(),
                            book_title: if book.title.is_empty() {
                                builtin_book_title(target).to_string()
                            } else {
                                book.title.clone()
                            },
                            book_type: btype.to_string(),
                            price_note: match btype {
                                "dfs" => Some(cfg.dfs_price_note(target)),
                                "exchange" => Some(EXCHANGE_PRICE_NOTE.to_string()),
                                _ => None,
                            },
                            offered_american: american,
                            offered_decimal: odds_math::round2(dec),
                            offered_implied_prob: round_to(implied, 4),
                            fair_american: odds_math::prob_to_american(fp),
                            fair_prob: round_to(fp, 4),
                            ev_pct,
                            kelly_pct: (!dfs).then(|| odds_math::round2(odds_math::kelly_fraction(dec, fp) * 25.0)),
                            reference_books: f.refs.iter().map(|s| s.to_string()).collect(),
                            reference_count: ref_count,
                            sharp_reference: f.sharp,
                            insufficient_reference: ref_count < cfg.recommended_ref_books || !f.sharp,
                            odds_timestamp: ts,
                            link: link.0,
                            link_kind: link.1,
                        });
                    }
                }
            }
            }
        }
    }
    out
}

/// Deterministic order: ev_pct desc, reference_count desc, event_id, book, id.
pub fn sort_opportunities(v: &mut [EvOpportunity]) {
    v.sort_by(|a, b| {
        b.ev_pct
            .total_cmp(&a.ev_pct)
            .then(b.reference_count.cmp(&a.reference_count))
            .then_with(|| a.event_id.cmp(&b.event_id))
            .then_with(|| a.book.cmp(&b.book))
            .then_with(|| a.id.cmp(&b.id))
    });
}

pub fn report(cfg: &EvConfig, now: DateTime<Utc>, mut opportunities: Vec<EvOpportunity>) -> EvReport {
    sort_opportunities(&mut opportunities);
    EvReport { generated_at: now, scan_age_secs: None, count: opportunities.len(), params: cfg.params(), opportunities }
}

/// Scan a slate. `now` is the poll time (used for staleness and `live`).
pub fn scan(events: &[RawEvent], cfg: &EvConfig, now: DateTime<Utc>) -> EvReport {
    report(cfg, now, scan_opportunities(events, cfg, now))
}

// ---------------------------------------------------------------------------
// renderers: JSON / CSV / fixed-width text
// ---------------------------------------------------------------------------

pub fn to_json(r: &EvReport) -> Vec<u8> {
    serde_json::to_vec(r).expect("serialisable")
}

pub const CSV_COLUMNS: &[&str] = &[
    "id", "sport", "sport_title", "event_id", "event", "home_team", "away_team", "commence_time", "live",
    "market", "market_label", "outcome", "player", "point", "bet", "book", "book_title", "book_type",
    "price_note", "offered_american",
    "offered_decimal", "offered_implied_prob", "fair_american", "fair_prob", "ev_pct", "kelly_pct",
    "reference_books", "reference_count", "sharp_reference", "insufficient_reference", "odds_timestamp", "link",
    "link_kind",
];

fn csv_field(out: &mut String, s: &str) {
    if s.contains([',', '"', '\n', '\r']) {
        out.push('"');
        out.push_str(&s.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(s);
    }
}

fn ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// CSV with a header row; `reference_books` is `;`-joined.
pub fn to_csv(r: &EvReport) -> String {
    let mut out = String::with_capacity(256 + r.opportunities.len() * 320);
    out.push_str(&CSV_COLUMNS.join(","));
    out.push('\n');
    for o in &r.opportunities {
        let fields: [String; 33] = [
            o.id.clone(),
            o.sport.clone(),
            o.sport_title.clone(),
            o.event_id.clone(),
            o.event.clone(),
            o.home_team.clone(),
            o.away_team.clone(),
            ts(&o.commence_time),
            o.live.to_string(),
            o.market.clone(),
            o.market_label.clone(),
            o.outcome.clone(),
            o.player.clone().unwrap_or_default(),
            o.point.map(|p| p.to_string()).unwrap_or_default(),
            o.bet.clone(),
            o.book.clone(),
            o.book_title.clone(),
            o.book_type.clone(),
            o.price_note.clone().unwrap_or_default(),
            o.offered_american.to_string(),
            o.offered_decimal.to_string(),
            o.offered_implied_prob.to_string(),
            o.fair_american.to_string(),
            o.fair_prob.to_string(),
            o.ev_pct.to_string(),
            o.kelly_pct.map(|k| k.to_string()).unwrap_or_default(),
            o.reference_books.join(";"),
            o.reference_count.to_string(),
            o.sharp_reference.to_string(),
            o.insufficient_reference.to_string(),
            ts(&o.odds_timestamp),
            o.link.clone().unwrap_or_default(),
            o.link_kind.unwrap_or_default().to_string(),
        ];
        for (i, f) in fields.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            csv_field(&mut out, f);
        }
        out.push('\n');
    }
    out
}

fn fmt_american(a: i32) -> String {
    if a > 0 {
        format!("+{a}")
    } else {
        a.to_string()
    }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('~');
        t
    }
}

/// Fixed-width plain-text table, one opportunity per line.
pub fn to_txt(r: &EvReport) -> String {
    let mut out = String::with_capacity(512 + r.opportunities.len() * 200);
    let p = &r.params;
    let _ = writeln!(
        out,
        "# OptimizedBets +EV  generated_at={}  count={}  min_ev_pct={}  min_ref_books={}  stale_secs={}  exclude_push_lines={}  exclude_live={}  target_books={}",
        ts(&r.generated_at),
        r.count,
        p.min_ev_pct,
        p.min_ref_books,
        p.stale_secs,
        p.exclude_push_lines,
        p.exclude_live,
        if p.target_filter_configured { p.target_books.join(",") } else { "ALL (EV_TARGET_BOOKS not configured)".into() }
    );
    let _ = writeln!(
        out,
        "{:>7} {:>6} {:<14} {:<22} {:<44} {:<16} {:<44} {:>7} {:>7} {:>7} {:>4} {:<5} {:<20} LINK",
        "EV%", "KELLY%", "BOOK", "SPORT", "EVENT", "MARKET", "BET", "ODDS", "FAIR", "FAIR_P", "REFS", "FLAGS", "START"
    );
    for o in &r.opportunities {
        let flags = format!(
            "{}{}{}{}",
            if o.sharp_reference { "S" } else { "-" },
            if o.insufficient_reference { "I" } else { "-" },
            if o.live { "L" } else { "-" },
            match o.book_type.as_str() {
                "dfs" => "D",
                "exchange" => "X",
                _ => "-",
            }
        );
        let _ = writeln!(
            out,
            "{:>7.2} {:>6} {:<14} {:<22} {:<44} {:<16} {:<44} {:>7} {:>7} {:>7.4} {:>4} {:<5} {:<20} {}",
            o.ev_pct,
            o.kelly_pct.map(|k| format!("{k:.2}")).unwrap_or_else(|| "-".into()),
            clip(&o.book, 14),
            clip(&o.sport, 22),
            clip(&o.event, 44),
            clip(&o.market_label, 16),
            clip(&o.bet, 44),
            fmt_american(o.offered_american),
            fmt_american(o.fair_american),
            o.fair_prob,
            o.reference_count,
            flags,
            ts(&o.commence_time),
            o.link.as_deref().unwrap_or("-")
        );
    }
    out.push_str("# FLAGS: S=sharp book among references, I=insufficient reference, L=live, D=DFS (EV vs breakeven win prob; payout depends on entry type/multiplier), X=exchange (commission not modelled)\n");
    out
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RawMarket, RawOutcome};
    use chrono::{Duration, TimeZone};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 20, 0, 0).unwrap()
    }

    fn book_at(key: &str, age_secs: i64, market: &str, outs: &[(&str, i32, Option<f64>)]) -> RawBook {
        RawBook {
            key: key.into(),
            title: key.to_uppercase(),
            last_update: now() - Duration::seconds(age_secs),
            link: None,
            sid: None,
            markets: vec![RawMarket::new(market, outs.iter().map(|(n, p, pt)| RawOutcome::new(*n, *p, *pt)).collect())],
        }
    }

    fn book(key: &str, market: &str, outs: &[(&str, i32, Option<f64>)]) -> RawBook {
        book_at(key, 10, market, outs)
    }

    fn event(sport: &str, books: Vec<RawBook>) -> RawEvent {
        RawEvent {
            id: "ev1".into(),
            sport_key: sport.into(),
            sport_title: "T".into(),
            commence_time: now() + Duration::hours(3),
            home_team: "Home".into(),
            away_team: "Away".into(),
            books,
        }
    }

    fn cfg() -> EvConfig {
        EvConfig { min_ev_pct: -100.0, ..EvConfig::default() }
    }

    fn find<'a>(r: &'a EvReport, book: &str, outcome: &str) -> Option<&'a EvOpportunity> {
        r.opportunities.iter().find(|o| o.book == book && o.outcome == outcome)
    }

    #[test]
    fn hand_computed_ev() {
        // refs: draftkings -110/-110 and fanduel -110/-110 -> fair 0.5/0.5.
        // target betmgm Away +105 -> decimal 2.05 -> ev = 0.5*2.05-1 = 2.50%.
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("betmgm", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
            ],
        );
        let r = scan(&[e], &EvConfig::default(), now());
        let o = find(&r, "betmgm", "Away").expect("betmgm away");
        assert_eq!(o.ev_pct, 2.5);
        assert_eq!(o.fair_prob, 0.5);
        assert_eq!(o.offered_decimal, 2.05);
        assert_eq!(o.offered_implied_prob, 0.4878);
        assert_eq!(o.reference_books, ["draftkings", "fanduel"]);
        assert_eq!(o.reference_count, 2);
        assert!(!o.sharp_reference);
        assert!(o.insufficient_reference);
        assert_eq!(o.bet, "Away");
        assert_eq!(o.id, "ev1|h2h|Away||betmgm");
        assert_eq!(o.event, "Away @ Home");
        // kelly: b=1.05, f=(1.05*0.5-0.5)/1.05=0.0238 -> quarter = 0.60%
        assert_eq!(o.kelly_pct, Some(0.6));
        // min_ev default 0 drops all negative results
        assert!(r.opportunities.iter().all(|o| o.ev_pct >= 0.0));
    }

    #[test]
    fn leave_one_out_excludes_target_vig() {
        // Target's own (heavily vigged / skewed) market must not move its fair prob.
        let refs = vec![
            book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
            book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
        ];
        let mut a = refs.clone();
        a.push(book("betmgm", "h2h", &[("Away", 120, None), ("Home", -300, None)]));
        let mut b = refs;
        b.push(book("betmgm", "h2h", &[("Away", 120, None), ("Home", -105, None)]));
        let ra = scan(&[event("basketball_nba", a)], &cfg(), now());
        let rb = scan(&[event("basketball_nba", b)], &cfg(), now());
        let oa = find(&ra, "betmgm", "Away").unwrap();
        let ob = find(&rb, "betmgm", "Away").unwrap();
        assert_eq!(oa.fair_prob, 0.5);
        assert_eq!(oa.fair_prob, ob.fair_prob);
        assert!(!oa.reference_books.contains(&"betmgm".to_string()));
        // but betmgm IS a reference for the other books
        let dk = find(&ra, "draftkings", "Away").unwrap();
        assert!(dk.reference_books.contains(&"betmgm".to_string()));
    }

    #[test]
    fn only_exact_line_references() {
        // betmgm at -4.0 has no refs at -4.0 (others at -3.5) -> no result for it.
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "spreads", &[("Away", -110, Some(-3.5)), ("Home", -110, Some(3.5))]),
                book("fanduel", "spreads", &[("Away", -110, Some(-3.5)), ("Home", -110, Some(3.5))]),
                book("caesars", "spreads", &[("Away", -108, Some(-3.5)), ("Home", -112, Some(3.5))]),
                book("betmgm", "spreads", &[("Away", 150, Some(-4.5)), ("Home", -200, Some(4.5))]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        assert!(find(&r, "betmgm", "Away").is_none());
        let dk = find(&r, "draftkings", "Away").unwrap();
        assert_eq!(dk.point, Some(-3.5));
        assert_eq!(dk.reference_books, ["fanduel", "caesars"]);
        assert_eq!(dk.bet, "Away -3.5");
        let home = find(&r, "draftkings", "Home").unwrap();
        assert_eq!(home.point, Some(3.5));
        assert_eq!(home.bet, "Home +3.5");
    }

    #[test]
    fn push_lines_excluded() {
        let books = vec![
            book("draftkings", "totals", &[("Over", 120, Some(220.0)), ("Under", -110, Some(220.0))]),
            book("fanduel", "totals", &[("Over", -110, Some(220.0)), ("Under", -110, Some(220.0))]),
            book("betmgm", "totals", &[("Over", -110, Some(220.0)), ("Under", -110, Some(220.0))]),
        ];
        let r = scan(&[event("basketball_nba", books.clone())], &cfg(), now());
        assert_eq!(r.count, 0);
        let c = EvConfig { exclude_push_lines: false, ..cfg() };
        let r = scan(&[event("basketball_nba", books)], &c, now());
        assert!(find(&r, "draftkings", "Over").unwrap().ev_pct > 0.0);
    }

    #[test]
    fn state_substitution() {
        assert_eq!(sub_state("https://x.com/{state}/e/1", "ga").as_deref(), Some("https://x.com/ga/e/1"));
        assert_eq!(sub_state("https://{STATE}.x.com/{State}", "ga").as_deref(), Some("https://ga.x.com/ga"));
        assert_eq!(sub_state("https://x.com/e/1", "").as_deref(), Some("https://x.com/e/1"));
        assert_eq!(sub_state("https://x.com/{state}", ""), None, "needs USER_STATE");
    }

    #[test]
    fn link_precedence() {
        let mut b = book("fanduel", "spreads", &[("Away", -110, Some(-3.5)), ("Home", -110, Some(3.5))]);
        let r = |b: &RawBook, st: &str| resolve_link(b, "spreads", "Away", None, Some(-3.5), st);
        // nothing -> no app fallback for fanduel
        assert_eq!(r(&b, "ga"), (None, None));
        b.link = Some("https://fd/{state}/event".into());
        assert_eq!(r(&b, "ga"), (Some("https://fd/ga/event".into()), Some("event")));
        b.markets[0].link = Some("https://fd/market".into());
        assert_eq!(r(&b, "ga"), (Some("https://fd/market".into()), Some("market")));
        b.markets[0].outcomes[0].link = Some("https://fd/{state}/slip".into());
        assert_eq!(r(&b, "ga"), (Some("https://fd/ga/slip".into()), Some("betslip")));
        // without USER_STATE the {state} betslip link is skipped -> market link
        assert_eq!(r(&b, ""), (Some("https://fd/market".into()), Some("market")));
        // other outcome has no outcome link -> market link
        assert_eq!(resolve_link(&b, "spreads", "Home", None, Some(3.5), "ga").1, Some("market"));
        // DFS book without links -> app URL
        let u = book("underdog", "spreads", &[("Away", -122, Some(-3.5))]);
        assert_eq!(
            resolve_link(&u, "spreads", "Away", None, Some(-3.5), "ga"),
            (Some("https://underdogfantasy.com/pick-em/higher-lower".into()), Some("app"))
        );
    }

    #[test]
    fn quarter_lines_excluded() {
        let books = vec![
            book("draftkings", "spreads", &[("Away", 130, Some(-2.25)), ("Home", -110, Some(2.25))]),
            book("fanduel", "spreads", &[("Away", -110, Some(-2.25)), ("Home", -110, Some(2.25))]),
            book("betmgm", "spreads", &[("Away", -110, Some(-2.25)), ("Home", -110, Some(2.25))]),
        ];
        let r = scan(&[event("soccer_epl", books.clone())], &cfg(), now());
        assert_eq!(r.count, 0, "quarter line must be excluded");
        let c = EvConfig { exclude_push_lines: false, ..cfg() };
        let r = scan(&[event("soccer_epl", books)], &c, now());
        assert!(find(&r, "draftkings", "Away").is_some());
        // half lines are still evaluated
        let half = vec![
            book("draftkings", "spreads", &[("Away", 130, Some(-2.5)), ("Home", -110, Some(2.5))]),
            book("fanduel", "spreads", &[("Away", -110, Some(-2.5)), ("Home", -110, Some(2.5))]),
            book("betmgm", "spreads", &[("Away", -110, Some(-2.5)), ("Home", -110, Some(2.5))]),
        ];
        assert!(find(&scan(&[event("soccer_epl", half)], &cfg(), now()), "draftkings", "Away").is_some());
    }

    #[test]
    fn started_game_with_pregame_quotes_excluded() {
        let mk = |fetched: DateTime<Utc>| {
            let mut e = event(
                "basketball_nba",
                vec![
                    book("draftkings", "h2h", &[("Away", 130, None), ("Home", -110, None)]),
                    book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                    book("betmgm", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                ],
            );
            e.commence_time = now() - Duration::minutes(10);
            for b in &mut e.books {
                b.last_update = fetched - Duration::seconds(5);
                for m in &mut b.markets {
                    m.fetched_at = Some(fetched);
                }
            }
            e
        };
        // fetched 20 min ago (pregame), game started 10 min ago: dead lines
        assert_eq!(scan(&[mk(now() - Duration::minutes(20))], &cfg(), now()).count, 0);
        let live_ok = EvConfig { exclude_live: false, ..cfg() };
        assert_eq!(scan(&[mk(now() - Duration::minutes(20))], &live_ok, now()).count, 0);
        // fetched 1 min ago (while live): fine when live bets are allowed...
        let r = scan(&[mk(now() - Duration::minutes(1))], &live_ok, now());
        assert!(find(&r, "draftkings", "Away").is_some_and(|o| o.live));
        // ...but EXCLUDE_LIVE (default) drops every started event
        assert_eq!(scan(&[mk(now() - Duration::minutes(1))], &cfg(), now()).count, 0);
    }

    #[test]
    fn soccer_two_way_h2h_excluded() {
        let books = vec![
            book("draftkings", "h2h", &[("Away", 150, None), ("Home", -170, None)]),
            book("fanduel", "h2h", &[("Away", 140, None), ("Home", -160, None)]),
            book("betmgm", "h2h", &[("Away", 145, None), ("Home", -165, None)]),
        ];
        assert_eq!(scan(&[event("soccer_epl", books)], &cfg(), now()).count, 0);
    }

    #[test]
    fn stale_quotes_excluded() {
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                // stale reference with a wildly different market
                book_at("caesars", 301, "h2h", &[("Away", -300, None), ("Home", 250, None)]),
                // stale target
                book_at("bovada", 900, "h2h", &[("Away", 200, None), ("Home", -250, None)]),
                book("betmgm", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        assert!(find(&r, "bovada", "Away").is_none());
        assert!(find(&r, "caesars", "Away").is_none());
        let o = find(&r, "betmgm", "Away").unwrap();
        assert_eq!(o.reference_books, ["draftkings", "fanduel"]);
        assert_eq!(o.ev_pct, 2.5);
    }

    #[test]
    fn min_ref_books_hard_filter() {
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("betmgm", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
            ],
        );
        assert_eq!(scan(std::slice::from_ref(&e), &cfg(), now()).count, 0);
        let c = EvConfig { min_ref_books: 1, ..cfg() };
        assert_eq!(scan(&[e], &c, now()).count, 4);
    }

    #[test]
    fn target_filter_does_not_change_fair() {
        let e = event(
            "basketball_nba",
            vec![
                book("pinnacle", "h2h", &[("Away", -104, None), ("Home", -106, None)]),
                book("draftkings", "h2h", &[("Away", -115, None), ("Home", -105, None)]),
                book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("caesars", "h2h", &[("Away", -120, None), ("Home", 100, None)]),
                book("betmgm", "h2h", &[("Away", 110, None), ("Home", -130, None)]),
            ],
        );
        let all = scan(std::slice::from_ref(&e), &cfg(), now());
        let c = EvConfig { target_books: vec!["betmgm".into()], ..cfg() };
        let only = scan(&[e], &c, now());
        assert!(only.params.target_filter_configured);
        assert!(!all.params.target_filter_configured);
        assert!(only.opportunities.iter().all(|o| o.book == "betmgm"));
        assert_eq!(only.count, 2);
        for o in &only.opportunities {
            let same = all.opportunities.iter().find(|a| a.id == o.id).unwrap();
            assert_eq!(same, o);
            assert_eq!(o.reference_count, 4);
            assert!(o.sharp_reference);
            assert!(!o.insufficient_reference);
        }
    }

    #[test]
    fn sharp_weighting() {
        // pinnacle fair Away 0.6 (weight 3), draftkings 0.5 (weight 1) -> 0.575
        let e = event(
            "basketball_nba",
            vec![
                book("pinnacle", "h2h", &[("Away", -150, None), ("Home", 150, None)]),
                book("draftkings", "h2h", &[("Away", 100, None), ("Home", 100, None)]),
                book("betmgm", "h2h", &[("Away", 100, None), ("Home", -120, None)]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        let o = find(&r, "betmgm", "Away").unwrap();
        assert_eq!(o.fair_prob, 0.575);
        assert_eq!(o.ev_pct, 15.0);
    }

    #[test]
    fn three_way_soccer() {
        let outs = [("Home", 150, None), ("Draw", 230, None), ("Away", 200, None)];
        let e = event(
            "soccer_epl",
            vec![
                book("draftkings", "h2h", &outs),
                book("fanduel", "h2h", &outs),
                // incomplete (no draw) -> not a reference, but may still be a target
                book("bovada", "h2h", &[("Home", 170, None), ("Away", 210, None)]),
                book("betmgm", "h2h", &[("Home", 160, None), ("Draw", 300, None), ("Away", 190, None)]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        let d = find(&r, "betmgm", "Draw").unwrap();
        assert_eq!(d.bet, "Draw");
        assert_eq!(d.reference_books, ["draftkings", "fanduel"]);
        // fair Draw = (1/3.3) / (1/2.5 + 1/3.3 + 1/3) ; ev = fair*4 - 1
        let (h, dr, a) = (1.0 / 2.5, 1.0 / 3.3, 1.0 / 3.0);
        let fair = dr / (h + dr + a);
        assert_eq!(d.ev_pct, odds_math::round2((fair * 4.0 - 1.0) * 100.0));
        assert!(find(&r, "bovada", "Home").is_some());
        assert!(r.opportunities.iter().all(|o| !o.reference_books.contains(&"bovada".to_string())));
    }

    #[test]
    fn dedupe_duplicate_books_and_outcomes() {
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("betmgm", "h2h", &[("Away", 105, None), ("Away", 150, None), ("Home", -125, None)]),
                book("betmgm", "h2h", &[("Away", 300, None), ("Home", -125, None)]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        let n = r.opportunities.iter().filter(|o| o.book == "betmgm" && o.outcome == "Away").count();
        assert_eq!(n, 1);
        assert_eq!(find(&r, "betmgm", "Away").unwrap().offered_american, 105);
        let ids: HashSet<&str> = r.opportunities.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids.len(), r.opportunities.len());
    }

    #[test]
    fn sort_is_deterministic() {
        let mk = |id: &str| {
            let mut e = event(
                "basketball_nba",
                vec![
                    book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                    book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                    book("betmgm", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
                    book("caesars", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
                ],
            );
            e.id = id.into();
            e
        };
        let a = scan(&[mk("b"), mk("a")], &cfg(), now());
        let b = scan(&[mk("a"), mk("b")], &cfg(), now());
        let ids_a: Vec<&str> = a.opportunities.iter().map(|o| o.id.as_str()).collect();
        let ids_b: Vec<&str> = b.opportunities.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids_a, ids_b);
        for w in a.opportunities.windows(2) {
            assert!(w[0].ev_pct >= w[1].ev_pct);
            if w[0].ev_pct == w[1].ev_pct {
                assert!(w[0].reference_count >= w[1].reference_count);
            }
        }
        // ties at the top broken by ref count desc then event id then book
        assert_eq!(a.opportunities[0].event_id, "a");
    }

    fn prop_book(key: &str, outs: &[(&str, &str, i32, f64)]) -> RawBook {
        RawBook {
            key: key.into(),
            title: key.into(),
            last_update: now() - Duration::seconds(10),
            link: None,
            sid: None,
            markets: vec![RawMarket::new(
                "player_points",
                outs.iter()
                    .map(|(player, side, price, pt)| RawOutcome {
                        description: Some((*player).into()),
                        ..RawOutcome::new(*side, *price, Some(*pt))
                    })
                    .collect(),
            )],
        }
    }

    #[test]
    fn props_match_by_player_and_point() {
        let lbj = |o: i32, u: i32, pt: f64| [("LeBron James", "Over", o, pt), ("LeBron James", "Under", u, pt)];
        let e = event(
            "basketball_nba",
            vec![
                // dk/fd: LeBron 25.5 -110/-110 and a different player at the same point
                prop_book("draftkings", &[lbj(-110, -110, 25.5), [("Luka Doncic", "Over", -200, 25.5), ("Luka Doncic", "Under", 160, 25.5)]].concat()),
                prop_book("fanduel", &[lbj(-110, -110, 25.5)].concat()),
                // caesars LeBron at a different point (26.5) must never be mixed into 25.5
                prop_book("caesars", &[lbj(-300, 220, 26.5)].concat()),
                // target fliff LeBron Over 25.5 +105
                prop_book("fliff", &[lbj(105, -125, 25.5)].concat()),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        let o = r
            .opportunities
            .iter()
            .find(|o| o.book == "fliff" && o.outcome == "Over")
            .expect("fliff over");
        assert_eq!(o.player.as_deref(), Some("LeBron James"));
        assert_eq!(o.point, Some(25.5));
        assert_eq!(o.reference_books, ["draftkings", "fanduel"]);
        assert_eq!(o.fair_prob, 0.5);
        assert_eq!(o.ev_pct, 2.5);
        assert_eq!(o.bet, "LeBron James Over 25.5 Points");
        assert_eq!(o.market_label, "Points");
        assert_eq!(o.id, "ev1|player_points|LeBron James|Over|25.5|fliff");
        // Luka (only dk) and caesars' 26.5 line have too few refs -> nothing
        assert!(r.opportunities.iter().all(|o| o.player.as_deref() == Some("LeBron James")));
        assert!(r.opportunities.iter().all(|o| o.point == Some(25.5)));
        assert!(r.opportunities.iter().all(|o| !o.reference_books.contains(&"caesars".to_string())));
    }

    #[test]
    fn dfs_breakeven_ev() {
        // fair Over = 0.5 from dk/fd; underdog (dfs) quoted -137 is ignored:
        // ev = (0.5 / 0.5421 - 1) * 100 = -7.77 ; with fair 0.6 -> +10.68
        let e = event(
            "basketball_nba",
            vec![
                prop_book("draftkings", &[("LeBron James", "Over", -150, 25.5), ("LeBron James", "Under", 150, 25.5)]),
                prop_book("fanduel", &[("LeBron James", "Over", -150, 25.5), ("LeBron James", "Under", 150, 25.5)]),
                prop_book("underdog", &[("LeBron James", "Over", -137, 25.5), ("LeBron James", "Under", -137, 25.5)]),
                prop_book("prizepicks", &[("LeBron James", "Over", 300, 25.5), ("LeBron James", "Under", -900, 25.5)]),
            ],
        );
        let r = scan(&[e], &cfg(), now());
        let o = r.opportunities.iter().find(|o| o.book == "underdog" && o.outcome == "Over").unwrap();
        assert_eq!(o.fair_prob, 0.6);
        assert_eq!(o.ev_pct, odds_math::round2((0.6 / 0.5421 - 1.0) * 100.0));
        assert_eq!(o.ev_pct, 10.68);
        assert_eq!(o.offered_implied_prob, 0.5421);
        assert_eq!(o.offered_american, odds_math::prob_to_american(0.5421));
        assert_eq!(o.kelly_pct, None);
        assert_eq!(o.book_type, "dfs");
        assert!(o.price_note.as_deref().unwrap().contains("0.5421"));
        // DFS books are never references (prizepicks' silly price can't move fair)
        assert_eq!(o.reference_books, ["draftkings", "fanduel"]);
        assert_eq!(target_ev_pct(&cfg(), "underdog", -137, 0.5), -7.77);
        // per-book breakeven from SLIP_RULES overrides the global one
        let mut c = cfg();
        c.dfs_breakevens.insert("underdog".into(), 0.5774);
        assert_eq!(target_ev_pct(&c, "underdog", -137, 0.6), odds_math::round2((0.6 / 0.5774 - 1.0) * 100.0));
        assert_eq!(target_ev_pct(&c, "prizepicks", -137, 0.6), 10.68);
    }

    #[test]
    fn renderers() {
        let e = event(
            "basketball_nba",
            vec![
                book("draftkings", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("fanduel", "h2h", &[("Away", -110, None), ("Home", -110, None)]),
                book("betmgm", "h2h", &[("Away", 105, None), ("Home", -125, None)]),
            ],
        );
        let r = scan(&[e], &EvConfig::default(), now());
        let csv = to_csv(&r);
        let mut lines = csv.lines();
        assert_eq!(lines.next().unwrap(), CSV_COLUMNS.join(","));
        let row = lines.next().unwrap();
        assert!(row.contains("Away @ Home") && row.contains("draftkings;fanduel"));
        let txt = to_txt(&r);
        assert!(txt.contains("betmgm") && txt.contains("2.50"));
        let v: serde_json::Value = serde_json::from_slice(&to_json(&r)).unwrap();
        assert_eq!(v["count"], 1);
        assert_eq!(v["opportunities"][0]["ev_pct"], 2.5);
        assert_eq!(v["params"]["target_filter_configured"], false);
    }
}
