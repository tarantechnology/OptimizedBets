import { createSignal } from 'solid-js';

export type Page = 'odds' | 'ev' | 'slips' | 'arbs';
export interface Route {
  page: Page;
  params: URLSearchParams;
}

function parse(): Route {
  const h = location.hash.replace(/^#/, '');
  const [path, qs = ''] = h.split('?');
  const seg = path.split('/').filter(Boolean)[0];
  const page: Page = seg === 'odds' || seg === 'arbs' || seg === 'slips' ? seg : 'ev';
  return { page, params: new URLSearchParams(qs) };
}

const [route, setRoute] = createSignal<Route>(parse());
window.addEventListener('hashchange', () => setRoute(parse()));
export { route };

export function href(page: Page, params: Record<string, string | null | undefined> = {}): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) q.set(k, v);
  const s = q.toString();
  return `#/${page}${s ? `?${s}` : ''}`;
}

export function navigate(page: Page, params: Record<string, string | null | undefined> = {}) {
  location.hash = href(page, params);
}

/** Update some params on the current page. */
export function setParams(patch: Record<string, string | null | undefined>) {
  const r = route();
  const cur: Record<string, string> = Object.fromEntries(r.params.entries());
  navigate(r.page, { ...cur, ...patch });
}
