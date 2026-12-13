// Dev-only mock backend (enabled with VITE_MOCK=1). Serves contract-shaped
// fixtures and simulates the SSE stream by random-walking prices.
// URL flags for testing: ?mocksse=fail (SSE errors → polling fallback),
// ?mockapi=fail (every request fails → error states), ?mockslow=1 (2s latency),
// ?mocktargets=draftkings,fanduel (simulates a configured EV_TARGET_BOOKS allowlist),
// ?mockmode=auto (auto-polling; default is manual "budget mode": prices only change
// when POST /api/refresh is called, like the free plan).
import fx from './fixtures/screens.json';
import sportsFx from './fixtures/sports.json';
import booksFx from './fixtures/books.json';
import healthFx from './fixtures/health.json';
import type { Health, Market, OddsScreen, Sport, Book } from '../types';
import type { StreamLike } from '../lib/api';
import { buildSlips, deriveArbs, makeCell, probToAmerican, recomputeEvent, scanEv } from './derive';

const flag = (k: string) => new URLSearchParams(location.search).get(k);
const MANUAL = flag('mockmode') !== 'auto';
// In manual mode the snapshot on disk is pretend 14 minutes old.
let lastScanMs = Date.now() - (MANUAL ? 14 * 60e3 : 0);
const shift = Math.round((lastScanMs - Date.parse(fx.generated_at)) / 60e3) * 60e3;
const shiftIso = (s: string) => new Date(Date.parse(s) + shift).toISOString().replace(/\.\d{3}Z$/, 'Z');
const nowIso = () => new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');

const screens = new Map<string, OddsScreen>();
const skey = (sport: string, market: string) => `${sport}|${market}`;
interface Base { probs: number[]; points: (number | null)[] }
const bases = new Map<string, Base>();

for (const raw of (fx as unknown as { screens: OddsScreen[] }).screens) {
  const s = structuredClone(raw);
  s.updated_at = new Date(lastScanMs).toISOString().replace(/\.\d{3}Z$/, 'Z');
  for (const ev of s.events) {
    ev.commence_time = shiftIso(ev.commence_time);
    for (const o of ev.outcomes) for (const c of Object.values(o.cells)) c.last_update = shiftIso(c.last_update);
    // props screens hold many independent Over/Under pairs; game markets are one group
    const groups: [number, number][] =
      s.market === 'props' ? ev.outcomes.flatMap((_, i) => (i % 2 === 0 ? [[i, 2] as [number, number]] : [])) : [[0, ev.outcomes.length]];
    for (const b of s.books) {
      for (const [start, len] of groups) {
        const cs = ev.outcomes.slice(start, start + len).map((o) => o.cells[b]);
        if (cs.length === len && cs.every(Boolean)) {
          bases.set(`${s.sport}|${s.market}|${ev.id}|${b}|${start}`, { probs: cs.map((c) => 1 / c.decimal), points: cs.map((c) => c.point) });
        }
      }
    }
    recomputeEvent(ev, s.market);
  }
  screens.set(skey(s.sport, s.market), s);
}

type Listener = () => void;
const oddsListeners = new Map<string, Set<Listener>>();
const evListeners = new Set<Listener>();
let requestsRemaining = (healthFx as Health).requests_remaining ?? 0;
let lastPoll = new Date(lastScanMs).toISOString().replace(/\.\d{3}Z$/, 'Z');
const DAILY_BUDGET = 40;
const MONTHLY_BUDGET = 500;
let creditsToday = 9;
let creditsMonth = 121;

const randn = () => Math.sqrt(-2 * Math.log(Math.random() || 1e-9)) * Math.cos(2 * Math.PI * Math.random());
const clamp = (x: number) => Math.min(0.97, Math.max(0.03, x));

