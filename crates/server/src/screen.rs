//! Builds `OddsScreen`s, the +EV list and arbitrage list from `RawEvent`s.
//! Pure functions (no I/O); all rules follow docs/CONTRACT.md.

use chrono::{DateTime, Utc};

use crate::catalog::{book_type, BookOrder};
use crate::ev::{self, EvConfig, MarketIndex};
use crate::model::{ArbItem, ArbLeg, BestRef, Cell, OddsScreen, RawBook, RawEvent, RawMarket, ScreenEvent, ScreenOutcome};

pub struct ScreenCtx<'a> {
    pub ev: &'a EvConfig,
    pub order: &'a BookOrder,
    pub now: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketKind {
    H2h,
    Spreads,
    Totals,
}

impl MarketKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "h2h" => Some(Self::H2h),
            "spreads" => Some(Self::Spreads),
            "totals" => Some(Self::Totals),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// small numeric helpers
// ---------------------------------------------------------------------------

/// Points are quarter/half increments; compare via an integer key to avoid
/// float equality pitfalls.
#[inline]
fn pkey(p: f64) -> i64 {
    (p * 100.0).round() as i64
}

#[inline]
fn same_point(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => pkey(x) == pkey(y),
        _ => false,
    }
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

/// Most common point; ties broken by closeness to the median of all points;
/// a remaining tie (equidistant either side of the median) picks the lower value.
pub fn consensus_point(points: &[f64]) -> Option<f64> {
    if points.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = points.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let median = if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0 };

    // run-length count over the sorted values
    let mut best: Option<(usize, f64)> = None; // (count, value)
    let mut i = 0;
    while i < n {
        let v = sorted[i];
        let mut j = i;
        while j < n && pkey(sorted[j]) == pkey(v) {
            j += 1;
        }
        let count = j - i;
        best = match best {
            None => Some((count, v)),
            Some((bc, bv)) => {
                if count > bc || (count == bc && (v - median).abs() < (bv - median).abs() - 1e-9) {
                    Some((count, v))
                } else {
                    Some((bc, bv))
                }
            }
        };
        i = j;
    }
    best.map(|(_, v)| v)
}

// ---------------------------------------------------------------------------
// screen
// ---------------------------------------------------------------------------

/// Build the screen for one `(sport, market)`.
pub fn build_screen(ctx: &ScreenCtx, sport: &str, market: &str, events: &[RawEvent]) -> OddsScreen {
    let kind = MarketKind::parse(market);

    let mut book_keys: Vec<&str> = Vec::new();
    if kind.is_some() {
        for ev in events {
            for b in &ev.books {
                if b.markets.iter().any(|m| m.key == market) && !book_keys.contains(&b.key.as_str()) {
                    book_keys.push(&b.key);
                }
            }
        }
    }
    ctx.order.sort(&mut book_keys);

    let mut out_events: Vec<ScreenEvent> = match kind {
        Some(kind) => events.iter().filter_map(|ev| build_event(ctx, kind, market, ev, &book_keys)).collect(),
        None => Vec::new(),
    };
    out_events.sort_by(|a, b| {
        b.live.cmp(&a.live).then(a.commence_time.cmp(&b.commence_time)).then_with(|| a.id.cmp(&b.id))
    });

    OddsScreen {
        sport: sport.to_string(),
        market: market.to_string(),
        updated_at: ctx.now,
        books: book_keys.into_iter().map(str::to_string).collect(),
        events: out_events,
    }
}

/// Market key of the player-props screen tab.
pub const PROPS: &str = "props";

