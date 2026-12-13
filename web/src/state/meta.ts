import { createMemo, createRoot, createSignal } from 'solid-js';
import { errMsg, getJSON } from '../lib/api';
import type { Book, Health, Sport } from '../types';

export const [sports, setSports] = createSignal<Sport[] | null>(null);
export const [sportsError, setSportsError] = createSignal<string | null>(null);
export const [books, setBooks] = createSignal<Book[]>([]);
export const [health, setHealth] = createSignal<Health | null>(null);

export const bookMap = createRoot(() => createMemo(() => new Map(books().map((b) => [b.key, b]))));
export const sportMap = createRoot(() => createMemo(() => new Map((sports() ?? []).map((s) => [s.key, s]))));

export async function loadSports() {
  try {
    setSports(await getJSON<Sport[]>('/api/sports'));
    setSportsError(null);
  } catch (e) {
    setSportsError(errMsg(e));
  }
}
export async function loadBooks() {
  try {
    setBooks(await getJSON<Book[]>('/api/books'));
  } catch {
    /* chips fall back to keys */
  }
}
export async function loadHealth() {
  try {
    setHealth(await getJSON<Health>('/api/health'));
  } catch {
    setHealth(null);
  }
}

export function startMetaPolling() {
  void loadSports();
  void loadBooks();
  void loadHealth();
  setInterval(loadHealth, 30_000);
  setInterval(loadSports, 60_000);
  setInterval(loadBooks, 300_000);
}

/** First sport with events (Odds Screen default). */
export function defaultSport(): string {
  const list = sports() ?? [];
  return (list.find((s) => s.event_count > 0) ?? list[0])?.key ?? '';
}