function tick() {
  const keys = [...bases.keys()];
  const dirty = new Set<string>();
  // Random mutations across all screens, plus a few on every screen someone is watching
  // so the visible grid always has activity to flash.
  const picks: string[] = [];
  for (let i = 0; i < 12; i++) picks.push(keys[Math.floor(Math.random() * keys.length)]);
  for (const [sk, ls] of oddsListeners) {
    if (!ls.size) continue;
    const own = keys.filter((k) => k.startsWith(`${sk}|`));
    for (let i = 0; i < 4 && own.length; i++) picks.push(own[Math.floor(Math.random() * own.length)]);
  }
  for (const k of picks) {
    const [sport, market, evId, book, startS] = k.split('|');
    const start = Number(startS);
    const s = screens.get(skey(sport, market))!;
    const ev = s.events.find((e) => e.id === evId);
    if (!ev) continue;
    const base = bases.get(k)!;
    const probs = base.probs.slice();
    const points = base.points.slice();
    const d = randn() * 0.012;
    probs[0] += d;
    probs[1] -= d;
    if (probs.length === 3) {
      const d2 = randn() * 0.006;
      probs[2] += d2;
      probs[0] -= d2 / 2;
      probs[1] -= d2 / 2;
    }
    if (market !== 'h2h' && market !== 'props' && Math.random() < 0.15) {
      const st = Math.random() < 0.5 ? -0.5 : 0.5;
      if (market === 'spreads') {
        points[0] = (points[0] ?? 0) + st;
        points[1] = (points[1] ?? 0) - st;
        probs[0] += st * 0.06;
        probs[1] -= st * 0.06;
      } else {
        points[0] = (points[0] ?? 0) + st;
        points[1] = (points[1] ?? 0) + st;
        probs[0] -= st * 0.06;
        probs[1] += st * 0.06;
      }
    }
    const lu = nowIso();
    probs.forEach((p, j) => {
      ev.outcomes[start + j].cells[book] = makeCell(probToAmerican(clamp(p)), points[j], lu);
    });
    recomputeEvent(ev, market as Market);
    dirty.add(skey(sport, market));
  }
  lastPoll = nowIso();
  requestsRemaining = Math.max(0, requestsRemaining - 1);
  for (const k of dirty) {
    screens.get(k)!.updated_at = lastPoll;
    oddsListeners.get(k)?.forEach((f) => f());
  }
  evListeners.forEach((f) => f());
}
if (!MANUAL) setInterval(tick, 1500);

const PROP_SPORTS = new Set(['basketball_nba', 'americanfootball_nfl']);
function estimate(sport: string): { main_credits: number; props_credits: number; events_in_window: number } {
  const sportsSel = (sportsFx as Sport[]).filter((s) => sport === 'all' || s.key === sport);
  let events = 0;
  for (const s of sportsSel) if (PROP_SPORTS.has(s.key)) events += screens.get(skey(s.key, 'props'))?.events.length ?? 0;
  return { main_credits: sportsSel.length * 3, props_credits: events * 3, events_in_window: events };
}

const bookTitles = new Map((booksFx as Book[]).map((b) => [b.key, b.title]));
const sportTitles = new Map((sportsFx as Sport[]).map((s) => [s.key, s.title]));
const targetBooks = (flag('mocktargets') ?? '').split(',').filter(Boolean);
const evEnvelope = (minEv = 0) => {
  const env = scanEv(screens.values(), { minEv, targetBooks, bookTitles, sportTitles, nowMs: MANUAL ? lastScanMs : Date.now() });
  env.generated_at = nowIso();
  env.scan_age_secs = Math.round((Date.now() - lastScanMs) / 1000);
  return env;
};

const slipsEnvelope = () => buildSlips(evEnvelope(-1000), bookTitles);

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

function sportsList(): Sport[] {
  return (sportsFx as Sport[]).map((s) => ({ ...s, event_count: screens.get(skey(s.key, 'h2h'))?.events.length ?? 0 }));
}

function filterSport<T extends { sport: string }>(rows: T[], sport: string | null): T[] {
  return !sport || sport === 'all' ? rows : rows.filter((r) => r.sport === sport);
}

// scheduled auto-scans (local wall-clock times), ?mockscan=none hides the schedule
const SCAN_TIMES = new URLSearchParams(location.search).get('mockscan') === 'none' ? [] : ['10:00', '14:00', '18:30'];
function nextScanIso(): string | null {
  if (!SCAN_TIMES.length) return null;
  const now = new Date();
  for (let day = 0; day < 2; day++) {
    for (const t of SCAN_TIMES) {
      const [h, m] = t.split(':').map(Number);
      const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() + day, h, m);
      if (d.getTime() > now.getTime()) return d.toISOString().replace(/\.\d{3}Z$/, 'Z');
    }
  }
  return null;
}

export async function mockFetch(path: string): Promise<unknown> {
  await sleep(flag('mockslow') ? 2000 : 60 + Math.random() * 120);
  if (flag('mockapi') === 'fail') throw new Error('Mock API failure (mockapi=fail)');
  const u = new URL(path, location.origin);
  const q = u.searchParams;
  switch (u.pathname) {
    case '/api/health':
      return {
        ...(healthFx as Health),
        requests_remaining: requestsRemaining,
        requests_used: 500 - requestsRemaining,
        last_poll: lastPoll,
        mode: MANUAL ? 'manual' : 'auto',
        daily_budget: DAILY_BUDGET,
        monthly_budget: MONTHLY_BUDGET,
        credits_today: creditsToday,
        credits_month: creditsMonth,
        last_scan: new Date(lastScanMs).toISOString().replace(/\.\d{3}Z$/, 'Z'),
        scan_times: SCAN_TIMES,
        next_scan: nextScanIso(),
      } satisfies Health;
    case '/api/slips': {
      const env = slipsEnvelope();
      const book = q.get('book');
      if (book) {
        env.slips = env.slips.filter((s) => s.book === book);
        env.rules = env.rules.filter((r) => r.book === book);
      }
      return env;
    }
    case '/api/refresh/estimate':
      return estimate(q.get('sport') || 'all');
    case '/api/sports':
      return sportsList();
    case '/api/books':
      return booksFx as Book[];
    case '/api/odds': {
      const s = screens.get(skey(q.get('sport') ?? '', q.get('market') ?? 'h2h'));
      if (!s) throw new Error(`404 unknown sport/market`);
      return structuredClone(s);
    }
    case '/api/ev': {
      const env = evEnvelope(Number(q.get('min_ev') ?? 0));
      const book = q.get('book');
      const market = q.get('market');
      const bt = q.get('book_type');
      env.opportunities = filterSport(env.opportunities, q.get('sport')).filter(
        (r) =>
          (!book || r.book === book) &&
          (!bt || r.book_type === bt) &&
          (!market || market === 'all' || (market === 'props' ? r.market.startsWith('player_') : r.market === market)),
      );
      env.count = env.opportunities.length;
      return env;
    }
    case '/api/arbs':
      return filterSport(deriveArbs(screens.values()), q.get('sport'));
  }
  throw new Error(`404 ${u.pathname}`);
}