/// The "Player Props" screen: one outcome row per (market, player, side),
/// named e.g. `LeBron James Over 25.5 · Points` after the consensus line, with
/// one cell per book showing that book's own line (closest to consensus when a
/// book lists several), so every app's listing for the prop sits in one row.
/// Fair odds, EV and best price are at the consensus line; each cell's EV is at
/// its own exact line (leave-one-out), and `best_line` is the most favourable
/// non-DFS line when it differs from consensus.
pub fn build_props_screen(ctx: &ScreenCtx, sport: &str, prop_markets: &[String], events: &[RawEvent]) -> OddsScreen {
    let mut book_keys: Vec<&str> = Vec::new();
    for ev in events {
        for b in &ev.books {
            if b.markets.iter().any(|m| prop_markets.contains(&m.key)) && !book_keys.contains(&b.key.as_str()) {
                book_keys.push(&b.key);
            }
        }
    }
    ctx.order.sort(&mut book_keys);

    let mut out_events: Vec<ScreenEvent> = Vec::new();
    for ev in events {
        let mut outcomes = Vec::new();
        for market in prop_markets {
            let label = ev::market_label(market);
            for player in ev::players(ev, market) {
                let Some(pl) = player else { continue };
                let Some(idx) = MarketIndex::new(ev, market, player, ctx.ev.stale_secs, ctx.now) else { continue };
                let lines = idx.lines();
                let fairs: Vec<Option<Vec<f64>>> =
                    lines.iter().map(|line| idx.fair(line, None, 1, ctx.ev).map(|f| f.probs)).collect();
                for (slot, side) in idx.names.iter().enumerate() {
                    // (line index, book, cell) for every quote of this side at every line
                    let mut all: Vec<(usize, String, Cell)> = Vec::new();
                    for (li, line) in lines.iter().enumerate() {
                        let push = ctx.ev.exclude_push_lines && idx.is_push_line(line);
                        let point = idx.point_for(line, slot);
                        for (q, stale) in idx.all_quotes(line, slot) {
                            let stale = stale || ctx.ev.is_excluded_live(ev, ctx.now);
                            let (link, link_kind) =
                                ev::resolve_link(q.book, market, side, player, point, &ctx.ev.user_state);
                            let dec = odds_math::american_to_decimal(q.american);
                            let ev_pct = if push || stale {
                                None
                            } else {
                                idx.fair(line, Some(&q.book.key), ctx.ev.min_ref_books, ctx.ev)
                                    .map(|f| ev::target_ev_pct(ctx.ev, &q.book.key, q.american, f.probs[slot]))
                            };
                            all.push((
                                li,
                                q.book.key.clone(),
                                Cell {
                                    point,
                                    american: q.american,
                                    decimal: round_to(dec, 3),
                                    last_update: q.ts,
                                    ev_pct,
                                    stale,
                                    link,
                                    link_kind,
                                    decimal_raw: dec,
                                },
                            ));
                        }
                    }
                    if all.is_empty() {
                        continue;
                    }
                    let pts: Vec<f64> = all.iter().filter_map(|(_, _, c)| c.point).collect();
                    let cp = consensus_point(&pts);
                    // one cell per book: its line closest to consensus
                    let dist = |c: &Cell| match (c.point, cp) {
                        (Some(p), Some(q)) => (p - q).abs(),
                        _ => 0.0,
                    };
                    let mut cells: Vec<(String, Cell)> = Vec::new();
                    for (_, bk, cell) in &all {
                        match cells.iter_mut().find(|(b, _)| b == bk) {
                            Some(slotc) if dist(cell) < dist(&slotc.1) => slotc.1 = cell.clone(),
                            Some(_) => {}
                            None => cells.push((bk.clone(), cell.clone())),
                        }
                    }
                    cells.sort_by(|a, b| ctx.order.sort_key(&a.0).cmp(&ctx.order.sort_key(&b.0)));
                    let fair_raw = all
                        .iter()
                        .find(|(_, _, c)| same_point(c.point, cp))
                        .and_then(|(li, _, _)| fairs[*li].as_ref())
                        .map(|f| f[slot]);
                    // DFS "prices" and stale quotes are never the best price (best_at)
                    let best = best_at(&cells, |p| same_point(p, cp));
                    let favour_low = match *side {
                        "Over" => Some(true),
                        "Under" => Some(false),
                        _ => None,
                    };
                    let best_line = favour_low.and_then(|low| {
                        let fav = cells
                            .iter()
                            .filter(|(bk, c)| !c.stale && book_type(bk) != "dfs")
                            .filter_map(|(_, c)| c.point)
                            .reduce(|a, b| if (low && b < a) || (!low && b > a) { b } else { a })?;
                        if same_point(Some(fav), cp) {
                            None
                        } else {
                            best_at(&cells, |p| same_point(p, Some(fav)))
                        }
                    });
                    let pt = cp.map(|p| format!(" {}", ev::fmt_point(p, false))).unwrap_or_default();
                    outcomes.push(ScreenOutcome {
                        name: format!("{pl} {side}{pt} · {label}"),
                        consensus_point: cp,
                        ev_pct: match (&best, fair_raw) {
                            (Some((_, d)), Some(fp)) => Some(odds_math::round2(odds_math::ev_pct(*d, fp))),
                            _ => None,
                        },
                        best: best.map(|(b, _)| b),
                        best_line: best_line.map(|(b, _)| b),
                        fair_american: fair_raw.map(odds_math::prob_to_american),
                        fair_prob: fair_raw.map(|p| round_to(p, 4)),
                        fair_raw,
                        cells,
                    });
                }
            }
        }
        if !outcomes.is_empty() {
            out_events.push(ScreenEvent {
                id: ev.id.clone(),
                commence_time: ev.commence_time,
                live: ev.commence_time <= ctx.now,
                home_team: ev.home_team.clone(),
                away_team: ev.away_team.clone(),
                outcomes,
            });
        }
    }
    out_events.sort_by(|a, b| {
        b.live.cmp(&a.live).then(a.commence_time.cmp(&b.commence_time)).then_with(|| a.id.cmp(&b.id))
    });
    OddsScreen {
        sport: sport.to_string(),
        market: PROPS.to_string(),
        updated_at: ctx.now,
        books: book_keys.into_iter().map(str::to_string).collect(),
        events: out_events,
    }
}

