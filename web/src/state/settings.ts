import { createMemo, createRoot } from 'solid-js';
import { persisted } from '../lib/persist';

export type OddsFormat = 'american' | 'decimal';

export const [oddsFormat, setOddsFormat] = persisted<OddsFormat>(
  'ob.oddsFormat',
  'american',
  (v): v is OddsFormat => v === 'american' || v === 'decimal',
);

/** Books the user has hidden (stored as hidden so newly-seen books show by default). */
export const [hiddenBooks, setHiddenBooks] = persisted<string[]>(
  'ob.hiddenBooks',
  [],
  (v): v is string[] => Array.isArray(v) && v.every((x) => typeof x === 'string'),
);

export const hiddenSet = createRoot(() => createMemo(() => new Set(hiddenBooks())));

export function toggleBook(key: string) {
  setHiddenBooks((h) => (h.includes(key) ? h.filter((k) => k !== key) : [...h, key]));
}

export const [arbStake, setArbStake] = persisted<number>('ob.arbStake', 100, (v): v is number => typeof v === 'number' && v > 0);
export const [minEv, setMinEv] = persisted<number>('ob.minEv', 0, (v): v is number => typeof v === 'number');
