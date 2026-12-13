// Dev-only: re-derives the contract's computed fields (consensus/best/best_line/
// fair/ev) plus /api/ev and /api/arbs from raw cells. Mirrors CONTRACT.md rules.
// Self-contained (type-only imports) so gen-fixtures.ts can run under
// `node --experimental-strip-types`.
import type { Arb, BookType, LinkKind, Cell, Slip, SlipRule, SlipsEnvelope, EvEnvelope, EvOpportunity, Market, OddsEvent, OddsScreen, Outcome, PriceRef } from '../types';

export const SHARP_BOOKS = new Set(['pinnacle', 'circasports', 'betonlineag', 'lowvig', 'betcris']);

export const round2 = (x: number): number => Math.round(x * 100) / 100;
export const round3 = (x: number): number => Math.round(x * 1000) / 1000;

export function americanToDecimal(a: number): number {
  return a > 0 ? 1 + a / 100 : 1 + 100 / -a;
}

export function decimalToAmerican(d: number): number {
  if (d >= 2) return Math.round((d - 1) * 100);
  const v = Math.round(-100 / (d - 1));
  return v > -100 ? -100 : v;
}

export const probToAmerican = (p: number): number => decimalToAmerican(1 / p);

export function makeCell(american: number, point: number | null, lastUpdate: string): Cell {
  return { point, american, decimal: round3(americanToDecimal(american)), last_update: lastUpdate };
}

function consensus(points: number[]): number | null {
  if (!points.length) return null;
  const counts = new Map<number, number>();
  for (const p of points) counts.set(p, (counts.get(p) ?? 0) + 1);
  const s = [...points].sort((a, b) => a - b);
  const n = s.length;
  const median = n % 2 ? s[(n - 1) / 2] : (s[n / 2 - 1] + s[n / 2]) / 2;
  let best: number | null = null;
  let bc = -1;
  for (const [p, c] of counts) {
    if (c > bc || (c === bc && best !== null && Math.abs(p - median) < Math.abs(best - median))) {
      best = p;
      bc = c;
    }
  }
  return best;
}

export const BOOK_TYPES: Record<string, BookType> = {
  kalshi: 'exchange', polymarket: 'exchange', polymarket_us: 'exchange', novig: 'exchange', prophetx: 'exchange',
  prizepicks: 'dfs', underdog: 'dfs', pick6: 'dfs', dabble_us_dfs: 'dfs', parlayplay: 'dfs',
};
export const DFS_BREAKEVEN_PROB = 0.5421;

// ----- DFS slip rules (SLIP_RULES default from the contract, subset present in the mock) -----
export const SLIP_RULES_STR = 'underdog:2:2=3;prizepicks:3:3=5;pick6:3:3=5';
type Rule = Omit<SlipRule, 'breakeven_leg_prob'>;
export function parseRules(s: string): Rule[] {
  return s.split(';').filter(Boolean).map((part) => {
    const [book, legs, pays] = part.split(':');
    return { book, legs: Number(legs), payouts: pays.split(',').map((t) => t.split('=').map(Number) as [number, number]) };
  });
}
/** P(k hits) for independent legs (Poisson-binomial). */
function hitDist(probs: number[]): number[] {
  let d = [1];
  for (const p of probs) {
    const n = new Array<number>(d.length + 1).fill(0);
    d.forEach((x, k) => {
      n[k] += x * (1 - p);
      n[k + 1] += x * p;
    });
    d = n;
  }
  return d;
}
export function entryEv(probs: number[], rule: Rule): number {
  const d = hitDist(probs);
  return rule.payouts.reduce((a, [k, m]) => a + (d[k] ?? 0) * m, 0) - 1;
}
export function legBreakeven(rule: Rule): number {
  let lo = 0, hi = 1;
  for (let i = 0; i < 60; i++) {
    const mid = (lo + hi) / 2;
    if (entryEv(new Array<number>(rule.legs).fill(mid), rule) < 0) lo = mid;
    else hi = mid;
  }
  return (lo + hi) / 2;
}
export const SLIP_RULES: SlipRule[] = parseRules(SLIP_RULES_STR).map((r) => ({ ...r, breakeven_leg_prob: Math.round(legBreakeven(r) * 1e4) / 1e4 }));
const RULE_BY_BOOK = new Map(SLIP_RULES.map((r) => [r.book, r]));
/** Per-book DFS breakeven: the book's slip rule when one exists, else DFS_BREAKEVEN_PROB. */
export const dfsBreakeven = (book: string) => RULE_BY_BOOK.get(book)?.breakeven_leg_prob ?? DFS_BREAKEVEN_PROB;
export const dfsPriceNote = (book: string) => {
  const r = RULE_BY_BOOK.get(book);
  const be = (dfsBreakeven(book) * 100).toFixed(2);
  return r
    ? `DFS pick'em: EV vs ${be}% leg breakeven (${r.legs}-pick, pays ${r.payouts.map(([k, m]) => `${k}/${r.legs}=${m}x`).join(', ')}); payout multipliers vary — verify in app`
    : `DFS pick'em: EV vs ${be}% breakeven; real payout depends on entry multiplier`;
};
export const EXCHANGE_PRICE_NOTE = 'Exchange fees not included';

