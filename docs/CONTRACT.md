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

### GET /api/ev  — THE PRIMARY PRODUCT (+EV scanner)
The whole app is strategically optimised for finding +EV bets. Methodology (binding):

1. **Match**: group by (event, market, exact point). Only compare identical bets: same
   event, same market, same outcome, same exact line. A book's quote at -3.5 is never
   compared with another at -4. Every distinct point offered (not just consensus) is a
   candidate line. Player props are out of scope until ingested (keep the code generic
   over market keys so props slot in).
2. **Implied prob**: + odds `100/(odds+100)`; − odds `|odds|/(|odds|+100)`.
3. **Fair prob (leave-one-out)**: for the book being evaluated (target T), reference set
   = every OTHER book that quotes the complete set of mutually exclusive, exhaustive
   outcomes at that exact line (2-way: both sides at the same point, i.e. spread +p/−p,
   total Over p/Under p; 3-way soccer h2h: home/draw/away). Devig each reference book
   independently (multiplicative: p_i / sum p). Weighted mean across references, sharp
   books (`SHARP_BOOKS`, default pinnacle,circasports,betonlineag,lowvig,betcris) weight
   `SHARP_WEIGHT` (default 3), others 1; renormalise. T is NEVER in its own reference set.
   fair_american = prob_to_american(fair_prob).
4. **EV**: decimal = american_to_decimal(offered); `ev = fair_prob*decimal - 1`;
   `ev_pct = ev*100`. Keep only ev_pct >= `EV_MIN_PCT` (default 0, query `min_ev`
   overrides). **Pushes**: lines where a push is possible (spreads/totals on whole
   numbers) are excluded while `EV_EXCLUDE_PUSH_LINES=true` (default); h2h with no draw
   outcome in a sport that can draw (soccer 2-way) is excluded.
5. **Eligible targets**: ALL books are used as references. Only results whose target book
   is in `EV_TARGET_BOOKS` (comma list; the user's jurisdiction-verified allowlist of
   platforms that permit 18–20 year olds) are returned. If `EV_TARGET_BOOKS` is empty,
   return all books but set `target_filter_configured: false` in the envelope so the UI
   shows a warning banner. The filter never affects reference data.
6. **Validate**: exclude quotes older than `ODDS_STALE_SECS` (default 300) relative to the
   poll time (both as targets and as references); exclude incomplete reference markets;
   require at least `EV_MIN_REF_BOOKS` (default 2) references; set
   `insufficient_reference: true` when ref count < `EV_RECOMMENDED_REF_BOOKS` (default 4)
   OR no sharp book is among the references. Exactly one result per
   (event, market, outcome, point, book) — no duplicates.
7. **Output**: sorted by ev_pct desc, ties by ref count desc then event_id/book (deterministic).

Query params: `min_ev` (float), `sport` (key or `all`), `book` (filter target), `market`.

Response envelope (agent-readable — flat, explicit, snake_case, no abbreviations):
```json
{
  "generated_at": "2026-12-13T20:00:00Z",
  "count": 1,
  "params": { "min_ev_pct": 0, "min_ref_books": 2, "recommended_ref_books": 4,
              "stale_secs": 300, "exclude_push_lines": true, "sharp_books": ["pinnacle"],
              "sharp_weight": 3, "target_books": ["..."], "target_filter_configured": true },
  "opportunities": [{
    "id": "abc|spreads|Boston Celtics|-3.5|fanduel",
    "sport": "basketball_nba", "sport_title": "NBA",
    "event_id": "abc", "event": "Boston Celtics @ Los Angeles Lakers",
    "home_team": "Los Angeles Lakers", "away_team": "Boston Celtics",
    "commence_time": "2026-12-14T00:10:00Z", "live": false,
    "market": "spreads", "market_label": "Spread",
    "outcome": "Boston Celtics", "point": -3.5,
    "bet": "Boston Celtics -3.5",
    "book": "fanduel", "book_title": "FanDuel",
    "offered_american": 105, "offered_decimal": 2.05,
    "offered_implied_prob": 0.4878,
    "fair_american": -102, "fair_prob": 0.5049,
    "ev_pct": 3.51,
    "kelly_pct": 0.92,
    "reference_books": ["pinnacle","draftkings","betmgm"],
    "reference_count": 3,
    "sharp_reference": true,
    "insufficient_reference": true,
    "odds_timestamp": "2026-12-13T19:59:41Z"
  }]
}
```
probs 4 dp, prices 2 dp, ev/kelly 2 dp. `kelly_pct` = quarter Kelly %.
Also `GET /api/ev.csv` (same rows, header line, same column names) and
`GET /api/ev.txt` (fixed-width plain text table, one opportunity per line) for agents/CLIs.

