import { bookMap } from '../state/meta';
import type { BookType } from '../types';

// Text abbreviations + our own palette hues. No logos.
const KNOWN: Record<string, [string, number]> = {
  draftkings: ['DK', 140],
  fanduel: ['FD', 212],
  betmgm: ['MGM', 42],
  williamhill_us: ['CZR', 32],
  caesars: ['CZR', 32],
  espnbet: ['ESPN', 0],
  fanatics: ['FAN', 350],
  betrivers: ['BR', 225],
  hardrockbet: ['HR', 280],
  ballybet: ['BAL', 15],
  bovada: ['BOV', 5],
  betus: ['BUS', 190],
  pinnacle: ['PIN', 25],
  betonlineag: ['BOL', 120],
  lowvig: ['LV', 170],
  mybookieag: ['MYB', 60],
  bet365: ['365', 95],
  circasports: ['CIR', 260],
  betparx: ['PRX', 300],
  windcreek: ['WC', 200],
  unibet_us: ['UNI', 110],
  superbook: ['SB', 50],
  wynnbet: ['WYN', 330],
  fliff: ['FLF', 240],
  hardrockbet_az: ['HR', 280],
  betanysports: ['BAS', 160],
  novig: ['NV', 155],
  prophetx: ['PX', 265],
  rebet: ['RB', 75],
  kalshi: ['KAL', 165],
  polymarket: ['POLY', 250],
  polymarket_us: ['POLY', 250],
  underdog: ['UD', 48],
  prizepicks: ['PP', 285],
  pick6: ['P6', 135],
  dabble_us_dfs: ['DAB', 205],
  parlayplay: ['PPL', 320],
};

function hash(s: string): number {
  let h = 0;
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) | 0;
  return Math.abs(h) % 360;
}

export function bookAbbr(key: string): string {
  return KNOWN[key]?.[0] ?? key.replace(/[^a-z0-9]/gi, '').slice(0, 3).toUpperCase();
}
export function bookHue(key: string): number {
  return KNOWN[key]?.[1] ?? hash(key);
}
export function bookTitle(key: string): string {
  return bookMap().get(key)?.title ?? key;
}
export function bookType(key: string): BookType {
  return bookMap().get(key)?.book_type ?? 'sportsbook';
}

export function BookChip(props: { book: string; size?: 'sm' | 'md' }) {
  return (
    <span
      class="chip"
      classList={{ 'chip-md': props.size === 'md' }}
      style={{ '--h': bookHue(props.book) }}
      title={bookTitle(props.book)}
    >
      {bookAbbr(props.book)}
    </span>
  );
}