// ---------- mock outbound links (placeholder hosts; the real server supplies real deep links) ----------
const BETSLIP_BOOKS = new Set(['draftkings', 'fanduel', 'betmgm', 'underdog', 'prizepicks']);
const APP_ONLY_BOOKS = new Set(['dabble', 'parlayplay', 'betr_us_dfs', 'pick6']);
export function mockLink(book: string, bt: string, eventId: string, selection: string): { link: string | null; link_kind: LinkKind | null } {
  if (book === 'fliff') return { link: null, link_kind: null };
  const base = `https://${book.replace(/_/g, '-')}.example.com`;
  if (APP_ONLY_BOOKS.has(book)) return { link: `${base}/app`, link_kind: 'app' };
  if (BETSLIP_BOOKS.has(book)) return { link: `${base}/betslip?add=${encodeURIComponent(selection)}`, link_kind: 'betslip' };
  if (bt === 'exchange') return { link: `${base}/markets/${encodeURIComponent(eventId)}`, link_kind: 'market' };
  return { link: `${base}/event/${encodeURIComponent(eventId)}`, link_kind: 'event' };
}
const isOver = (name: string) => name === 'Over' || / Over /.test(name);

export interface PropMeta { player: string; stat: string; key: string; side: string; point: number }
export function parseProp(name: string): PropMeta | null {
  const m = /^(.*) (Over|Under|Yes|No) (-?[\d.]+) · (.*)$/.exec(name);
  if (!m) return null;
  return { player: m[1], side: m[2], point: Number(m[3]), stat: m[4], key: `player_${m[4].toLowerCase().replace(/[^a-z0-9]+/g, '_')}` };
}

/** Splits an event into independent markets: props screens hold many Over/Under pairs. */
interface Sub { ev: OddsEvent; market: Exclude<Market, 'props'>; prop: PropMeta | null }
function subMarkets(ev: OddsEvent, market: Market): Sub[] {
  if (market !== 'props') return [{ ev, market, prop: null }];
  const subs: Sub[] = [];
  for (let i = 0; i + 1 < ev.outcomes.length; i += 2) {
    const outs: Outcome[] = [ev.outcomes[i], ev.outcomes[i + 1]];
    subs.push({ ev: { ...ev, outcomes: outs }, market: 'totals', prop: parseProp(outs[0].name) });
  }
  return subs;
}

export function recomputeEvent(ev: OddsEvent, market: Market): void {
  for (const sub of subMarkets(ev, market)) recomputeCore(sub.ev, sub.market);
}