### GET /api/raw?sport={key|all}
Normalised raw snapshot for external tools/scripts:
`{ "generated_at", "events": [ RawEvent as JSON, with books[].markets[].outcomes[]
{name, price_american, point} and books[].last_update ] }`.

### Screen `ev_pct` / `fair_prob`
The Odds Screen's per-outcome fair_prob/ev_pct use the same engine (consensus line,
all books as references, since it's not book-specific). Additionally each screen cell
gets `"ev_pct": <float|null>` computed leave-one-out for that book at that cell's exact
point, so the grid can colour +EV cells directly.

### GET /api/arbs?sport=all
`[{ "event_id","sport","home_team","away_team","commence_time","live","market",
    "point", "profit_pct",
    "legs":[{"outcome","book","american","point","stake_pct"}] }]` sorted by profit desc.
Spread arbs require opposite sides at matching |point|; totals at same point.

### GET /api/stream?sport={key}&market={m}   (Server-Sent Events)
On connect: event `odds` with the current OddsScreen. Then each time that screen is
re-rendered: event `odds` with the full new OddsScreen. Keep-alive comment every 15s.
Also `?ev=1` → event `ev` with the /api/ev envelope (default params) on each poll.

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

## `ev-scan` CLI (Rust, second bin target in crates/server)
`cargo run --release --bin ev-scan -- [--sport all|key] [--min-ev 0] [--market m]
 [--book key] [--format table|json|csv] [--source live|mock|file.json|http://host:8080]`
* Reuses the same config (.env), providers and EV engine as the server — one
  implementation. `--source` default: live provider if ODDS_API_KEY set, else mock;
  `file.json` = an /api/raw snapshot; `http://...` = fetch a running server's /api/raw
  (costs zero upstream credits).
* Single fetch → compute → print ranked opportunities → exit. `json` prints exactly the
  /api/ev envelope; `csv` the /api/ev.csv; `table` the /api/ev.txt format.
* The EV engine lives in `crates/server/src/ev.rs` as pure functions
  (`fn scan(events: &[RawEvent], cfg: &EvConfig, now: DateTime<Utc>) -> EvReport`),
  no I/O, deterministic, unit tested (leave-one-out exclusion, exact line matching,
  push exclusion, stale exclusion, target filter not affecting references, dedupe,
  sort order).

## Player props + exchanges / DFS (required: the user's target books include them)
* Regions now include `us_ex` (kalshi, polymarket, polymarket_us, novig, prophetx, ...)
  and `us_dfs` (prizepicks, underdog, pick6, dabble_us_dfs, parlayplay). DFS books only
  quote player props, so props ingestion is required.
* `PROP_MARKETS` env (comma list, default empty = disabled), e.g.
  `player_points,player_rebounds,player_assists,player_threes,player_pass_yds,
  player_rush_yds,player_receptions,player_shots_on_goal`. Props come from the per-event
  endpoint `GET /v4/sports/{sport}/events/{event_id}/odds?apiKey=&regions=&markets={PROP_MARKETS}&oddsFormat=american`
  (cost = markets × regions PER EVENT), polled on `PROPS_POLL_INTERVAL_SECS` (default 300),
  only for events starting within `PROPS_LOOKAHEAD_HOURS` (default 24) or live.
  Market keys ending in `_alternate` are ingested as their own market key.
* RawOutcome gains `description: Option<String>` (the player name for props). Matching key
  for props = (event, market, description, point); outcomes Over/Under (or Yes/No) form
  the complete set. In outputs, `bet` = "LeBron James Over 25.5 Points", plus
  `player`: string|null field on each opportunity and in /api/raw.
* Props are excluded from the Odds Screen market tabs v1 except a "Player Props" tab
  (market=props) listing rows per (player, market, point) with book cells — same
  OddsScreen shape, outcomes named "LeBron James Over 25.5 · Points".
* Each opportunity gets `book_type`: "sportsbook" | "exchange" | "dfs" (from region
  membership / a built-in key table) and, for dfs, `price_note`: "DFS prices are
  indicative; real payout depends on entry multiplier" — shown in UI/outputs. EV for
  exchanges is computed on the quoted price (commission not modelled; note it).

