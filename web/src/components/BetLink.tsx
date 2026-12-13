import { Show } from 'solid-js';
import type { LinkKind } from '../types';

const KIND_TITLE: Record<LinkKind, string> = {
  betslip: 'Opens the bet slip with this selection',
  market: 'Opens this market',
  event: 'Opens this event',
  app: 'Opens the app (deep link unavailable — find the pick manually)',
};

/** Only allow http(s) URLs from upstream data (blocks javascript:, data:, etc.). */
export function safeHref(u?: string | null): string | null {
  if (!u) return null;
  try {
    const url = new URL(u);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

/** Compact outbound link: "Bet ↗" (betslip/market/event) or "Open app ↗". */
export function BetLink(p: { link?: string | null; kind?: LinkKind | null; book?: string; label?: string }) {
  const href = () => safeHref(p.link);
  return (
    <Show when={href()}>
      <a
        class="bet-link"
        href={href()!}
        target="_blank"
        rel="noopener noreferrer"
        data-link={href()!}
        data-link-kind={p.kind ?? 'market'}
        title={`${p.book ? `${p.book}: ` : ''}${KIND_TITLE[p.kind ?? 'market']}`}
        aria-label={`${p.kind === 'app' ? 'Open app' : 'Bet'}${p.book ? ` at ${p.book}` : ''}${p.label ? `: ${p.label}` : ''} (opens in new tab)`}
      >
        {p.kind === 'app' ? 'Open app' : 'Bet'} <span aria-hidden="true">↗</span>
      </a>
    </Show>
  );
}