function recomputeCore(ev: OddsEvent, market: Exclude<Market, 'props'>): void {
  for (const o of ev.outcomes) {
    const cells = Object.entries(o.cells);
    o.consensus_point =
      market === 'h2h' ? null : consensus(cells.map(([, c]) => c.point).filter((p): p is number => p !== null));
    let best: PriceRef | null = null;
    let bestDec = 0;
    for (const [book, c] of cells) {
      if (c.point === o.consensus_point && c.decimal > bestDec) {
        bestDec = c.decimal;
        best = { book, american: c.american, point: c.point };
      }
    }
    o.best = best;
    o.best_line = null;
    if (market !== 'h2h') {
      const fav = (p: number) => (market === 'totals' && isOver(o.name) ? -p : p);
      let bp: number | null = null;
      for (const [, c] of cells) if (c.point !== null && (bp === null || fav(c.point) > fav(bp))) bp = c.point;
      if (bp !== null && bp !== o.consensus_point) {
        let bl: PriceRef | null = null;
        let bd = 0;
        for (const [book, c] of cells) {
          if (c.point === bp && c.decimal > bd) {
            bd = c.decimal;
            bl = { book, american: c.american, point: c.point };
          }
        }
        o.best_line = bl;
      }
    }
  }
  // fair: devig each book with a full market at the consensus points, weighted mean.
  const books = new Set<string>();
  for (const o of ev.outcomes) for (const b of Object.keys(o.cells)) books.add(b);
  const acc = ev.outcomes.map(() => 0);
  let wsum = 0;
  for (const b of books) {
    const imps: number[] = [];
    for (const o of ev.outcomes) {
      const c = o.cells[b];
      if (!c || c.point !== o.consensus_point) break;
      imps.push(1 / c.decimal);
    }
    if (imps.length !== ev.outcomes.length) continue;
    const s = imps.reduce((a, x) => a + x, 0);
    const w = SHARP_BOOKS.has(b) ? 3 : 1;
    imps.forEach((x, i) => (acc[i] += (x / s) * w));
    wsum += w;
  }
  ev.outcomes.forEach((o, i) => {
    if (!wsum) {
      o.fair_prob = null;
      o.fair_american = null;
      o.ev_pct = null;
      return;
    }
    const p = acc[i] / wsum;
    o.fair_prob = Math.round(p * 1e4) / 1e4;
    o.fair_american = probToAmerican(p);
    o.ev_pct = o.best ? round2((p * americanToDecimal(o.best.american) - 1) * 100) : null;
  });
  annotateCellEv(ev, market);
}

// ---------- +EV engine (CONTRACT "GET /api/ev" methodology) ----------
export const SHARP_WEIGHT = 3;
export const MIN_REF_BOOKS = 2;
export const RECOMMENDED_REF_BOOKS = 4;
export const STALE_SECS = 300;
const MARKET_LABELS: Record<string, string> = { h2h: 'Moneyline', spreads: 'Spread', totals: 'Total' };

/** One exact line: per-book complete market (one cell per outcome). */
interface LineGroup {
  books: Map<string, Cell[]>;
}

/** Group complete markets by exact line. Spreads: o0 at p & o1 at -p; totals: both at p; h2h: all outcomes. */
function lineGroups(ev: OddsEvent, market: Market, nowMs: number | null): Map<string, LineGroup> {
  const groups = new Map<string, LineGroup>();
  const books = new Set<string>();
  for (const o of ev.outcomes) for (const b of Object.keys(o.cells)) books.add(b);
  for (const b of books) {
    const cs = ev.outcomes.map((o) => o.cells[b]);
    if (cs.some((c) => !c)) continue;
    if (nowMs !== null && cs.some((c) => nowMs - Date.parse(c.last_update) > STALE_SECS * 1000)) continue;
    let key = 'ml';
    if (market === 'spreads') {
      if (cs.length !== 2 || cs[0].point === null || cs[1].point !== -cs[0].point) continue;
      key = String(cs[0].point);
    } else if (market === 'totals') {
      if (cs.length !== 2 || cs[0].point === null || cs[1].point !== cs[0].point) continue;
      key = String(cs[0].point);
    }
    let g = groups.get(key);
    if (!g) groups.set(key, (g = { books: new Map() }));
    g.books.set(b, cs);
  }
  return groups;
}