## Credit-efficiency features (required)
Upstream billing facts (the-odds-api v4 guide): /sports and /events are free; /odds and
/events/{id}/odds cost `unique markets RETURNED × regions`; with `bookmakers=` every 10
books = 1 region; empty responses are free.
* `ODDS_BOOKMAKERS` (≤ 20 keys = 2 region-units) is the recommended mode; log the
  computed cost-per-call at startup (`markets × ceil(books/10)`).
* Per-sport prop markets: `PROP_MARKETS_<SPORT_KEY_UPPERCASE>` e.g.
  `PROP_MARKETS_BASKETBALL_NBA=player_points,player_rebounds,...`. Falls back to
  `PROP_MARKETS` if unset; a sport with an empty list gets no prop calls.
* Use the FREE `/v4/sports/{sport}/events` endpoint to discover events/commence times;
  only call /events/{id}/odds for events inside the prop windows below.
* Tiered prop polling by time-to-start (pregame only; no prop calls once live):
  `PROPS_FAR_INTERVAL_SECS` (default 3600) when > `PROPS_NEAR_HOURS` (default 6h) out
  (and within PROPS_LOOKAHEAD_HOURS), `PROPS_NEAR_INTERVAL_SECS` (default 600) inside
  6h, `PROPS_CLOSE_INTERVAL_SECS` (default 180) inside `PROPS_CLOSE_HOURS` (default 2h).
* Credit meter: count credits spent per hour/day (from x-requests-used deltas) and expose
  in /api/health as `credits_last_hour`, `credits_today`, `projected_monthly`.
* DFS pick'em EV: DFS "prices" are indicative. Add `DFS_BREAKEVEN_PROB` (default
  0.5421 = PrizePicks 6-pick flex / similar). For book_type=dfs, compute
  `ev_pct = (fair_prob / DFS_BREAKEVEN_PROB - 1) * 100` and set
  `offered_implied_prob = DFS_BREAKEVEN_PROB`, offered_american = prob_to_american(it);
  `price_note` states the breakeven used. Kelly for DFS = null.

## Additions after frontend review
* `/api/books` items gain `book_type`: "sportsbook"|"exchange"|"dfs".
* `/api/health` gains `credits_last_hour`, `credits_today`, `projected_monthly` (ints|null)
  and `cost_per_call` (int).
* `kelly_pct` is `number|null` (null for dfs). For exchanges, `price_note` =
  "Exchange fees not included".
* `/api/stream?arbs=1` → event `arbs` with the /api/arbs payload on each poll.
* `bet` for h2h = outcome name ("Boston Celtics", "Draw").
* `/api/ev` also accepts `book_type` and `market=props` (= all player_* markets) query params.

## Budget mode (free plan first — the user scales plans up gradually: free → 20K → 100K → 5M)
* `POLL_INTERVAL_SECS=0` (and `LIVE_POLL_INTERVAL_SECS=0`) = **manual mode**: no automatic
  upstream calls at all, not even at startup (free /sports and /events calls are OK).
* `POST /api/refresh?sport={key|all}&props={0|1}` triggers one upstream scan. Response:
  `{ "ok": bool, "credits_spent": int, "credits_today": int, "daily_budget": int|null,
     "skipped_reason": string|null }`. With props=1, prop calls are made only for events
  starting within PROPS_LOOKAHEAD_HOURS, cheapest first is irrelevant — order by soonest start.
  Before each upstream call, compute its maximum cost; if it would exceed the remaining
  budget, skip it and report `skipped_reason`.
* `DAILY_CREDIT_BUDGET`, `MONTHLY_CREDIT_BUDGET` (empty = unlimited): HARD stop — the
  server never makes an upstream paid call that could exceed either. Credit usage persists
  across restarts (store with the snapshot). Also stop if `x-requests-remaining` < max cost.
  Applies to automatic polling too.
* `SNAPSHOT_PATH` (default data/snapshot.json): after every successful scan, write the raw
  events + credit ledger; load it at startup so restarts never need a re-fetch. Screens
  render from it immediately (with stale age visible). ev-scan with --source live also
  respects the budget and writes the snapshot.
* Stale filter in manual mode: ODDS_STALE_SECS is measured against the scan time, not
  "now" (otherwise a 1-hour-old manual scan shows nothing). Each EV row's odds_timestamp
  makes age visible; envelope gets `scan_age_secs`.
* `/api/health` gains `mode`: "manual"|"auto", `daily_budget`, `monthly_budget`,
  `credits_month`, `last_scan`.
