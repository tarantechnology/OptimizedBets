// Shapes from docs/CONTRACT.md (snake_case, binding).

/** Odds Screen tabs. `props` = Player Props tab (outcomes "LeBron James Over 25.5 · Points"). */
export type Market = 'h2h' | 'spreads' | 'totals' | 'props';
/** Market key on EV/arb rows: h2h | spreads | totals | player_points | ... (generic). */
export type MarketKey = string;
export type BookType = 'sportsbook' | 'exchange' | 'dfs';

export interface Health {
  ok: boolean;
  provider: 'the_odds_api' | 'mock' | string;
  requests_remaining: number | null;
  requests_used: number | null;
  last_poll: string | null;
  sports_tracked: number;
  /** credit meter (null until enough data) */
  credits_last_hour?: number | null;
  credits_today?: number | null;
  projected_monthly?: number | null;
  cost_per_call?: number | null;
  /** budget mode (CONTRACT "Budget mode") */
  mode?: 'manual' | 'auto';
  daily_budget?: number | null;
  monthly_budget?: number | null;
  credits_month?: number | null;
  last_scan?: string | null;
  /** next scheduled auto-scan (RFC3339) or null */
  next_scan?: string | null;
  /** configured daily auto-scan times, e.g. ["10:00", "18:30"] */
  scan_times?: string[];
}

export type LinkKind = 'betslip' | 'market' | 'event' | 'app';

export interface RefreshResult {
  ok: boolean;
  credits_spent: number;
  credits_today: number;
  daily_budget: number | null;
  skipped_reason: string | null;
}

export interface RefreshEstimate {
  main_credits: number;
  props_credits: number;
  events_in_window: number;
}

export interface Sport {
  key: string;
  title: string;
  group: string;
  event_count: number;
}

export interface Book {
  key: string;
  title: string;
  sharp: boolean;
  book_type?: BookType;
}

export interface Cell {
  point: number | null;
  american: number;
  decimal: number;
  last_update: string;
  /** leave-one-out EV% for this book at this cell's exact point; null if not computable */
  ev_pct?: number | null;
}

export interface PriceRef {
  book: string;
  american: number;
  point: number | null;
}

export interface Outcome {
  name: string;
  consensus_point: number | null;
  cells: Record<string, Cell>;
  best: PriceRef | null;
  best_line: PriceRef | null;
  fair_american: number | null;
  fair_prob: number | null;
  ev_pct: number | null;
}

export interface OddsEvent {
  id: string;
  commence_time: string;
  live: boolean;
  home_team: string;
  away_team: string;
  outcomes: Outcome[];
}

export interface OddsScreen {
  sport: string;
  market: Market;
  updated_at: string;
  books: string[];
  events: OddsEvent[];
}

export interface EvOpportunity {
  id: string;
  sport: string;
  sport_title: string;
  event_id: string;
  event: string;
  home_team: string;
  away_team: string;
  commence_time: string;
  live: boolean;
  market: MarketKey;
  market_label: string;
  outcome: string;
  point: number | null;
  /** player name for props, else null */
  player: string | null;
  bet: string;
  book: string;
  book_title: string;
  book_type: BookType;
  /** DFS breakeven note / "Exchange fees not included" */
  price_note?: string | null;
  /** outbound deep link to place the bet */
  link?: string | null;
  link_kind?: LinkKind | null;
  offered_american: number;
  offered_decimal: number;
  offered_implied_prob: number;
  fair_american: number;
  fair_prob: number;
  ev_pct: number;
  /** quarter Kelly %; null for DFS pick'em */
  kelly_pct: number | null;
  reference_books: string[];
  reference_count: number;
  sharp_reference: boolean;
  insufficient_reference: boolean;
  odds_timestamp: string;
}

export interface EvParams {
  min_ev_pct: number;
  min_ref_books: number;
  recommended_ref_books: number;
  stale_secs: number;
  exclude_push_lines: boolean;
  sharp_books: string[];
  sharp_weight: number;
  target_books: string[];
  target_filter_configured: boolean;
}

export interface EvEnvelope {
  generated_at: string;
  /** seconds since the upstream scan the data came from (manual mode) */
  scan_age_secs?: number | null;
  count: number;
  params: EvParams;
  opportunities: EvOpportunity[];
}

export interface ArbLeg {
  outcome: string;
  book: string;
  american: number;
  point: number | null;
  stake_pct: number;
}

export interface Arb {
  event_id: string;
  sport: string;
  home_team: string;
  away_team: string;
  commence_time: string;
  live: boolean;
  market: MarketKey;
  point: number | null;
  profit_pct: number;
  legs: ArbLeg[];
}

// ---------- DFS slip builder (CONTRACT "DFS slip builder") ----------
export interface SlipRule {
  book: string;
  legs: number;
  /** [hits, multiplier] tiers; power = single tier */
  payouts: [number, number][];
  breakeven_leg_prob: number;
}

export interface SlipLeg {
  bet: string;
  player: string | null;
  market: MarketKey;
  point: number | null;
  outcome: string;
  event: string;
  commence_time: string;
  fair_prob: number;
  fair_american: number;
  reference_count: number;
  sharp_reference: boolean;
  link?: string | null;
  link_kind?: LinkKind | null;
}

export interface Slip {
  book: string;
  book_title: string;
  entry_type: string;
  ev_pct: number;
  hit_prob_all: number;
  expected_return_multiple: number;
  breakeven_leg_prob: number;
  link?: string | null;
  link_kind?: LinkKind | null;
  legs: SlipLeg[];
}

export interface SlipsEnvelope {
  generated_at: string;
  scan_age_secs?: number | null;
  rules: SlipRule[];
  slips: Slip[];
}