interface LooResult { fair: number[]; refs: string[] }
function leaveOneOut(g: LineGroup, target: string): LooResult | null {
  const refs = [...g.books.keys()].filter((b) => b !== target);
  if (refs.length < MIN_REF_BOOKS) return null;
  const n = g.books.get(target)!.length;
  const acc = new Array<number>(n).fill(0);
  let wsum = 0;
  for (const r of refs) {
    const imps = g.books.get(r)!.map((c) => 1 / c.decimal);
    const s = imps.reduce((a, x) => a + x, 0);
    const w = SHARP_BOOKS.has(r) ? SHARP_WEIGHT : 1;
    imps.forEach((x, i) => (acc[i] += (x / s) * w));
    wsum += w;
  }
  const fair = acc.map((x) => x / wsum);
  const t = fair.reduce((a, x) => a + x, 0);
  return { fair: fair.map((x) => x / t), refs };
}

const isPushLine = (market: Market, key: string) => market !== 'h2h' && Number.isInteger(Number(key));

/** Sets cells[*].ev_pct (leave-one-out at the cell's exact line). */
function annotateCellEv(ev: OddsEvent, market: Exclude<Market, 'props'>): void {
  for (const o of ev.outcomes) for (const c of Object.values(o.cells)) c.ev_pct = null;
  for (const [key, g] of lineGroups(ev, market, null)) {
    if (isPushLine(market, key)) continue;
    for (const [b, cs] of g.books) {
      const r = leaveOneOut(g, b);
      if (!r) continue;
      const dfs = BOOK_TYPES[b] === 'dfs';
      cs.forEach((c, i) => (c.ev_pct = round2((dfs ? r.fair[i] / dfsBreakeven(b) - 1 : r.fair[i] * c.decimal - 1) * 100)));
    }
  }
}

export function fmtBet(outcome: string, market: string, point: number | null): string {
  if (point === null || market === 'h2h') return outcome;
  if (market === 'totals') return `${outcome} ${point}`;
  return `${outcome} ${point > 0 ? '+' : ''}${point}`;
}

export interface ScanOpts {
  minEv?: number;
  targetBooks?: string[];
  bookTitles?: Map<string, string>;
  sportTitles?: Map<string, string>;
  nowMs?: number;
}

