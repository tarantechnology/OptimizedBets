# OptimizedBets — Architecture & API Contract

This is the source of truth every component codes against. Do not change it
without the orchestrator's sign-off.

## Goal
A very fast odds-comparison screen (in the style of popular odds screeners — our
own branding, no third-party logos/trademarks). For every game it clearly lists
every sportsbook's **line and price** side by side, highlights the best price and
the best line, shows the no-vig fair price, +EV opportunities and arbitrage.

## Layout
```
Cargo.toml                 # workspace
crates/odds-math/          # pure math lib, zero I/O, fully unit tested
crates/server/             # axum binary `optimizedbets`
web/                       # SolidJS + Vite + TypeScript SPA, builds to web/dist
.env.example
```

## Speed design
* Background poller per sport fetches upstream on an interval (tokio tasks).
* After each poll the server **pre-renders** every `(sport, market)` screen to
  JSON `bytes::Bytes` and stores it in an `ArcSwap`/`DashMap`. HTTP handlers just
  clone the `Bytes` — no per-request computation or serialisation.
* Same pre-rendered payload is pushed over SSE (`tokio::sync::broadcast`).
* Responses are compressed (tower-http `CompressionLayer`, br + gzip).
* Release profile: `lto = "fat"`, `codegen-units = 1`, `opt-level = 3`.
* Frontend: SolidJS fine-grained reactivity, keyed updates so only changed
  cells re-render; price change flashes the cell.

## Data providers (crates/server/src/provider/)
`trait OddsProvider { async fn fetch(&self, sport: &str) -> Result<Vec<RawEvent>> }`

1. **TheOddsApi** (`ODDS_API_KEY`), https://the-odds-api.com v4:
   `GET {ODDS_API_BASE}/v4/sports?apiKey=` (list, free — no quota cost)
   `GET {ODDS_API_BASE}/v4/sports/{sport}/odds?apiKey=&regions={ODDS_REGIONS}&markets=h2h,spreads,totals&oddsFormat=american&dateFormat=iso`
   Response: `[{id, sport_key, sport_title, commence_time, home_team, away_team,
   bookmakers:[{key,title,last_update,markets:[{key,last_update,outcomes:[{name,price,point?}]}]}]}]`
   Read headers `x-requests-remaining`, `x-requests-used`, expose in /api/health.
   If `ODDS_BOOKMAKERS` is set, send `bookmakers=` instead of `regions=`.
