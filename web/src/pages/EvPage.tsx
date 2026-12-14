import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import type { BookType, EvEnvelope, EvOpportunity, EvParams } from '../types';
import { route, setParams } from '../lib/router';
import { createLiveFeed } from '../lib/live';
import { flash } from '../lib/flash';
import { americanToDecimal, fmtAgo, fmtOdds, fmtPct, fmtSignedPct, fmtStart, shortEvent } from '../lib/format';
import { BetLink } from '../components/BetLink';
import { now, setUpdatedAt } from '../state/conn';
import { sports } from '../state/meta';
import { minEv, oddsFormat, setMinEv } from '../state/settings';
import { persisted } from '../lib/persist';
import { BookChip, bookTitle } from '../components/BookChip';
import { Seg } from '../components/Seg';
import { EmptyState, SkeletonRows } from '../components/States';
import { STALE_SCAN_SECS } from '../components/ScanControl';

type SortKey = 'ev' | 'start' | 'book' | 'kelly' | 'refs' | 'age';
const SORT_LABEL: Record<SortKey, string> = { ev: 'EV %', start: 'start time', book: 'sportsbook', kelly: 'quarter Kelly %', refs: 'reference count', age: 'odds age' };
type LiveFilter = 'all' | 'live' | 'pregame';
type MarketFilter = 'all' | 'h2h' | 'spreads' | 'totals' | 'props';
const BOOK_TYPE_LABEL: Record<BookType, string> = { sportsbook: 'Sportsbook', exchange: 'Exchange', dfs: 'DFS' };
const isProp = (r: EvOpportunity) => r.player !== null || r.market.startsWith('player_');

const [hideThin, setHideThin] = persisted<boolean>('ob.ev.hideThin', false, (v): v is boolean => typeof v === 'boolean');
/** Show negative-EV "near misses" (closest to +EV) for context. Never presented as bets to take. */
const NEAR_MISS_FLOOR = -15;
const [nearMiss, setNearMiss] = persisted<boolean>('ob.ev.nearMiss', false, (v): v is boolean => typeof v === 'boolean');
// Not persisted: a remembered single-book filter silently hid most rows.
const [evBook, setEvBook] = createSignal<string>('all');

const domId = (id: string) => `ev-${id.replace(/[^a-zA-Z0-9_-]+/g, '-')}`;

