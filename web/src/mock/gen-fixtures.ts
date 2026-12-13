// Generates deterministic, contract-shaped fixture JSON for the dev mock.
// Run: npm run gen:fixtures   (node --experimental-strip-types)
import { writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { BOOK_TYPES, buildSlips, makeCell, probToAmerican, recomputeEvent, scanEv } from './derive.ts';
import type { Book, Health, Market, OddsEvent, OddsScreen, Outcome, Sport } from '../types';

const OUT = join(dirname(fileURLToPath(import.meta.url)), 'fixtures');

let seed = 20261213;
function rnd(): number {
  seed |= 0;
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const randn = () => Math.sqrt(-2 * Math.log(rnd() || 1e-9)) * Math.cos(2 * Math.PI * rnd());
const pick = <T,>(xs: T[]): T => xs[Math.floor(rnd() * xs.length)];
const half = (x: number) => Math.round(x * 2) / 2;
const clamp = (x: number, a = 0.03, b = 0.97) => Math.min(b, Math.max(a, x));

const BOOKS: Book[] = [
  { key: 'draftkings', title: 'DraftKings', sharp: false },
  { key: 'fanduel', title: 'FanDuel', sharp: false },
  { key: 'betmgm', title: 'BetMGM', sharp: false },
  { key: 'williamhill_us', title: 'Caesars', sharp: false },
  { key: 'espnbet', title: 'ESPN BET', sharp: false },
  { key: 'fanatics', title: 'Fanatics', sharp: false },
  { key: 'betrivers', title: 'BetRivers', sharp: false },
  { key: 'hardrockbet', title: 'Hard Rock Bet', sharp: false },
  { key: 'ballybet', title: 'Bally Bet', sharp: false },
  { key: 'bovada', title: 'Bovada', sharp: false },
  { key: 'betus', title: 'BetUS', sharp: false },
  { key: 'pinnacle', title: 'Pinnacle', sharp: true },
  { key: 'betonlineag', title: 'BetOnline.ag', sharp: true },
  { key: 'lowvig', title: 'LowVig.ag', sharp: true },
  { key: 'fliff', title: 'Fliff', sharp: false },
  { key: 'kalshi', title: 'Kalshi', sharp: false },
  { key: 'polymarket_us', title: 'Polymarket US', sharp: false },
  { key: 'underdog', title: 'Underdog', sharp: false },
  { key: 'prizepicks', title: 'PrizePicks', sharp: false },
  { key: 'pick6', title: 'DraftKings Pick6', sharp: false },
];
const EXCHANGES = new Set(['kalshi', 'polymarket_us']);
const DFS = new Set(['underdog', 'prizepicks', 'pick6']);
const PROP_BOOKS = ['draftkings', 'fanduel', 'betmgm', 'williamhill_us', 'espnbet', 'fanatics', 'fliff', 'pinnacle', 'betonlineag', 'underdog', 'prizepicks', 'pick6'];
// Player props: [sportKey, stat, mean line, sd, players per team]
const PROPS: Record<string, { stats: [string, number, number][]; players: Record<string, string[]> }> = {
  basketball_nba: {
    stats: [['Points', 22, 6], ['Rebounds', 7.5, 2.5], ['Assists', 5.5, 2]],
    players: {
      'Boston Celtics': ['Jayson Tatum', 'Jaylen Brown'], 'Los Angeles Lakers': ['LeBron James', 'Anthony Davis'],
      'Denver Nuggets': ['Nikola Jokic', 'Jamal Murray'], 'Milwaukee Bucks': ['Giannis Antetokounmpo', 'Damian Lillard'],
      'Golden State Warriors': ['Stephen Curry', 'Draymond Green'], 'Phoenix Suns': ['Kevin Durant', 'Devin Booker'],
      'New York Knicks': ['Jalen Brunson', 'Karl-Anthony Towns'], 'Miami Heat': ['Bam Adebayo', 'Tyler Herro'],
      'Dallas Mavericks': ['Luka Doncic', 'Kyrie Irving'], 'Oklahoma City Thunder': ['Shai Gilgeous-Alexander', 'Chet Holmgren'],
      'Cleveland Cavaliers': ['Donovan Mitchell', 'Evan Mobley'], 'Minnesota Timberwolves': ['Anthony Edwards', 'Rudy Gobert'],
    },
  },
  americanfootball_nfl: {
    stats: [['Pass Yds', 255, 25], ['Rush Yds', 32, 12], ['Pass Attempts', 33, 3]],
    players: {
      'Kansas City Chiefs': ['Patrick Mahomes'], 'Buffalo Bills': ['Josh Allen'], 'Philadelphia Eagles': ['Jalen Hurts'],
      'Dallas Cowboys': ['Dak Prescott'], 'San Francisco 49ers': ['Brock Purdy'], 'Detroit Lions': ['Jared Goff'],
      'Baltimore Ravens': ['Lamar Jackson'], 'Cincinnati Bengals': ['Joe Burrow'], 'Green Bay Packers': ['Jordan Love'],
      'Miami Dolphins': ['Tua Tagovailoa'],
    },
  },
};
const VIG: Record<string, number> = { pinnacle: 0.025, betonlineag: 0.03, lowvig: 0.02, bovada: 0.055, betus: 0.06 };
const NOISE: Record<string, number> = { pinnacle: 0.006, lowvig: 0.008, bovada: 0.02, betus: 0.022 };

interface SportDef {
  sport: Sport;
  teams: string[];
  offsetsH: number[]; // start offsets (hours from base); negative = live
  threeWay?: boolean;
  spread: (pHome: number) => { line: number; cover: number }; // home line + home cover prob at that line
  spreadK: number; // cover prob change per point
  spreadDiff: number; // prob a book posts a different spread
  total: () => number;
  totalK: number;
  totalDiff: number;
}

const ptsSpread = (scale: number) => (p: number) => {
  let l = -half((p - 0.5) * scale);
  if (l === 0) l = p >= 0.5 ? -0.5 : 0.5;
  if (Number.isInteger(l) && rnd() < 0.6) l += l < 0 ? -0.5 : 0.5;
  return { line: l, cover: clamp(0.5 + randn() * 0.02) };
};

const SPORTS: SportDef[] = [
  {
    sport: { key: 'basketball_nba', title: 'NBA', group: 'Basketball', event_count: 0 },
    teams: ['Boston Celtics', 'Los Angeles Lakers', 'Denver Nuggets', 'Milwaukee Bucks', 'Golden State Warriors', 'Phoenix Suns', 'New York Knicks', 'Miami Heat', 'Dallas Mavericks', 'Oklahoma City Thunder', 'Cleveland Cavaliers', 'Minnesota Timberwolves'],
    offsetsH: [-1.2, 1, 1, 1.5, 2.5, 25],
    spread: ptsSpread(30), spreadK: 0.03, spreadDiff: 0.3,
    total: () => half(226 + randn() * 7), totalK: 0.022, totalDiff: 0.3,
  },
  {
    sport: { key: 'americanfootball_nfl', title: 'NFL', group: 'American Football', event_count: 0 },
    teams: ['Kansas City Chiefs', 'Buffalo Bills', 'Philadelphia Eagles', 'Dallas Cowboys', 'San Francisco 49ers', 'Detroit Lions', 'Baltimore Ravens', 'Cincinnati Bengals', 'Green Bay Packers', 'Miami Dolphins'],
    offsetsH: [20, 23, 23, 26.5, 47],
    spread: ptsSpread(28), spreadK: 0.03, spreadDiff: 0.3,
    total: () => half(44.5 + randn() * 4), totalK: 0.03, totalDiff: 0.25,
  },
  {
    sport: { key: 'icehockey_nhl', title: 'NHL', group: 'Ice Hockey', event_count: 0 },
    teams: ['Edmonton Oilers', 'Florida Panthers', 'New York Rangers', 'Colorado Avalanche', 'Toronto Maple Leafs', 'Vegas Golden Knights', 'Dallas Stars', 'Boston Bruins'],
    offsetsH: [-0.7, 0.5, 1, 26],
    spread: (p) => ({ line: p >= 0.5 ? -1.5 : 1.5, cover: clamp(p >= 0.5 ? 0.36 + (p - 0.5) * 0.6 : 0.64 + (p - 0.5) * 0.6) }),
    spreadK: 0.1, spreadDiff: 0,
    total: () => (rnd() < 0.6 ? 6.5 : 6), totalK: 0.12, totalDiff: 0.12,
  },
  {
    sport: { key: 'soccer_epl', title: 'EPL', group: 'Soccer', event_count: 0 },
    teams: ['Arsenal', 'Chelsea', 'Liverpool', 'Manchester City', 'Tottenham Hotspur', 'Newcastle United', 'Aston Villa', 'Brighton and Hove Albion'],
    offsetsH: [-1, 18, 20.5, 44],
    threeWay: true,
    spread: (p) => ({ line: p >= 0.5 ? -0.5 : 0.5, cover: clamp(p >= 0.5 ? p - 0.12 : 1 - (1 - p - 0.12)) }),
    spreadK: 0.12, spreadDiff: 0,
    total: () => (rnd() < 0.7 ? 2.5 : 3), totalK: 0.13, totalDiff: 0.12,
  },
  {
    sport: { key: 'basketball_ncaab', title: 'NCAAB', group: 'Basketball', event_count: 0 },
    teams: ['Duke Blue Devils', 'North Carolina Tar Heels', 'Kansas Jayhawks', 'Kentucky Wildcats', 'Gonzaga Bulldogs', 'UConn Huskies', 'Houston Cougars', 'Purdue Boilermakers'],
    offsetsH: [0.5, 2, 3, 26],
    spread: ptsSpread(34), spreadK: 0.03, spreadDiff: 0.3,
    total: () => half(145 + randn() * 7), totalK: 0.022, totalDiff: 0.3,
  },
  {
    sport: { key: 'americanfootball_ncaaf', title: 'NCAAF', group: 'American Football', event_count: 0 },
    teams: ['Alabama Crimson Tide', 'Georgia Bulldogs', 'Ohio State Buckeyes', 'Michigan Wolverines', 'Texas Longhorns', 'Oregon Ducks'],
    offsetsH: [30, 50, 70],
    spread: ptsSpread(40), spreadK: 0.025, spreadDiff: 0.3,
    total: () => half(52 + randn() * 6), totalK: 0.025, totalDiff: 0.25,
  },
];

// Deliberately soft prices so the EV / Arbitrage pages have content.
// [sportKey, eventIndex, market, book, outcomeIndex, implied-prob delta]
const INJECT: [string, number, Market, string, number, number][] = [
  ['basketball_nba', 2, 'h2h', 'betrivers', 0, -0.06],
  ['americanfootball_nfl', 1, 'totals', 'hardrockbet', 0, -0.05],
  ['soccer_epl', 2, 'h2h', 'bovada', 2, -0.05],
  ['basketball_ncaab', 1, 'spreads', 'fanatics', 0, -0.055],
  ['basketball_nba', 0, 'spreads', 'espnbet', 1, -0.035],
  ['icehockey_nhl', 1, 'h2h', 'ballybet', 1, -0.03],
];

const pd0 = (d: SportDef) => !!PROPS[d.sport.key];
const base = new Date();
base.setUTCMinutes(0, 0, 0);
const iso = (d: Date) => d.toISOString().replace(/\.\d{3}Z$/, 'Z');
const generatedAt = iso(base);

function vigFor(book: string) {
  return VIG[book] ?? 0.045 + (rnd() - 0.5) * 0.01;
}

function priceBook(fair: number[], book: string, delta?: [number, number]): number[] {
  const n = NOISE[book] ?? 0.012;
  let p = fair.map((x) => clamp(x + randn() * n));
  const s = p.reduce((a, x) => a + x, 0);
  p = p.map((x) => x / s);
  const vig = vigFor(book);
  const imp = p.map((x) => x * (1 + vig));
  if (delta) imp[delta[0]] = clamp(imp[delta[0]] + delta[1]);
  return imp;
}

const screens: OddsScreen[] = [];
const sportsOut: Sport[] = [];

for (const def of SPORTS) {
  const evs: Record<Market, OddsEvent[]> = { h2h: [], spreads: [], totals: [], props: [] };
  const teams = [...def.teams];
  def.offsetsH.forEach((off, i) => {
    const away = teams[i * 2];
    const home = teams[i * 2 + 1];
    if (!away || !home) return;
    const start = new Date(base.getTime() + off * 3600e3 + (off > 0 ? 10 * 60e3 : 0));
    const live = off < 0;
    const id = `${def.sport.key.split('_')[1]}-${(i + 1).toString().padStart(2, '0')}-${Math.floor(rnd() * 1e6).toString(36)}`;
    const pHome = clamp(0.5 + randn() * 0.16, 0.18, 0.82);
    const pDraw = def.threeWay ? 0.24 + rnd() * 0.06 : 0;
    const books = BOOKS.filter((b) => !DFS.has(b.key) && (b.key === 'pinnacle' || rnd() > 0.08));
    const sp = def.spread(pHome);
    const total = def.total();
    const overBase = clamp(0.5 + randn() * 0.02);

    for (const market of ['h2h', 'spreads', 'totals'] as Market[]) {
      const names =
        market === 'totals' ? ['Over', 'Under'] : market === 'h2h' && def.threeWay ? [away, home, 'Draw'] : [away, home];
      const outcomes: Outcome[] = names.map((name) => ({
        name, consensus_point: null, cells: {}, best: null, best_line: null, fair_american: null, fair_prob: null, ev_pct: null,
      }));
      for (const b of books) {
        if (EXCHANGES.has(b.key) && market !== 'h2h') continue;
        const inj = INJECT.find((x) => x[0] === def.sport.key && x[1] === i && x[2] === market && x[3] === b.key);
        const delta: [number, number] | undefined = inj ? [inj[4], inj[5]] : undefined;
        const lu = iso(new Date(base.getTime() - Math.floor(rnd() * 240) * 1000));
        if (market === 'h2h') {
          const fair = def.threeWay
            ? [(1 - pDraw) * (1 - pHome), (1 - pDraw) * pHome, pDraw]
            : [1 - pHome, pHome];
          const imp = priceBook(fair, b.key, delta);
          imp.forEach((q, k) => (outcomes[k].cells[b.key] = makeCell(probToAmerican(q), null, lu)));
        } else if (market === 'spreads') {
          let off = 0;
          if (!delta && rnd() < def.spreadDiff) off = pick([-1, -0.5, -0.5, 0.5, 0.5, 1]);
          const homeLine = sp.line + off;
          const homeCover = clamp(sp.cover + off * def.spreadK);
          const imp = priceBook([1 - homeCover, homeCover], b.key, delta);
          outcomes[0].cells[b.key] = makeCell(probToAmerican(imp[0]), -homeLine, lu);
          outcomes[1].cells[b.key] = makeCell(probToAmerican(imp[1]), homeLine, lu);
        } else {
          let off = 0;
          if (!delta && rnd() < def.totalDiff) off = pick([-1, -0.5, -0.5, 0.5, 0.5, 1]);
          const pt = total + off;
          const over = clamp(overBase - off * def.totalK);
          const imp = priceBook([over, 1 - over], b.key, delta);
          outcomes[0].cells[b.key] = makeCell(probToAmerican(imp[0]), pt, lu);
          outcomes[1].cells[b.key] = makeCell(probToAmerican(imp[1]), pt, lu);
        }
      }
      const ev: OddsEvent = { id, commence_time: iso(start), live, home_team: home, away_team: away, outcomes };
      recomputeEvent(ev, market);
      evs[market].push(ev);
    }

    // Player props: one Over/Under pair per (player, stat, point); DFS books sometimes
    // post a different point, which becomes its own (thinly quoted) row.
    const pd = PROPS[def.sport.key];
    if (pd) {
      const outcomes: Outcome[] = [];
      const blank = (name: string): Outcome => ({ name, consensus_point: null, cells: {}, best: null, best_line: null, fair_american: null, fair_prob: null, ev_pct: null });
      for (const team of [away, home]) {
        for (const player of pd.players[team] ?? []) {
          for (const [stat, mean, sd] of pd.stats) {
            if (stat === 'Rush Yds' && rnd() < 0.5) continue;
            const line = Math.floor(Math.max(0.5, mean + randn() * sd)) + 0.5;
            const overP = clamp(0.5 + randn() * 0.06);
            const rows = new Map<number, [Outcome, Outcome]>();
            for (const bk of PROP_BOOKS) {
              if (bk !== 'pinnacle' && rnd() < 0.15) continue;
              const pt = DFS.has(bk) && rnd() < 0.3 ? line + 1 : line;
              let r = rows.get(pt);
              if (!r) rows.set(pt, (r = [blank(`${player} Over ${pt} · ${stat}`), blank(`${player} Under ${pt} · ${stat}`)]));
              const ov = clamp(overP - (pt - line) * 0.06);
              const imp = DFS.has(bk) ? [ov * 1.08 + randn() * 0.015, (1 - ov) * 1.08 + randn() * 0.015] : priceBook([ov, 1 - ov], bk);
              const lu = iso(new Date(base.getTime() - Math.floor(rnd() * 240) * 1000));
              r[0].cells[bk] = makeCell(probToAmerican(imp[0]), pt, lu);
              r[1].cells[bk] = makeCell(probToAmerican(imp[1]), pt, lu);
            }
            for (const pair of [...rows.entries()].sort((a, b) => a[0] - b[0])) outcomes.push(...pair[1]);
          }
        }
      }
      const pev: OddsEvent = { id, commence_time: iso(start), live, home_team: home, away_team: away, outcomes };
      recomputeEvent(pev, 'props');
      evs.props.push(pev);
    }
  });
  for (const market of (pd0(def) ? ['h2h', 'spreads', 'totals', 'props'] : ['h2h', 'spreads', 'totals']) as Market[]) {
    const events = evs[market].sort(
      (a, b) => Number(b.live) - Number(a.live) || Date.parse(a.commence_time) - Date.parse(b.commence_time),
    );
    const keys = BOOKS.map((b) => b.key).filter((k) => (market === 'props' ? PROP_BOOKS.includes(k) : !DFS.has(k)));
    screens.push({ sport: def.sport.key, market, updated_at: generatedAt, books: keys, events });
  }
  sportsOut.push({ ...def.sport, event_count: evs.h2h.length });
}

const health: Health = {
  ok: true, provider: 'mock', requests_remaining: 480, requests_used: 20, last_poll: generatedAt, sports_tracked: SPORTS.length,
  credits_last_hour: 36, credits_today: 212, projected_monthly: 7800, cost_per_call: 6,
};
for (const b of BOOKS) b.book_type = BOOK_TYPES[b.key] ?? 'sportsbook';

mkdirSync(OUT, { recursive: true });
writeFileSync(join(OUT, 'screens.json'), JSON.stringify({ generated_at: generatedAt, screens }));
const titles = new Map(BOOKS.map((b) => [b.key, b.title]));
const scanOpts = { nowMs: base.getTime(), bookTitles: titles, sportTitles: new Map(sportsOut.map((s) => [s.key, s.title])) };
writeFileSync(join(OUT, 'ev.json'), JSON.stringify(scanEv(screens, scanOpts), null, 1));
writeFileSync(join(OUT, 'slips.json'), JSON.stringify(buildSlips(scanEv(screens, { ...scanOpts, minEv: -1000 }), titles), null, 1));
writeFileSync(join(OUT, 'sports.json'), JSON.stringify(sportsOut, null, 2));
writeFileSync(join(OUT, 'books.json'), JSON.stringify(BOOKS, null, 2));
writeFileSync(join(OUT, 'health.json'), JSON.stringify(health, null, 2));
console.log(`wrote ${screens.length} screens, ${sportsOut.reduce((a, s) => a + s.event_count, 0)} events to ${OUT}`);