fn build_event(
    ctx: &ScreenCtx,
    kind: MarketKind,
    market: &str,
    ev: &RawEvent,
    book_keys: &[&str],
) -> Option<ScreenEvent> {
    // (book key, last_update, market, stale) in display order
    let mkts: Vec<(&str, DateTime<Utc>, &RawMarket, bool, &RawBook)> = book_keys
        .iter()
        .filter_map(|bk| {
            let (b, m) = ev
                .books
                .iter()
                .filter(|b| b.key == *bk)
                .find_map(|b| b.markets.iter().find(|m| m.key == market).map(|m| (b, m)))?;
            let lu = m.last_update.unwrap_or(b.last_update);
            // EXCLUDE_LIVE: started events still show prices, but every cell
            // is treated as unusable (no EV / best / arb).
            let dead = ctx.ev.is_excluded_live(ev, ctx.now) || ev::quote_stale(ev, lu, m, ctx.ev.stale_secs, ctx.now);
            Some((*bk, lu, m, dead, b))
        })
        .collect();
    if mkts.is_empty() {
        return None;
    }

    let names: Vec<&str> = match kind {
        MarketKind::H2h => {
            let mut v = vec![ev.away_team.as_str(), ev.home_team.as_str()];
            if mkts.iter().any(|(_, _, m, _, _)| m.outcomes.iter().any(|o| o.name == "Draw")) {
                v.push("Draw");
            }
            v
        }
        MarketKind::Spreads => vec![ev.away_team.as_str(), ev.home_team.as_str()],
        MarketKind::Totals => vec!["Over", "Under"],
    };

    // cells[i] = cells of outcome i in display order
    let cells: Vec<Vec<(String, Cell)>> = names
        .iter()
        .map(|name| {
            mkts.iter()
                .filter_map(|(bk, lu, m, stale, b)| {
                    let o = m.outcomes.iter().find(|o| o.name == *name)?;
                    let (link, link_kind) = ev::resolve_link(b, market, name, None, o.point, &ctx.ev.user_state);
                    let dec = odds_math::american_to_decimal(o.price_american);
                    let point = if kind == MarketKind::H2h { None } else { o.point };
                    Some((
                        (*bk).to_string(),
                        Cell {
                            point,
                            american: o.price_american,
                            decimal: round_to(dec, 3),
                            last_update: *lu,
                            ev_pct: None,
                            stale: *stale,
                            link,
                            link_kind,
                            decimal_raw: dec,
                        },
                    ))
                })
                .collect()
        })
        .collect();
    if cells.iter().all(Vec::is_empty) {
        return None;
    }

    // consensus line, computed on the first side (mirrored from the second
    // side for books that only quote that one) so both sides stay coherent.
    let consensus: Vec<Option<f64>> = match kind {
        MarketKind::H2h => vec![None; names.len()],
        MarketKind::Spreads | MarketKind::Totals => {
            let mirror = |p: f64| if kind == MarketKind::Spreads { neg(p) } else { p };
            let pts: Vec<f64> = mkts
                .iter()
                .filter_map(|(_, _, m, _, _)| {
                    let first = m.outcomes.iter().find(|o| o.name == names[0]).and_then(|o| o.point);
                    first.or_else(|| m.outcomes.iter().find(|o| o.name == names[1]).and_then(|o| o.point).map(mirror))
                })
                .collect();
            let c = consensus_point(&pts);
            vec![c, c.map(mirror)]
        }
    };

    // Fair probabilities via the EV engine: consensus line, all (non-stale)
    // books with a complete market there as references.
    let idx = MarketIndex::new(ev, market, None, ctx.ev.stale_secs, ctx.now).filter(|idx| idx.names == names);
    let fair: Option<Vec<f64>> = idx.as_ref().and_then(|idx| {
        let line = idx.line_of(0, consensus[0])?;
        idx.fair(&line, None, 1, ctx.ev).map(|f| f.probs)
    });

    // Per-cell leave-one-out EV at each cell's exact point.
    let mut cells = cells;
    if let Some(idx) = &idx {
        for (i, oc) in cells.iter_mut().enumerate() {
            for (bk, cell) in oc.iter_mut() {
                if cell.stale {
                    continue;
                }
                let Some(line) = idx.line_of(i, cell.point) else { continue };
                if ctx.ev.exclude_push_lines && idx.is_push_line(&line) {
                    continue;
                }
                if idx.quote(bk, &line, i).is_none() {
                    continue; // stale
                }
                if let Some(f) = idx.fair(&line, Some(bk), ctx.ev.min_ref_books, ctx.ev) {
                    cell.ev_pct = Some(ev::target_ev_pct(ctx.ev, bk, cell.american, f.probs[i]));
                }
            }
        }
    }

    let outcomes = names
        .iter()
        .zip(cells)
        .enumerate()
        .map(|(i, (name, cells))| {
            let cp = consensus[i];
            let best = best_at(&cells, |p| same_point(p, cp));
            let best_line = match kind {
                MarketKind::H2h => None,
                _ => {
                    let favour_low = kind == MarketKind::Totals && i == 0; // Over
                    let fav = cells
                        .iter()
                        .filter(|(bk, c)| !c.stale && book_type(bk) != "dfs")
                        .filter_map(|(_, c)| c.point)
                        .reduce(|a, b| {
                        if (favour_low && b < a) || (!favour_low && b > a) {
                            b
                        } else {
                            a
                        }
                    });
                    match fav {
                        Some(f) if !same_point(Some(f), cp) => best_at(&cells, |p| same_point(p, Some(f))),
                        _ => None,
                    }
                }
            };
            let fair_raw = fair.as_ref().and_then(|f| f.get(i).copied());
            let ev = match (&best, fair_raw) {
                (Some((_, dec)), Some(fp)) => Some(odds_math::round2(odds_math::ev_pct(*dec, fp))),
                _ => None,
            };
            ScreenOutcome {
                name: (*name).to_string(),
                consensus_point: cp,
                best: best.map(|(b, _)| b),
                best_line: best_line.map(|(b, _)| b),
                fair_american: fair_raw.map(odds_math::prob_to_american),
                fair_prob: fair_raw.map(|p| round_to(p, 4)),
                ev_pct: ev,
                fair_raw,
                cells,
            }
        })
        .collect();

    Some(ScreenEvent {
        id: ev.id.clone(),
        commence_time: ev.commence_time,
        live: ev.commence_time <= ctx.now,
        home_team: ev.home_team.clone(),
        away_team: ev.away_team.clone(),
        outcomes,
    })
}

