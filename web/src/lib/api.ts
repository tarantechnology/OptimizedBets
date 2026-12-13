// Transport layer. In dev with VITE_MOCK=1 every call is served by src/mock;
// in production builds that branch is statically removed.
export const IS_MOCK = import.meta.env.VITE_MOCK === '1';

const mock = IS_MOCK ? import('../mock/index') : null;

export class HttpError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

export async function getJSON<T>(path: string, signal?: AbortSignal): Promise<T> {
  if (mock) return (await (await mock).mockFetch(path)) as T;
  const r = await fetch(path, { signal, headers: { accept: 'application/json' } });
  if (!r.ok) throw new HttpError(r.status, `${r.status} ${r.statusText || 'request failed'}`);
  return (await r.json()) as T;
}

export async function postJSON<T>(path: string): Promise<T> {
  if (mock) return (await (await mock).mockPost(path)) as T;
  const r = await fetch(path, { method: 'POST', headers: { accept: 'application/json', 'X-OB-Scan': '1' } });
  if (!r.ok) throw new HttpError(r.status, `${r.status} ${r.statusText || 'request failed'}`);
  return (await r.json()) as T;
}

/** Minimal EventSource abstraction so the mock can stand in for SSE. */
export interface StreamLike {
  on(type: string, fn: (data: string) => void): void;
  onOpen(fn: () => void): void;
  onError(fn: () => void): void;
  close(): void;
}

export async function openStream(url: string): Promise<StreamLike> {
  if (mock) return (await mock).mockStream(url);
  const es = new EventSource(url);
  return {
    on: (type, fn) => es.addEventListener(type, (e) => fn((e as MessageEvent<string>).data)),
    onOpen: (fn) => (es.onopen = () => fn()),
    onError: (fn) => (es.onerror = () => fn()),
    close: () => es.close(),
  };
}

export const errMsg = (e: unknown): string => (e instanceof Error ? e.message : String(e));
