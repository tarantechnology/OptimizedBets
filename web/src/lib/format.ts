import type { Market } from '../types';
import type { OddsFormat } from '../state/settings';

export function americanToDecimal(a: number): number {
  return a > 0 ? 1 + a / 100 : 1 + 100 / -a;
}

export function fmtAmerican(a: number): string {
  return a > 0 ? `+${a}` : `${a}`;
}

export function fmtOdds(american: number, fmt: OddsFormat, decimal?: number): string {
  return fmt === 'decimal' ? (decimal ?? americanToDecimal(american)).toFixed(2) : fmtAmerican(american);
}

const isOU = (market: string) => market === 'totals' || market === 'props' || market.startsWith('player_');

export function fmtPoint(point: number | null, market: string, outcome: string): string {
  if (point === null) return '';
  if (isOU(market)) return `${outcome === 'Under' || / Under /.test(outcome) || outcome === 'No' ? 'u' : 'o'}${point}`;
  return point > 0 ? `+${point}` : point === 0 ? 'PK' : `${point}`;
}

export const fmtPct = (p: number, dp = 1) => `${(p * 100).toFixed(dp)}%`;
export const fmtSignedPct = (v: number, dp = 2) => `${v > 0 ? '+' : ''}${v.toFixed(dp)}%`;
export const fmtMoney = (v: number) =>
  v.toLocaleString(undefined, { style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 2 });

export const MARKET_LABEL: Record<Market, string> = { h2h: 'Moneyline', spreads: 'Spread', totals: 'Total', props: 'Player Props' };

/** Human label for any market key (h2h, spreads, player_points, player_pass_yds_alternate, ...). */
export function marketLabel(key: string): string {
  if (key in MARKET_LABEL) return MARKET_LABEL[key as Market];
  return key
    .split('_')
    .map((w) => (w === 'yds' ? 'Yds' : w.charAt(0).toUpperCase() + w.slice(1)))
    .join(' ');
}

const timeFmt = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
const dayFmt = new Intl.DateTimeFormat(undefined, { weekday: 'short', month: 'numeric', day: 'numeric' });

function dayIndex(d: Date): number {
  return Math.floor(new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime() / 86_400_000);
}

/** 0 = today, 1 = tomorrow, negative = past days (local time). */
export function dayOffset(iso: string): number {
  return dayIndex(new Date(iso)) - dayIndex(new Date());
}

export function fmtStart(iso: string): { day: string; time: string } {
  const d = new Date(iso);
  const off = dayOffset(iso);
  return { day: off === 0 ? 'Today' : off === 1 ? 'Tomorrow' : dayFmt.format(d), time: timeFmt.format(d) };
}

export function fmtAgo(sec: number): string {
  if (sec < 60) return `${sec}s ago`;
  if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
  return `${Math.floor(sec / 3600)}h ago`;
}

const MULTI_NICK = ['Trail Blazers', 'Red Sox', 'White Sox', 'Blue Jays', 'Maple Leafs', 'Blue Jackets', 'Golden Knights', 'Red Wings', 'Wild Card'];
/** "Los Angeles Clippers" -> "Clippers"; "Portland Trail Blazers" -> "Trail Blazers". */
export function teamNick(team: string): string {
  const m = MULTI_NICK.find((n) => team.endsWith(` ${n}`));
  if (m) return m;
  const parts = team.trim().split(/\s+/);
  return parts.length > 1 ? parts[parts.length - 1] : team;
}
export const shortEvent = (away: string, home: string) => `${teamNick(away)} @ ${teamNick(home)}`;