export function mockStream(url: string): StreamLike {
  const u = new URL(url, location.origin);
  const handlers = new Map<string, (data: string) => void>();
  let onOpen: (() => void) | null = null;
  let onError: (() => void) | null = null;
  let closed = false;
  let unsub: (() => void) | null = null;
  const emit = (type: string, payload: unknown) => {
    if (!closed) handlers.get(type)?.(JSON.stringify(payload));
  };
  setTimeout(() => {
    if (closed) return;
    if (flag('mocksse') === 'fail' || flag('mockapi') === 'fail') {
      onError?.();
      return;
    }
    onOpen?.();
    if (u.searchParams.get('slips') === '1') {
      const f = () => emit('slips', slipsEnvelope());
      f();
      evListeners.add(f);
      unsub = () => evListeners.delete(f);
    } else if (u.searchParams.get('arbs') === '1') {
      const f = () => emit('arbs', deriveArbs(screens.values()));
      f();
      evListeners.add(f);
      unsub = () => evListeners.delete(f);
    } else if (u.searchParams.get('ev') === '1') {
      const f = () => emit('ev', evEnvelope());
      f();
      evListeners.add(f);
      unsub = () => evListeners.delete(f);
    } else {
      const k = skey(u.searchParams.get('sport') ?? '', u.searchParams.get('market') ?? 'h2h');
      const f = () => {
        const s = screens.get(k);
        if (s) emit('odds', s);
      };
      f();
      let set = oddsListeners.get(k);
      if (!set) oddsListeners.set(k, (set = new Set()));
      set.add(f);
      unsub = () => set!.delete(f);
    }
  }, 80);
  return {
    on: (type, fn) => void handlers.set(type, fn),
    onOpen: (fn) => void (onOpen = fn),
    onError: (fn) => void (onError = fn),
    close: () => {
      closed = true;
      unsub?.();
    },
  };
}

/** POST /api/refresh?sport=&props= — one manual scan within the daily/monthly budget. */
export async function mockPost(path: string): Promise<unknown> {
  await sleep(900 + Math.random() * 600);
  if (flag('mockapi') === 'fail') throw new Error('Mock API failure (mockapi=fail)');
  const u = new URL(path, location.origin);
  if (u.pathname !== '/api/refresh') throw new Error(`404 ${u.pathname}`);
  const est = estimate(u.searchParams.get('sport') || 'all');
  const left = () => Math.min(DAILY_BUDGET - creditsToday, MONTHLY_BUDGET - creditsMonth);
  let spent = 0;
  let skipped: string | null = null;
  if (est.main_credits > left()) {
    skipped = `Main markets need ${est.main_credits} credits but only ${left()} left in today's budget`;
  } else {
    spent += est.main_credits;
    creditsToday += est.main_credits;
    creditsMonth += est.main_credits;
    if (u.searchParams.get('props') === '1') {
      if (est.props_credits > left()) skipped = `Props skipped: need ${est.props_credits} credits, ${left()} left today`;
      else {
        spent += est.props_credits;
        creditsToday += est.props_credits;
        creditsMonth += est.props_credits;
      }
    }
  }
  if (spent > 0) {
    lastScanMs = Date.now();
    // A real scan re-quotes every book for the scanned sport(s): refresh timestamps.
    const sp = u.searchParams.get('sport') || 'all';
    const ts = nowIso();
    for (const scr of screens.values()) {
      if (sp !== 'all' && scr.sport !== sp) continue;
      for (const ev of scr.events) for (const o of ev.outcomes) for (const c of Object.values(o.cells)) c.last_update = ts;
    }
    for (let i = 0; i < 10; i++) tick(); // tick() notifies stream subscribers
    requestsRemaining = Math.max(0, requestsRemaining - spent);
  }
  return { ok: spent > 0, credits_spent: spent, credits_today: creditsToday, daily_budget: DAILY_BUDGET, skipped_reason: skipped };
}