export default function EvPage() {
  const sport = createMemo(() => route().params.get('sport') || 'all');
  const [st, setSt] = createStore<{ rows: EvOpportunity[] | null; params: EvParams | null; error: string | null }>({
    rows: null,
    params: null,
    error: null,
  });
  const [market, setMarket] = createSignal<MarketFilter>('all');
  const [btype, setBtype] = createSignal<BookType | 'all'>('all');
  const [liveF, setLiveF] = createSignal<LiveFilter>('all');
  const [sort, setSort] = createSignal<{ key: SortKey; dir: 1 | -1 }>({ key: 'ev', dir: -1 });
  /** epoch ms of the upstream scan behind the current data (from scan_age_secs) */
  const [scanAt, setScanAt] = createSignal<number | null>(null);
  const scanAge = () => {
    const t = scanAt();
    return t === null ? null : Math.max(0, Math.round((now() - t) / 1000));
  };

  createEffect(
    on(
      nearMiss,
      (nm) => {
        setSt('rows', null);
        // Near-miss mode polls a server-filtered view (the SSE stream carries only the default min-EV list).
        const stop = createLiveFeed<EvEnvelope>({
          stream: nm ? undefined : '/api/stream?ev=1',
          event: nm ? undefined : 'ev',
          poll: nm ? `/api/ev?min_ev=${NEAR_MISS_FLOOR}` : '/api/ev',
          pollMs: nm ? 15000 : undefined,
          onData: (d) => {
            if (!d || !Array.isArray(d.opportunities)) return;
            setUpdatedAt(Date.parse(d.generated_at) || Date.now());
            setScanAt(typeof d.scan_age_secs === 'number' ? Date.now() - d.scan_age_secs * 1000 : null);
            setSt('error', null);
            setSt('params', reconcile(d.params));
            if (!st.rows) setSt('rows', d.opportunities);
            else setSt('rows', reconcile(d.opportunities, { key: 'id', merge: true }));
          },
          onError: (msg) => setSt('error', msg),
        });
        onCleanup(() => {
          stop();
          setUpdatedAt(null);
        });
      },
    ),
  );

  const bookOptions = createMemo(() => [...new Set((st.rows ?? []).map((r) => r.book))].sort((a, b) => bookTitle(a).localeCompare(bookTitle(b))));

  const rows = createMemo(() => {
    const all = st.rows ?? [];
    const sp = sport();
    const mk = market();
    const bk = evBook();
    const min = nearMiss() ? NEAR_MISS_FLOOR : minEv();
    const thin = hideThin();
    const lf = liveF();
    const bt = btype();
    const { key, dir } = sort();
    const out = all.filter(
      (r) =>
        r.ev_pct >= min &&
        (sp === 'all' || r.sport === sp) &&
        (mk === 'all' || (mk === 'props' ? isProp(r) : r.market === mk)) &&
        (bt === 'all' || (r.book_type ?? 'sportsbook') === bt) &&
        (bk === 'all' || r.book === bk) &&
        (!thin || !r.insufficient_reference) &&
        (lf === 'all' || (lf === 'live') === r.live),
    );
    const cmp: Record<SortKey, (a: EvOpportunity, b: EvOpportunity) => number> = {
      ev: (a, b) => a.ev_pct - b.ev_pct,
      kelly: (a, b) => (a.kelly_pct ?? -1) - (b.kelly_pct ?? -1),
      refs: (a, b) => a.reference_count - b.reference_count,
      start: (a, b) => Date.parse(a.commence_time) - Date.parse(b.commence_time),
      age: (a, b) => Date.parse(b.odds_timestamp) - Date.parse(a.odds_timestamp),
      book: (a, b) => (a.book_title || bookTitle(a.book)).localeCompare(b.book_title || bookTitle(b.book)),
    };
    // Null Kelly (DFS) always sorts last, whichever direction.
    const nullLast = (a: EvOpportunity, b: EvOpportunity) => (key === 'kelly' ? Number(a.kelly_pct == null) - Number(b.kelly_pct == null) : 0);
    return out.sort((a, b) => nullLast(a, b) || cmp[key](a, b) * dir || b.ev_pct - a.ev_pct || a.id.localeCompare(b.id));
  });

  const exportQs = createMemo(() => {
    const q = new URLSearchParams();
    if (minEv() > 0) q.set('min_ev', String(minEv()));
    if (sport() !== 'all') q.set('sport', sport());
    if (market() !== 'all') q.set('market', market());
    if (btype() !== 'all') q.set('book_type', btype());
    if (evBook() !== 'all') q.set('book', evBook());
    const s = q.toString();
    return s ? `?${s}` : '';
  });

  // Numeric columns default to descending, text/time columns to ascending.
  const firstDir = (k: SortKey): 1 | -1 => (k === 'ev' || k === 'kelly' || k === 'refs' ? -1 : 1);
  const th = (key: SortKey, label: string, cls = '', title?: string) => (
    <th
      scope="col"
      class={`sortable ${cls}`}
      classList={{ sorted: sort().key === key }}
      title={title}
      aria-sort={sort().key === key ? (sort().dir === -1 ? 'descending' : 'ascending') : 'none'}
    >
      <button
        type="button"
        class="th-btn"
        aria-label={`Sort by ${label}`}
        onClick={() => setSort((s) => ({ key, dir: s.key === key ? (s.dir === 1 ? -1 : 1) : firstDir(key) }))}
      >
        {label}
        <span class="sort-ind" aria-hidden="true">{sort().key === key ? (sort().dir === -1 ? '▼' : '▲') : ''}</span>
      </button>
    </th>
  );

  return (
    <div class="page table-page" id="ev-page">
      <header class="page-head">
        <div class="page-head-row">
          <h1 class="page-title" id="ev-title">+EV Bets</h1>
          <Show when={scanAge() !== null}>
            <span class="scan-age" classList={{ 'scan-stale': scanAge()! > STALE_SCAN_SECS }} id="ev-scan-age">
              Odds scanned {fmtAgo(scanAge()!)}
              {scanAge()! > STALE_SCAN_SECS ? ' — stale, scan again before betting' : ''}
            </span>
          </Show>
          <nav class="export" id="ev-export" aria-label="Export current +EV list">
            <span class="muted">Export</span>
            <a id="ev-export-json" href={`/api/ev${exportQs()}`} target="_blank" rel="noopener">JSON</a>
            <a id="ev-export-csv" href={`/api/ev.csv${exportQs()}`} target="_blank" rel="noopener">CSV</a>
            <a id="ev-export-txt" href={`/api/ev.txt${exportQs()}`} target="_blank" rel="noopener">TXT</a>
          </nav>
        </div>
        <p class="method" id="ev-methodology">
          Fair odds = sharp-weighted no-vig consensus of other books at the exact same line; the offering book is excluded.
        </p>
        <Show when={st.params && !st.params.target_filter_configured}>
          <div class="banner-warn" role="alert" id="ev-target-warning">
            Target sportsbook allowlist not configured — showing all books. Set EV_TARGET_BOOKS to the platforms you've verified are legal for you.
          </div>
        </Show>
      </header>
      <div class="filters" role="search" aria-label="Filter +EV bets">
        <label class="ctl ctl-range">
          <span class="ctl-label">Min EV</span>
          <input id="ev-min" aria-label="Minimum EV percent" type="range" min="0" max="10" step="0.5" value={minEv()} onInput={(e) => setMinEv(Number(e.currentTarget.value))} />
          <b class="num" id="ev-min-value">{minEv().toFixed(1)}%</b>
        </label>
        <label class="ctl">
          <span class="ctl-label">Sport</span>
          <select id="ev-sport" aria-label="Sport" value={sport()} onChange={(e) => setParams({ sport: e.currentTarget.value === 'all' ? null : e.currentTarget.value })}>
            <option value="all">All</option>
            <For each={sports() ?? []}>{(s) => <option value={s.key}>{s.title}</option>}</For>
          </select>
        </label>
        <label class="ctl">
          <span class="ctl-label">Market</span>
          <select id="ev-market" aria-label="Market" value={market()} onChange={(e) => setMarket(e.currentTarget.value as MarketFilter)}>
            <option value="all">All</option>
            <option value="h2h">Moneyline</option>
            <option value="spreads">Spread</option>
            <option value="totals">Total</option>
            <option value="props">Player props</option>
          </select>
        </label>
        <label class="ctl">
          <span class="ctl-label">Type</span>
          <select id="ev-book-type" aria-label="Book type" value={btype()} onChange={(e) => setBtype(e.currentTarget.value as BookType | 'all')}>
            <option value="all">All</option>
            <option value="sportsbook">Sportsbook</option>
            <option value="exchange">Exchange</option>
            <option value="dfs">DFS</option>
          </select>
        </label>
        <label class="ctl">
          <span class="ctl-label">Book</span>
          <select id="ev-book" aria-label="Sportsbook" value={evBook()} onChange={(e) => setEvBook(e.currentTarget.value)}>
            <option value="all">All</option>
            <For each={bookOptions()}>{(b) => <option value={b} selected={evBook() === b}>{bookTitle(b)}</option>}</For>
          </select>
        </label>
        <Seg
          label="Live or pre-game"
          value={liveF()}
          onChange={setLiveF}
          options={[
            { value: 'all', label: 'All' },
            { value: 'live', label: 'Live' },
            { value: 'pregame', label: 'Pre-game' },
          ]}
        />
        <label class="ctl ctl-check">
          <input id="ev-hide-thin" type="checkbox" aria-label="Hide thin-reference bets" checked={hideThin()} onChange={(e) => setHideThin(e.currentTarget.checked)} />
          Hide thin refs
        </label>
        <label class="ctl ctl-check">
          <input id="ev-near-miss" type="checkbox" aria-label="Show near misses (negative EV)" checked={nearMiss()} onChange={(e) => setNearMiss(e.currentTarget.checked)} />
          Show near misses
        </label>
        <span class="count" id="ev-count" aria-live="polite">
          <b>{rows().length}</b> of {st.rows?.length ?? 0} bets
        </span>
      </div>
      <Show when={nearMiss()}>
        <div class="banner-warn" role="status" id="ev-near-miss-note">
          Showing near misses down to {NEAR_MISS_FLOOR}% EV. Red EV % means negative EV — those bets lose money on average. Context only, not bets to place.
        </div>
      </Show>
      <Show
        when={st.rows}
        fallback={
          <Show when={st.error} fallback={<SkeletonRows rows={12} cols={9} />}>
            <EmptyState title="Couldn't load +EV bets" tone="error"><p>{st.error}</p><p class="muted">Retrying automatically.</p></EmptyState>
          </Show>
        }
      >
        <Show when={rows().length > 0} fallback={
            <EmptyState title={nearMiss() ? 'No bets match these filters' : 'No +EV bets right now'}>
              <p class="muted">
                {nearMiss()
                  ? 'Widen the filters, or wait for the next scan.'
                  : 'Nothing priced above fair value in the last scan. Edges usually appear near tip-off or after injury news.'}
              </p>
              <Show when={!nearMiss()}>
                <p><button type="button" class="btn" id="ev-show-near-miss" onClick={() => setNearMiss(true)}>Show closest bets (not +EV)</button></p>
              </Show>
            </EmptyState>
          }
        >
          <div class="table-scroll">
            <table class="dtable ev-table" id="ev-table" aria-labelledby="ev-title" aria-describedby="ev-methodology">
              <caption class="sr-only">
                Positive expected-value bets, {rows().length} rows, sorted by {SORT_LABEL[sort().key]} {sort().dir === -1 ? 'descending' : 'ascending'}.
              </caption>
              <thead>
                <tr>
                  {th('ev', 'EV %', 'num col-ev')}
                  <th scope="col" class="col-bet">Bet · market</th>
                  {th('start', 'Event · start', 'col-event')}
                  {th('book', 'Sportsbook', 'col-book')}
                  <th scope="col" class="num" title="Offered odds · implied probability (for DFS: the pick breakeven)">Offered</th>
                  <th scope="col" class="num" title="No-vig fair odds · fair probability">Fair</th>
                  {th('refs', 'Refs', 'col-refs', 'Other books used to compute fair odds')}
                  {th('kelly', '¼ Kelly', 'num', 'Quarter Kelly %: quarter-Kelly stake as % of bankroll')}
                  {th('age', 'Age', 'num', 'Odds age')}
                </tr>
              </thead>
              <tbody>
                <For each={rows()}>{(r) => <EvTr r={r} />}</For>
              </tbody>
            </table>
          </div>
        </Show>
      </Show>
    </div>
  );
}

