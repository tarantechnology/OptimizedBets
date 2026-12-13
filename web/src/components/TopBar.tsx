import { Show, createMemo } from 'solid-js';
import { href, route, type Page } from '../lib/router';
import { connStatus, now, updatedAt } from '../state/conn';
import { health } from '../state/meta';
import { oddsFormat, setOddsFormat } from '../state/settings';
import { IS_MOCK } from '../lib/api';
import { fmtAgo } from '../lib/format';
import { Seg } from './Seg';
import { ScanControl } from './ScanControl';

const STATUS_LABEL = { idle: 'Idle', connecting: 'Connecting', live: 'Live', polling: 'Polling', error: 'Offline' } as const;
const manual = () => health()?.mode === 'manual';

function Logo() {
  return (
    <svg class="logo" viewBox="0 0 32 32" aria-hidden="true">
      <rect width="32" height="32" rx="7" fill="var(--brand)" />
      <path d="M8 21l6-6 4 4 7-8" stroke="var(--bg)" stroke-width="3.2" fill="none" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
  );
}

export function TopBar() {
  const age = createMemo(() => {
    const u = updatedAt();
    return u === null ? null : Math.max(0, Math.round((now() - u) / 1000));
  });
  const sportParam = () => {
    const s = route().params.get('sport');
    return s && s !== 'all' ? s : null;
  };
  const link = (page: Page, label: string) => (
    <a href={href(page, { sport: page === 'odds' ? sportParam() : route().params.get('sport') })} classList={{ active: route().page === page }}>
      {label}
    </a>
  );
  return (
    <header class="topbar">
      <a class="brand" href="#/ev" aria-label="OptimizedBets home">
        <Logo />
        <span class="wordmark">
          Optimized<b>Bets</b>
        </span>
      </a>
      <nav class="nav" aria-label="Main">
        {link('ev', '+EV Bets')}
        {link('slips', 'DFS Slips')}
        {link('odds', 'Odds Screen')}
        {link('arbs', 'Arbitrage')}
      </nav>
      <Show when={manual()}>
        <ScanControl />
      </Show>
      <div class="tb-right">
        <Show when={!manual() && (health()?.credits_last_hour != null || health()?.credits_today != null || health()?.projected_monthly != null)}>
          <span class="tb-meta" id="credit-meter" title={`Upstream API credits. Cost per call: ${health()?.cost_per_call ?? '?'}`}>
            Credits <b>{health()?.credits_last_hour ?? '—'}</b>/hr · <b>{health()?.credits_today ?? '—'}</b> today · ~<b>{health()?.projected_monthly?.toLocaleString() ?? '—'}</b>/mo
          </span>
        </Show>
        <Show when={!manual() && health()?.requests_remaining != null}>
          <span class="tb-meta" title={`API requests used: ${health()?.requests_used ?? '?'}`}>
            Remaining <b>{health()!.requests_remaining}</b>
          </span>
        </Show>
        <Show when={IS_MOCK || health()?.provider === 'mock'}>
          <span class="pill pill-warn" title="Serving mock data">Mock data</span>
        </Show>
        <span class="conn" title={manual() ? 'Manual mode: odds change only when you scan' : `Connection: ${STATUS_LABEL[connStatus()]}`}>
          <span class={`dot dot-${manual() && connStatus() === 'live' ? 'snapshot' : connStatus()}`} />
          <span class="conn-label">{manual() && connStatus() === 'live' ? 'Snapshot' : STATUS_LABEL[connStatus()]}</span>
          <Show when={age() !== null && !manual()}>
            <span class="conn-age">· {fmtAgo(age()!)}</span>
          </Show>
        </span>
        <Seg
          label="Odds format"
          value={oddsFormat()}
          onChange={setOddsFormat}
          options={[
            { value: 'american', label: 'American' },
            { value: 'decimal', label: 'Decimal' },
          ]}
        />
      </div>
    </header>
  );
}