* UI: when mode=manual, the top bar shows a prominent "Scan now" button with an estimated
  cost ("~3 credits"; "+ props ~N") and "Today: X / 16 credits", disabled when over budget,
  and "Last scan 12m ago". Estimate from `GET /api/refresh/estimate?sport=&props=` →
  `{ "main_credits": int, "props_credits": int, "events_in_window": int }` (free to compute
  using cached /events).

## DFS slip builder (per-platform entries: 2 legs on Underdog, 3 legs elsewhere)
New pure crate `crates/slips` (no I/O, depends on nothing but std + serde):
```rust
pub struct SlipRule { pub book: String, pub legs: usize, pub payouts: Vec<(usize, f64)> } // (hits, multiplier); power = only (legs, m); flex adds lower tiers
pub struct Leg { pub id: String, pub book: String, pub event_id: String, pub player: Option<String>,
                 pub market: String, pub bet: String, pub fair_prob: f64, pub insufficient_reference: bool }
pub struct SlipConfig { pub max_candidates_per_book: usize /*15*/, pub top_n: usize /*10*/,
                        pub require_different_games: bool /*true*/, pub allow_thin_reference: bool /*false*/,
                        pub min_slip_ev_pct: f64 /*0*/ }
pub struct Slip { pub book: String, pub legs: Vec<String> /*leg ids*/, pub hit_prob_all: f64,
                  pub ev_pct: f64, pub expected_return_multiple: f64, pub breakeven_leg_prob: f64 }
pub fn parse_rules(s: &str) -> Result<Vec<SlipRule>, String>;   // "underdog:2:2=3;prizepicks:3:3=5;pick6:3:3=3,2=1"
pub fn leg_breakeven(rule: &SlipRule) -> f64;                    // p such that EV(entry of identical p legs) = 0
pub fn entry_ev(probs: &[f64], rule: &SlipRule) -> f64;          // Poisson-binomial over hit counts × payouts − 1 (as fraction)
pub fn build_slips(legs: &[Leg], rules: &[SlipRule], cfg: &SlipConfig) -> Vec<Slip>;
```
build_slips: per rule's book, candidates = that book's legs (skip thin refs unless allowed),
top `max_candidates_per_book` by fair_prob; enumerate all `legs`-size combinations with
distinct players AND distinct legs (never Over+Under of same player/market), and distinct
event_id when require_different_games (independence assumption — correlated same-game legs
would make the EV wrong); compute entry_ev; keep ev_pct >= min; return top_n per book by
ev_pct desc (ties → leg ids lexicographic, deterministic). Legs assumed independent.

Server wiring:
* env `SLIP_RULES` default
  `underdog:2:2=3;prizepicks:3:3=5;pick6:3:3=5;parlayplay:3:3=5;dabble_us_dfs:3:3=5`
  (payout multipliers vary by state/promo — user must verify in their app; documented in
  .env.example), `SLIP_TOP_N=10`, `SLIP_MAX_CANDIDATES=15`, `SLIP_REQUIRE_DIFFERENT_GAMES=true`,
  `SLIP_ALLOW_THIN_REFERENCE=false`.
* DFS per-leg EV now uses that book's `leg_breakeven(rule)` instead of the global
  DFS_BREAKEVEN_PROB when a rule exists for the book (fallback to DFS_BREAKEVEN_PROB).
* Legs = every DFS-book prop at the exact line with a valid leave-one-out fair_prob
  (NOT only +EV legs — a slip of strong legs is what matters).
* `GET /api/slips?book=` → `{ generated_at, scan_age_secs, rules:[{book,legs,payouts,
  breakeven_leg_prob}], slips:[{ book, book_title, entry_type:"2-pick power", ev_pct,
  hit_prob_all, expected_return_multiple, breakeven_leg_prob, legs:[{ bet, player, market,
  point, outcome, event, commence_time, fair_prob, fair_american, reference_count,
  sharp_reference }] }] }`; also `/api/slips.txt`; pre-rendered per scan; SSE `?slips=1`.
* `ev-scan --slips` prints the slips table.
* UI: nav item "DFS Slips" (second, after +EV Bets): one section per platform with the
  rule shown ("Underdog · 2-pick · pays 3x · leg breakeven 57.74%"), cards ranked by EV,
  each leg as a readable line ("LeBron James Over 25.5 Points — fair 61.2% (-158), 5 refs,
  Sharp ref"), entry hit probability and EV%, a "verify payout in app" note. Semantic
  markup, all text visible, data-* attrs like the EV table.