/// Highest decimal price among cells whose point satisfies `pred`; ties go to
/// the first book in display order. Stale cells and DFS books (indicative
/// prices) are never best, so they never feed `best`, `best_line` or arbs.
/// Returns the ref and its raw decimal.
fn best_at(cells: &[(String, Cell)], pred: impl Fn(Option<f64>) -> bool) -> Option<(BestRef, f64)> {
    let mut best: Option<&(String, Cell)> = None;
    for c in cells.iter().filter(|(bk, c)| !c.stale && book_type(bk) != "dfs" && pred(c.point)) {
        if best.is_none_or(|b| c.1.decimal_raw > b.1.decimal_raw) {
            best = Some(c);
        }
    }
    best.map(|(bk, c)| (BestRef { book: bk.clone(), american: c.american, point: c.point }, c.decimal_raw))
}

// ---------------------------------------------------------------------------
// arbitrage
// ---------------------------------------------------------------------------

/// Arbitrage opportunities in a screen. h2h: best price per outcome.
/// Spreads: away at `p` vs home at `-p` (matching |point|). Totals: Over and
/// Under at the same point. The arb's `point` is the first leg's point.
pub fn find_arbs(screen: &OddsScreen) -> Vec<ArbItem> {
    let Some(kind) = MarketKind::parse(&screen.market) else { return Vec::new() };
    let mut out = Vec::new();
    for ev in &screen.events {
        let outs = &ev.outcomes;
        // candidate leg sets: Vec<(arb point, Vec<(outcome idx, required point)>)>
        let mut candidates: Vec<(Option<f64>, Vec<Option<f64>>)> = Vec::new();
        match kind {
            MarketKind::H2h => {
                if outs.len() >= 2 {
                    candidates.push((None, vec![None; outs.len()]));
                }
            }
            MarketKind::Spreads | MarketKind::Totals => {
                if outs.len() != 2 {
                    continue;
                }
                let mut seen: Vec<i64> = Vec::new();
                for (_, c) in &outs[0].cells {
                    let Some(p) = c.point else { continue };
                    if seen.contains(&pkey(p)) {
                        continue;
                    }
                    seen.push(pkey(p));
                    let other = if kind == MarketKind::Spreads { neg(p) } else { p };
                    candidates.push((Some(p), vec![Some(p), Some(other)]));
                }
            }
        }

        for (arb_point, req) in candidates {
            let legs: Option<Vec<(BestRef, f64)>> = outs
                .iter()
                .zip(&req)
                .map(|(o, rp)| best_at(&o.cells, |p| kind == MarketKind::H2h || same_point(p, *rp)))
                .collect();
            let Some(legs) = legs else { continue };
            let decimals: Vec<f64> = legs.iter().map(|(_, d)| *d).collect();
            let Some(arb) = odds_math::arbitrage(&decimals) else { continue };
            out.push(ArbItem {
                event_id: ev.id.clone(),
                sport: screen.sport.clone(),
                home_team: ev.home_team.clone(),
                away_team: ev.away_team.clone(),
                commence_time: ev.commence_time,
                live: ev.live,
                market: screen.market.clone(),
                point: arb_point,
                profit_pct: odds_math::round2(arb.profit_pct),
                legs: legs
                    .into_iter()
                    .zip(outs)
                    .zip(&arb.stake_fractions)
                    .map(|(((b, _), o), f)| ArbLeg {
                        outcome: o.name.clone(),
                        book: b.book,
                        american: b.american,
                        point: b.point,
                        stake_pct: odds_math::round2(f * 100.0),
                    })
                    .collect(),
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{RawBook, RawOutcome};
    use chrono::{Duration, TimeZone};

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 20, 0, 0).unwrap()
    }

    fn o(name: &str, price: i32, point: Option<f64>) -> RawOutcome {
        RawOutcome::new(name, price, point)
    }

    fn book(key: &str, markets: Vec<(&str, Vec<RawOutcome>)>) -> RawBook {
        RawBook {
            key: key.into(),
            title: key.into(),
            last_update: t0(),
            link: None,
            sid: None,
            markets: markets.into_iter().map(|(k, outcomes)| RawMarket::new(k, outcomes)).collect(),
        }
    }

    fn event(id: &str, start_offset_min: i64, books: Vec<RawBook>) -> RawEvent {
        RawEvent {
            id: id.into(),
            sport_key: "basketball_nba".into(),
            sport_title: "NBA".into(),
            commence_time: t0() + Duration::minutes(start_offset_min),
            home_team: "Home".into(),
            away_team: "Away".into(),
            books,
        }
    }

    fn with_ctx<R>(f: impl FnOnce(&ScreenCtx) -> R) -> R {
        with_cfg(EvConfig::default(), f)
    }

    fn with_cfg<R>(ev: EvConfig, f: impl FnOnce(&ScreenCtx) -> R) -> R {
        let order = BookOrder::new(&[]);
        let ctx = ScreenCtx { ev: &ev, order: &order, now: t0() };
        f(&ctx)
    }

    #[test]
    fn props_one_row_per_player_side_with_each_books_own_line() {
        let prop = |name: &str, price: i32, pt: f64| {
            let mut x = o(name, price, Some(pt));
            x.description = Some("Zach LaVine".into());
            x
        };
        let pair = |op: i32, up: i32, pt: f64| vec![prop("Over", op, pt), prop("Under", up, pt)];
        let ev = event(
            "e1",
            60,
            vec![
                book("pinnacle", vec![("player_points", pair(-130, -102, 14.5))]),
                book("fanduel", vec![("player_points", pair(-128, 100, 14.5))]),
                book("betmgm", vec![("player_points", pair(-105, -125, 15.5))]),
                book("prizepicks", vec![("player_points", pair(-137, -137, 13.5))]),
            ],
        );
        let s = with_ctx(|ctx| build_props_screen(ctx, "basketball_nba", &["player_points".to_string()], &[ev]));
        let outs = &s.events[0].outcomes;
        assert_eq!(outs.len(), 2, "one Over row and one Under row, not one per line");
        let over = &outs[0];
        assert_eq!(over.name, "Zach LaVine Over 14.5 · Points");
        assert_eq!(over.consensus_point, Some(14.5));
        assert_eq!(over.cells.len(), 4, "every book's listing is in the row");
        let pt = |bk: &str| over.cells.iter().find(|(b, _)| b == bk).unwrap().1.point;
        assert_eq!(pt("betmgm"), Some(15.5));
        assert_eq!(pt("prizepicks"), Some(13.5));
        assert!(over.fair_prob.is_some());
        // best price is at the consensus line and never a DFS cell
        assert_ne!(over.best.as_ref().unwrap().book, "prizepicks");
        assert_eq!(over.best.as_ref().unwrap().point, Some(14.5));
    }

    #[test]
    fn consensus_most_common() {
        assert_eq!(consensus_point(&[-3.5, -3.5, -4.0]), Some(-3.5));
        assert_eq!(consensus_point(&[]), None);
    }

    #[test]
    fn consensus_tie_goes_to_closest_to_median() {
        // -3.5 x2, -4.0 x2, -6.0 x1: median -4.0 -> -4.0
        assert_eq!(consensus_point(&[-3.5, -6.0, -4.0, -3.5, -4.0]), Some(-4.0));
        // 220.5 x2, 222.5 x2, 230 x1: median 222.5
        assert_eq!(consensus_point(&[220.5, 220.5, 222.5, 222.5, 230.0]), Some(222.5));
        // perfectly symmetric tie -> lower value
        assert_eq!(consensus_point(&[3.0, 3.0, 4.0, 4.0]), Some(3.0));
    }

    #[test]
    fn best_vs_best_line_spreads() {
        let books = vec![
            book("draftkings", vec![("spreads", vec![o("Away", -110, Some(-3.5)), o("Home", -110, Some(3.5))])]),
            book("fanduel", vec![("spreads", vec![o("Away", -105, Some(-3.5)), o("Home", -115, Some(3.5))])]),
            book("betmgm", vec![("spreads", vec![o("Away", -115, Some(-3.0)), o("Home", -105, Some(3.0))])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "spreads", &[event("e1", 60, books)]));
        assert_eq!(s.books, ["draftkings", "fanduel", "betmgm"]);
        let ev = &s.events[0];
        let away = &ev.outcomes[0];
        assert_eq!(away.name, "Away");
        assert_eq!(away.consensus_point, Some(-3.5));
        assert_eq!(away.best, Some(BestRef { book: "fanduel".into(), american: -105, point: Some(-3.5) }));
        assert_eq!(away.best_line, Some(BestRef { book: "betmgm".into(), american: -115, point: Some(-3.0) }));
        let home = &ev.outcomes[1];
        assert_eq!(home.consensus_point, Some(3.5));
        assert_eq!(home.best, Some(BestRef { book: "draftkings".into(), american: -110, point: Some(3.5) }));
        // highest home point is the consensus itself -> best_line is null
        assert_eq!(home.best_line, None);
        // fair price exists (dk + fd full markets at consensus)
        let fp = away.fair_prob.unwrap();
        assert!(fp > 0.45 && fp < 0.55, "{fp}");
        assert!((away.fair_prob.unwrap() + home.fair_prob.unwrap() - 1.0).abs() < 1e-3);
        assert!(away.ev_pct.is_some());
    }

    #[test]
    fn totals_best_line_direction() {
        let books = vec![
            book("draftkings", vec![("totals", vec![o("Under", -110, Some(220.5)), o("Over", -110, Some(220.5))])]),
            book("fanduel", vec![("totals", vec![o("Over", -110, Some(220.5)), o("Under", -110, Some(220.5))])]),
            book("betmgm", vec![("totals", vec![o("Over", -120, Some(219.5)), o("Under", 100, Some(219.5))])]),
            book("caesars", vec![("totals", vec![o("Over", 100, Some(221.5)), o("Under", -120, Some(221.5))])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "totals", &[event("e1", 60, books)]));
        let ev = &s.events[0];
        assert_eq!(ev.outcomes[0].name, "Over");
        assert_eq!(ev.outcomes[1].name, "Under");
        assert_eq!(ev.outcomes[0].consensus_point, Some(220.5));
        assert_eq!(ev.outcomes[0].best_line.as_ref().unwrap().point, Some(219.5));
        assert_eq!(ev.outcomes[1].best_line.as_ref().unwrap().point, Some(221.5));
    }

    #[test]
    fn h2h_outcome_order_and_draw() {
        let books = vec![
            book("draftkings", vec![("h2h", vec![o("Home", 150, None), o("Draw", 240, None), o("Away", 190, None)])]),
            book("pinnacle", vec![("h2h", vec![o("Draw", 250, None), o("Away", 200, None), o("Home", 155, None)])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "soccer_epl", "h2h", &[event("e1", 60, books)]));
        let ev = &s.events[0];
        let names: Vec<&str> = ev.outcomes.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["Away", "Home", "Draw"]);
        for o in &ev.outcomes {
            assert_eq!(o.consensus_point, None);
            assert_eq!(o.best_line, None);
            assert!(o.cells.iter().all(|(_, c)| c.point.is_none()));
        }
        assert_eq!(ev.outcomes[0].best.as_ref().unwrap().book, "pinnacle");
        let sum: f64 = ev.outcomes.iter().map(|o| o.fair_prob.unwrap()).sum();
        assert!((sum - 1.0).abs() < 1e-3);
    }

    #[test]
    fn events_sorted_live_first_then_time() {
        let mk = |id: &str, off: i64| {
            event(id, off, vec![book("draftkings", vec![("h2h", vec![o("Away", 120, None), o("Home", -140, None)])])])
        };
        let s = with_ctx(|ctx| {
            build_screen(ctx, "basketball_nba", "h2h", &[mk("later", 300), mk("soon", 30), mk("live", -45)])
        });
        let ids: Vec<&str> = s.events.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["live", "soon", "later"]);
        assert!(s.events[0].live && !s.events[1].live);
    }

    #[test]
    fn spread_arb_requires_matching_abs_point() {
        // Away -3.5 +120 at A, Home +3.0 +120 at B: different |point| -> no arb.
        let books = vec![
            book("draftkings", vec![("spreads", vec![o("Away", 120, Some(-3.5)), o("Home", -150, Some(3.5))])]),
            book("fanduel", vec![("spreads", vec![o("Away", -150, Some(-3.0)), o("Home", 120, Some(3.0))])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "spreads", &[event("e1", 60, books.clone())]));
        assert!(find_arbs(&s).is_empty());

        // Add Home +3.5 +105 at C -> arb between A (away -3.5) and C (home +3.5).
        let mut books2 = books;
        books2.push(book("betmgm", vec![("spreads", vec![o("Away", -135, Some(-3.5)), o("Home", 105, Some(3.5))])]));
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "spreads", &[event("e1", 60, books2)]));
        let arbs = find_arbs(&s);
        assert_eq!(arbs.len(), 1, "{arbs:?}");
        let a = &arbs[0];
        assert_eq!(a.point, Some(-3.5));
        assert_eq!(a.legs[0].book, "draftkings");
        assert_eq!(a.legs[0].point, Some(-3.5));
        assert_eq!(a.legs[1].book, "betmgm");
        assert_eq!(a.legs[1].point, Some(3.5));
        assert!(a.profit_pct > 0.0);
        let stakes: f64 = a.legs.iter().map(|l| l.stake_pct).sum();
        assert!((stakes - 100.0).abs() < 0.05);
    }

    #[test]
    fn h2h_arb_and_cell_ev() {
        let books = vec![
            book("draftkings", vec![("h2h", vec![o("Away", 115, None), o("Home", -135, None)])]),
            book("fanduel", vec![("h2h", vec![o("Away", -140, None), o("Home", 125, None)])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "h2h", &[event("e1", 60, books)]));
        let arbs = find_arbs(&s);
        assert_eq!(arbs.len(), 1);
        assert_eq!(arbs[0].point, None);
        assert_eq!(arbs[0].legs.len(), 2);
        // only 2 books: each has 1 leave-one-out reference < EV_MIN_REF_BOOKS
        assert!(s.events[0].outcomes.iter().all(|o| o.cells.iter().all(|(_, c)| c.ev_pct.is_none())));
    }

    #[test]
    fn stale_cells_excluded_from_best_and_arbs() {
        let mut stale_fd = book("fanduel", vec![("h2h", vec![o("Away", -140, None), o("Home", 125, None)])]);
        stale_fd.last_update = t0() - Duration::hours(1); // lagged > ODDS_STALE_SECS at fetch
        let books = vec![book("draftkings", vec![("h2h", vec![o("Away", 115, None), o("Home", -135, None)])]), stale_fd];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "h2h", &[event("e1", 60, books)]));
        assert!(find_arbs(&s).is_empty(), "stale leg must not form an arb");
        let home = &s.events[0].outcomes[1];
        assert!(home.cells.iter().any(|(bk, c)| bk == "fanduel" && c.stale));
        assert_eq!(home.best.as_ref().map(|b| b.book.as_str()), Some("draftkings"));
    }

    #[test]
    fn dfs_cells_never_best_or_arb() {
        let books = vec![
            book("draftkings", vec![("h2h", vec![o("Away", 115, None), o("Home", -135, None)])]),
            book("prizepicks", vec![("h2h", vec![o("Away", -140, None), o("Home", 125, None)])]),
        ];
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "h2h", &[event("e1", 60, books)]));
        assert!(find_arbs(&s).is_empty());
        assert_eq!(s.events[0].outcomes[1].best.as_ref().map(|b| b.book.as_str()), Some("draftkings"));
    }

    #[test]
    fn started_game_pregame_cells_stale() {
        let mk = |fetched_min_ago: i64| {
            let mut books = vec![
                book("draftkings", vec![("h2h", vec![o("Away", 115, None), o("Home", -135, None)])]),
                book("fanduel", vec![("h2h", vec![o("Away", -140, None), o("Home", 125, None)])]),
            ];
            let fetched = t0() - Duration::minutes(fetched_min_ago);
            for b in &mut books {
                b.last_update = fetched;
                for m in &mut b.markets {
                    m.fetched_at = Some(fetched);
                }
            }
            event("e1", -10, books) // started 10 min ago
        };
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "h2h", &[mk(20)]));
        assert!(find_arbs(&s).is_empty(), "pregame quotes on a started game");
        assert!(s.events[0].outcomes.iter().all(|o| o.best.is_none() && o.cells.iter().all(|(_, c)| c.stale)));
        let live_ok = || EvConfig { exclude_live: false, ..EvConfig::default() };
        let s = with_cfg(live_ok(), |ctx| build_screen(ctx, "basketball_nba", "h2h", &[mk(1)]));
        assert_eq!(find_arbs(&s).len(), 1, "quotes fetched while live are fine when live bets are allowed");
        // EXCLUDE_LIVE (default): prices still shown, but no best / EV / arb
        let s = with_ctx(|ctx| build_screen(ctx, "basketball_nba", "h2h", &[mk(1)]));
        assert!(find_arbs(&s).is_empty());
        let outs = &s.events[0].outcomes;
        assert!(outs.iter().all(|o| o.best.is_none() && o.ev_pct.is_none() && !o.cells.is_empty()));
        assert!(outs.iter().all(|o| o.cells.iter().all(|(_, c)| c.ev_pct.is_none())));
    }
}