2. **Mock** (used when `MOCK_MODE=true` or no `ODDS_API_KEY`): deterministic-seeded
   realistic fake slate for ~6 sports, ~12 US books, prices random-walk each
   poll, books occasionally post different spread/total points (so the "different
   lines" UI is exercised), occasional +EV and arb opportunities, some live games.

## Normalised internal model (server)
`RawEvent { id, sport_key, sport_title, commence_time: DateTime<Utc>, home_team,
away_team, books: Vec<RawBook{key,title,last_update,markets:Vec<RawMarket{key,
outcomes:Vec<RawOutcome{name, price_american:i32, point:Option<f64>}>}>}> }`

## HTTP API (all JSON, camelCase is NOT used — snake_case everywhere)

### GET /api/health
`{ "ok": true, "provider": "the_odds_api"|"mock", "requests_remaining": 480|null,
   "requests_used": 20|null, "last_poll": "2026-12-13T20:00:00Z"|null, "sports_tracked": 6 }`

### GET /api/sports
`[{ "key":"basketball_nba", "title":"NBA", "group":"Basketball", "event_count": 9 }]`
Only tracked sports (`SPORTS` env), ordered as configured.

### GET /api/books
`[{ "key":"draftkings", "title":"DraftKings", "sharp": false }]` — all books seen, in
display order (`BOOK_ORDER` env if set, else popularity order defined in code).

### GET /api/odds?sport={key}&market={h2h|spreads|totals}
Pre-rendered `OddsScreen`:
```json
{
  "sport": "basketball_nba",
  "market": "spreads",
  "updated_at": "2026-12-13T20:00:00Z",
  "books": ["draftkings","fanduel", "..."],
  "events": [{
    "id": "abc",
    "commence_time": "2026-12-14T00:10:00Z",
    "live": false,
    "home_team": "Los Angeles Lakers",
    "away_team": "Boston Celtics",
    "outcomes": [{
      "name": "Boston Celtics",
      "consensus_point": -3.5,
      "cells": {
        "draftkings": { "point": -3.5, "american": -110, "decimal": 1.909, "last_update": "..." },
        "fanduel":    { "point": -4.0, "american": -102, "decimal": 1.980, "last_update": "..." }
      },
      "best":      { "book": "betmgm", "american": -105, "point": -3.5 },
      "best_line": { "book": "fanduel", "american": -102, "point": -3.0 },
      "fair_american": -104,
      "fair_prob": 0.5098,
      "ev_pct": 1.2
    }]
  }]
}
```
Rules:
* Outcome order: h2h → away, home, (Draw); spreads → away, home; totals → Over, Under.
* `point` is null for h2h. `consensus_point` = most common point across books (ties → the
  one closest to the median), null for h2h.
* `best` = highest decimal price among cells whose point == consensus_point.
* `best_line` = most bettor-favourable point (spreads: highest point; Over: lowest;
  Under: highest), best price at that point. null for h2h or if equal to `best`.
* `fair_prob` = no-vig probability at the consensus line: for each book that has both
  sides at the consensus point, devig (multiplicative) its two/three implied probs;
  average them, weighting sharp books (pinnacle, circasports, betonlineag, lowvig,
  betcris) ×3. `fair_american` from `fair_prob`. null if no book has a full market.
* `ev_pct` = EV% of `best` vs `fair_prob` (`(fair_prob*decimal - 1)*100`), 2 dp.
* Events sorted by commence_time; live events first.

### GET /api/ev?min_ev=0&sport=all
`[{ "event_id","sport","home_team","away_team","commence_time","live","market",
    "outcome","point","book","american","fair_american","fair_prob","ev_pct",
    "kelly_pct" }]` sorted by ev_pct desc. Every (event, market, outcome, book) cell
at the consensus line with ev_pct >= min_ev. `kelly_pct` = full Kelly ×0.25 (quarter Kelly), %.

### GET /api/arbs?sport=all
`[{ "event_id","sport","home_team","away_team","commence_time","live","market",
    "point", "profit_pct",
    "legs":[{"outcome","book","american","point","stake_pct"}] }]` sorted by profit desc.
Spread arbs require opposite sides at matching |point|; totals at same point.

### GET /api/stream?sport={key}&market={m}   (Server-Sent Events)
On connect: event `odds` with the current OddsScreen. Then each time that screen is
re-rendered: event `odds` with the full new OddsScreen. Keep-alive comment every 15s.
Also `?ev=1` → event `ev` with the /api/ev payload (min_ev=0) on each poll.

### Static
Everything else served from `WEB_DIST` (default `web/dist`), SPA fallback to index.html.

## odds-math crate public API (exact signatures)
```rust
pub fn american_to_decimal(american: i32) -> f64;
pub fn decimal_to_american(decimal: f64) -> i32;     // rounds; never returns values in (-100,100)
pub fn implied_prob_american(american: i32) -> f64;
pub fn implied_prob_decimal(decimal: f64) -> f64;
pub fn prob_to_american(p: f64) -> i32;
pub fn devig_multiplicative(implied: &[f64]) -> Vec<f64>;
pub fn devig_power(implied: &[f64]) -> Vec<f64>;      // solve k: sum p_i^k = 1
pub fn weighted_fair_probs(markets: &[(Vec<f64>, f64)]) -> Option<Vec<f64>>; // (implied probs per outcome, weight) -> devig each multiplicatively, weighted mean, renormalise
pub fn ev_pct(decimal: f64, fair_prob: f64) -> f64;
pub fn kelly_fraction(decimal: f64, fair_prob: f64) -> f64; // full Kelly, clamp >= 0
pub struct Arb { pub profit_pct: f64, pub stake_fractions: Vec<f64> }
pub fn arbitrage(decimals: &[f64]) -> Option<Arb>;    // Some only if sum(1/d) < 1
pub fn round2(x: f64) -> f64;
```

## Env vars — see .env.example