export function scanEv(screens: Iterable<OddsScreen>, o: ScanOpts = {}): EvEnvelope {
  const min = o.minEv ?? 0;
  const targets = o.targetBooks ?? [];
  const now = o.nowMs ?? Date.now();
  const opps: EvOpportunity[] = [];
  for (const s of screens) {
    for (const ev0 of s.events) for (const { ev, market, prop } of subMarkets(ev0, s.market)) {
      for (const [key, g] of lineGroups(ev, market, now)) {
        if (isPushLine(market, key)) continue;
        for (const [b, cs] of g.books) {
          if (targets.length && !targets.includes(b)) continue;
          const r = leaveOneOut(g, b);
          if (!r) continue;
          cs.forEach((c, i) => {
            const fp = r.fair[i];
            const dfs = BOOK_TYPES[b] === 'dfs';
            const be = dfsBreakeven(b);
            const evp = (dfs ? fp / be - 1 : fp * c.decimal - 1) * 100;
            if (evp < min) return;
            const bdec = c.decimal - 1;
            const offAm = dfs ? probToAmerican(be) : c.american;
            const outcome = prop ? (i === 0 ? prop.side : ev.outcomes[1].name.includes(' Under ') ? 'Under' : 'No') : ev.outcomes[i].name;
            const mkey = prop ? prop.key : market;
            const bt = BOOK_TYPES[b] ?? 'sportsbook';
            const sharp = r.refs.some((x) => SHARP_BOOKS.has(x));
            opps.push({
              id: `${ev.id}|${mkey}|${prop ? `${prop.player} ` : ''}${outcome}|${c.point ?? ''}|${b}`,
              sport: s.sport,
              sport_title: o.sportTitles?.get(s.sport) ?? s.sport,
              event_id: ev.id,
              event: `${ev.away_team} @ ${ev.home_team}`,
              home_team: ev.home_team,
              away_team: ev.away_team,
              commence_time: ev.commence_time,
              live: ev.live,
              market: mkey,
              market_label: prop ? `Player ${prop.stat}` : MARKET_LABELS[market],
              outcome,
              point: c.point,
              player: prop?.player ?? null,
              bet: prop ? `${prop.player} ${outcome} ${c.point} ${prop.stat}` : fmtBet(outcome, market, c.point),
              book: b,
              book_title: o.bookTitles?.get(b) ?? b,
              book_type: bt,
              price_note: bt === 'dfs' ? dfsPriceNote(b) : bt === 'exchange' ? EXCHANGE_PRICE_NOTE : null,
              ...mockLink(b, bt, ev.id, `${ev.id}:${mkey}:${prop ? `${prop.player}:` : ''}${outcome}:${c.point ?? ''}`),
              offered_american: offAm,
              offered_decimal: round2(dfs ? 1 / be : c.decimal),
              offered_implied_prob: dfs ? be : Math.round((1 / c.decimal) * 1e4) / 1e4,
              fair_american: probToAmerican(fp),
              fair_prob: Math.round(fp * 1e4) / 1e4,
              ev_pct: round2(evp),
              kelly_pct: dfs ? null : round2(Math.max(0, (bdec * fp - (1 - fp)) / bdec) * 25),
              reference_books: r.refs,
              reference_count: r.refs.length,
              sharp_reference: sharp,
              insufficient_reference: r.refs.length < RECOMMENDED_REF_BOOKS || !sharp,
              odds_timestamp: c.last_update,
            });
          });
        }
      }
    }
  }
  opps.sort(
    (a, b) =>
      b.ev_pct - a.ev_pct ||
      b.reference_count - a.reference_count ||
      a.event_id.localeCompare(b.event_id) ||
      a.book.localeCompare(b.book),
  );
  return {
    generated_at: new Date(now).toISOString().replace(/\.\d{3}Z$/, 'Z'),
    count: opps.length,
    params: {
      min_ev_pct: min,
      min_ref_books: MIN_REF_BOOKS,
      recommended_ref_books: RECOMMENDED_REF_BOOKS,
      stale_secs: STALE_SECS,
      exclude_push_lines: true,
      sharp_books: [...SHARP_BOOKS],
      sharp_weight: SHARP_WEIGHT,
      target_books: targets,
      target_filter_configured: targets.length > 0,
    },
    opportunities: opps,
  };
}

type Pick = { book: string; c: Cell };
function bestAt(cells: Record<string, Cell>, point: number | null): Pick | null {
  let r: Pick | null = null;
  for (const [book, c] of Object.entries(cells)) if (c.point === point && (!r || c.decimal > r.c.decimal)) r = { book, c };
  return r;
}

export function deriveArbs(screens: Iterable<OddsScreen>): Arb[] {
  const out: Arb[] = [];
  for (const s of screens) {
    for (const ev0 of s.events) for (const { ev, market, prop } of subMarkets(ev0, s.market)) {
      const os = ev.outcomes;
      const candidates: { point: number | null; picks: (Pick | null)[] }[] = [];
      if (market === 'h2h') {
        candidates.push({ point: null, picks: os.map((o) => bestAt(o.cells, null)) });
      } else if (os.length === 2) {
        const pts = new Set<number>();
        for (const c of Object.values(os[0].cells)) if (c.point !== null) pts.add(c.point);
        for (const p of pts) {
          const other = market === 'spreads' ? -p : p;
          candidates.push({ point: p, picks: [bestAt(os[0].cells, p), bestAt(os[1].cells, other)] });
        }
      }
      let top: Arb | null = null;
      for (const cand of candidates) {
        if (cand.picks.some((x) => !x)) continue;
        const picks = cand.picks as Pick[];
        const inv = picks.reduce((a, x) => a + 1 / x.c.decimal, 0);
        if (inv >= 1) continue;
        const arb: Arb = {
          event_id: ev.id,
          sport: s.sport,
          home_team: ev.home_team,
          away_team: ev.away_team,
          commence_time: ev.commence_time,
          live: ev.live,
          market: prop ? prop.key : market,
          point: cand.point,
          profit_pct: round2((1 / inv - 1) * 100),
          legs: picks.map((x, i) => ({
            outcome: os[i].name,
            book: x.book,
            american: x.c.american,
            point: x.c.point,
            stake_pct: round2(((1 / x.c.decimal) / inv) * 100),
          })),
        };
        if (!top || arb.profit_pct > top.profit_pct) top = arb;
      }
      if (top) out.push(top);
    }
  }
  return out.sort((a, b) => b.profit_pct - a.profit_pct);
}

