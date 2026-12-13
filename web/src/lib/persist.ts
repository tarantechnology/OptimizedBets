import { createSignal, type Signal } from 'solid-js';

export function persisted<T>(key: string, initial: T, valid?: (v: unknown) => v is T): Signal<T> {
  let start = initial;
  try {
    const raw = localStorage.getItem(key);
    if (raw !== null) {
      const v: unknown = JSON.parse(raw);
      if (!valid || valid(v)) start = v as T;
    }
  } catch {
    /* ignore */
  }
  const [get, set] = createSignal<T>(start);
  const setAndStore = ((v: Parameters<typeof set>[0]) => {
    const r = set(v);
    try {
      localStorage.setItem(key, JSON.stringify(get()));
    } catch {
      /* quota / private mode */
    }
    return r;
  }) as typeof set;
  return [get, setAndStore];
}