/** Short visible qualifier under the book name; full text stays in the tooltip. */
function bookNote(r: EvOpportunity): string | null {
  if (r.book_type === 'dfs') return `vs ${fmtPct(r.offered_implied_prob, 1)} breakeven`;
  if (r.book_type === 'exchange') return 'Fees not incl.';
  return null;
}

function EvTr(p: { r: EvOpportunity }) {
  let oddsEl: HTMLTableCellElement | undefined;
  createEffect(
    on(
      () => p.r.offered_american,
      (cur, prev) => {
        if (prev === undefined || cur === prev) return;
        flash(oddsEl, americanToDecimal(cur) > americanToDecimal(prev) ? 'up' : 'down');
      },
    ),
  );
  const start = createMemo(() => fmtStart(p.r.commence_time));
  const age = () => Math.max(0, Math.round((now() - Date.parse(p.r.odds_timestamp)) / 1000));
  const tint = () => (p.r.ev_pct < 0 ? 0 : Math.min(0.12, 0.025 + p.r.ev_pct * 0.005));
  return (
    <tr
      id={domId(p.r.id)}
      data-ev-pct={p.r.ev_pct}
      classList={{ 'ev-neg': p.r.ev_pct < 0 }}
      data-book={p.r.book}
      data-bet={p.r.bet}
      data-event-id={p.r.event_id}
      data-market={p.r.market}
      data-player={p.r.player ?? undefined}
      data-book-type={p.r.book_type ?? 'sportsbook'}
      data-offered-american={p.r.offered_american}
      data-fair-prob={p.r.fair_prob}
      data-thin-reference={p.r.insufficient_reference ? 'true' : 'false'}
      data-sharp-reference={p.r.sharp_reference ? 'true' : 'false'}
      data-link={p.r.link ?? undefined}
      data-link-kind={p.r.link_kind ?? undefined}
    >
      <td class="num col-ev ev-cell" style={{ '--t': tint() }}>{fmtSignedPct(p.r.ev_pct)}</td>
      <th scope="row" class="col-bet">
        <div class="cell-main" title={p.r.bet}>{p.r.bet}</div>
        <div class="cell-sub">{p.r.market_label}</div>
      </th>
      <td class="col-event">
        <div class="cell-main" title={p.r.event}>
          {p.r.home_team && p.r.away_team ? shortEvent(p.r.away_team, p.r.home_team) : p.r.event}
        </div>
        <div class="cell-sub">
          {p.r.sport_title || p.r.sport} ·{' '}
          <Show when={p.r.live} fallback={<>{start().day} {start().time}</>}>
            <span class="pill pill-live">Live</span>
          </Show>
        </div>
      </td>
      <td class="col-book">
        <div class="cell-main book-cell">
          <BookChip book={p.r.book} />
          <span class="book-name">{p.r.book_title || bookTitle(p.r.book)}</span>
          <Show when={p.r.book_type && p.r.book_type !== 'sportsbook'}>
            <span class={`pill pill-${p.r.book_type}`}>{BOOK_TYPE_LABEL[p.r.book_type]}</span>
          </Show>
        </div>
        <Show when={bookNote(p.r) || p.r.link}>
          <div class="cell-sub book-sub">
            <Show when={bookNote(p.r)}>
              <span title={p.r.price_note ?? undefined}>{bookNote(p.r)}</span>
            </Show>
            <BetLink link={p.r.link} kind={p.r.link_kind} book={p.r.book_title || bookTitle(p.r.book)} label={p.r.bet} />
          </div>
        </Show>
      </td>
      <td class="num cell-flash" ref={oddsEl}>
        <span class="odds">{fmtOdds(p.r.offered_american, oddsFormat(), p.r.offered_decimal)}</span>
        <span class="dot-sep">·</span>
        <span class="muted">{fmtPct(p.r.offered_implied_prob, 1)}</span>
      </td>
      <td class="num">
        <span class="odds">{fmtOdds(p.r.fair_american, oddsFormat())}</span>
        <span class="dot-sep">·</span>
        <span class="muted">{fmtPct(p.r.fair_prob, 1)}</span>
      </td>
      <td class="col-refs">
        <div class="refs">
          <details>
            <summary>
              {p.r.reference_count} {p.r.reference_count === 1 ? 'book' : 'books'}
            </summary>
            <div class="ref-list">{p.r.reference_books.map(bookTitle).join(', ')}</div>
          </details>
          <Show when={p.r.sharp_reference}>
            <span class="pill pill-sharp" title="A sharp book is among the references">Sharp</span>
          </Show>
          <Show when={p.r.insufficient_reference}>
            <span class="pill pill-thin" title="Fewer than the recommended number of reference books, or no sharp book among them">⚠ Thin refs</span>
          </Show>
        </div>
      </td>
      <Show
        when={p.r.kelly_pct !== null && p.r.kelly_pct !== undefined}
        fallback={<td class="num muted" title="Kelly not applicable to DFS pick'em">— n/a</td>}
      >
        <td class="num">{p.r.kelly_pct!.toFixed(2)}%</td>
      </Show>
      <td class="num muted" classList={{ stale: age() > STALE_SCAN_SECS }}>{fmtAgo(age())}</td>
    </tr>
  );
}