// ---------- DFS slip builder ----------
function slipLink(book: string, legs: EvOpportunity[]): { link: string | null; link_kind: LinkKind | null } {
  const first = legs[0];
  if (!first?.link) return { link: null, link_kind: null };
  if (first.link_kind !== 'betslip') return { link: first.link, link_kind: first.link_kind ?? 'app' };
  const base = `https://${book.replace(/_/g, '-')}.example.com`;
  return { link: `${base}/betslip?add=${legs.map((l) => encodeURIComponent(l.id)).join(',')}`, link_kind: 'betslip' };
}
export function buildSlips(env: EvEnvelope, bookTitles?: Map<string, string>, opts = { maxCandidates: 15, topN: 10, minEv: 0 }): SlipsEnvelope {
  const slips: Slip[] = [];
  for (const rule of SLIP_RULES) {
    const cands = env.opportunities
      .filter((o) => o.book === rule.book && o.player && !o.insufficient_reference)
      .sort((a, b) => b.fair_prob - a.fair_prob)
      .slice(0, opts.maxCandidates);
    const found: Slip[] = [];
    const pick = (start: number, chosen: typeof cands) => {
      if (chosen.length === rule.legs) {
        const probs = chosen.map((c) => c.fair_prob);
        const ev = entryEv(probs, rule) * 100;
        if (ev < opts.minEv) return;
        const all = probs.reduce((a, p) => a * p, 1);
        found.push({
          book: rule.book,
          book_title: bookTitles?.get(rule.book) ?? rule.book,
          entry_type: `${rule.legs}-pick ${rule.payouts.length > 1 ? 'flex' : 'power'}`,
          ev_pct: round2(ev),
          hit_prob_all: Math.round(all * 1e4) / 1e4,
          expected_return_multiple: round2(ev / 100 + 1),
          breakeven_leg_prob: rule.breakeven_leg_prob,
          ...slipLink(rule.book, chosen),
          legs: chosen.map((c) => ({
            bet: c.bet, player: c.player, market: c.market, point: c.point, outcome: c.outcome, event: c.event,
            commence_time: c.commence_time, fair_prob: c.fair_prob, fair_american: c.fair_american,
            reference_count: c.reference_count, sharp_reference: c.sharp_reference,
            link: c.link ?? null, link_kind: c.link_kind ?? null,
          })),
        });
        return;
      }
      for (let i = start; i < cands.length; i++) {
        const c = cands[i];
        // distinct players and distinct games (independence assumption)
        if (chosen.some((x) => x.player === c.player || x.event_id === c.event_id)) continue;
        pick(i + 1, [...chosen, c]);
      }
    };
    pick(0, []);
    found.sort((a, b) => b.ev_pct - a.ev_pct || a.legs.map((l) => l.bet).join().localeCompare(b.legs.map((l) => l.bet).join()));
    slips.push(...found.slice(0, opts.topN));
  }
  return { generated_at: env.generated_at, scan_age_secs: env.scan_age_secs ?? null, rules: SLIP_RULES, slips };
}
