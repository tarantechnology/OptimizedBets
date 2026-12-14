import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import type { Market, OddsEvent, OddsScreen, Outcome } from '../types';
import { route, setParams } from '../lib/router';
import { createLiveFeed } from '../lib/live';
import { flash } from '../lib/flash';
import { MARKET_LABEL, dayOffset, fmtOdds, fmtPct, fmtPoint, fmtSignedPct, fmtStart, americanToDecimal } from '../lib/format';
import { setUpdatedAt } from '../state/conn';
import { defaultSport } from '../state/meta';
import { hiddenSet, oddsFormat } from '../state/settings';
import { BookChip, bookTitle, bookType } from '../components/BookChip';
import { BookPicker } from '../components/BookPicker';
import { Seg } from '../components/Seg';
import { EmptyState, SkeletonRows } from '../components/States';

type Row = Outcome & { id: string };
type Ev = Omit<OddsEvent, 'outcomes'> & { outcomes: Row[] };
type Screen = Omit<OddsScreen, 'events'> & { events: Ev[] };
type DateFilter = 'today' | 'tomorrow' | 'all';

const MARKETS: Market[] = ['h2h', 'spreads', 'totals', 'props'];
const asMarket = (m: string | null): Market => (MARKETS.includes(m as Market) ? (m as Market) : 'h2h');

/** Give outcomes an `id` so `reconcile` can key every array level. */
function ingest(s: OddsScreen): Screen {
  for (const ev of s.events) for (const o of ev.outcomes) (o as Row).id = o.name;
  return s as Screen;
}

const isDiff = (o: Row, book: string) => {
  const c = o.cells[book];
  return !!c && c.point !== null && o.consensus_point !== null && c.point !== o.consensus_point;
};


export default function OddsPage() {
  const sport = createMemo(() => route().params.get('sport') || defaultSport());
  const market = createMemo(() => asMarket(route().params.get('market')));

  const [st, setSt] = createStore<{ screen: Screen | null; loading: boolean; error: string | null }>({
    screen: null,
    loading: true,
    error: null,
  });
  const [search, setSearch] = createSignal('');
  const [dateF, setDateF] = createSignal<DateFilter>('all');
  const [diffOnly, setDiffOnly] = createSignal(false);
  let searchEl!: HTMLInputElement;

  createEffect(
    on([sport, market], ([s, m]) => {
      setSt({ screen: null, loading: true, error: null });
      if (!s) return;
      const stop = createLiveFeed<OddsScreen>({
        stream: `/api/stream?sport=${encodeURIComponent(s)}&market=${m}`,
        event: 'odds',
        poll: `/api/odds?sport=${encodeURIComponent(s)}&market=${m}`,
        onData: (d) => {
          if (d.sport !== s || d.market !== m) return;
          const next = ingest(d);
          setUpdatedAt(Date.parse(d.updated_at) || Date.now());
          if (!st.screen) setSt({ screen: next, loading: false, error: null });
          else setSt('screen', reconcile(next, { key: 'id', merge: true }));
        },
        onError: (msg) => setSt({ loading: false, error: msg }),
      });
      onCleanup(stop);
    }),
  );
  onCleanup(() => setUpdatedAt(null));

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (e.key === '/' && !(t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement || t.isContentEditable)) {
        e.preventDefault();
        searchEl.focus();
        searchEl.select();
      }
    };
    document.addEventListener('keydown', onKey);
    onCleanup(() => document.removeEventListener('keydown', onKey));
  });

  const allBooks = createMemo(() => st.screen?.books ?? []);
  const visibleBooks = createMemo(() => allBooks().filter((b) => !hiddenSet().has(b)));

  const events = createMemo(() => {
    const evs = st.screen?.events ?? [];
    const q = search().trim().toLowerCase();
    const df = dateF();
    const diff = diffOnly() && market() !== 'h2h';
    const vb = diff ? visibleBooks() : [];
    return evs.filter((e) => {
      if (q && !e.home_team.toLowerCase().includes(q) && !e.away_team.toLowerCase().includes(q) && !e.outcomes.some((o) => o.name.toLowerCase().includes(q)))
        return false;
      if (df !== 'all') {
        const off = e.live ? 0 : dayOffset(e.commence_time);
        if (df === 'today' ? off > 0 : off !== 1) return false;
      }
      if (diff && !e.outcomes.some((o) => vb.some((b) => isDiff(o, b)))) return false;
      return true;
    });
  });

  const clearFilters = () => {
    setSearch('');
    setDateF('all');
    setDiffOnly(false);
  };

  return (
    <div class="page odds-page">
      <div class="toolbar">
        <div class="tabs" role="tablist">
          <For each={MARKETS}>
            {(m) => (
              <button role="tab" aria-selected={market() === m} classList={{ on: market() === m }} onClick={() => setParams({ market: m })}>
                {MARKET_LABEL[m]}
              </button>
            )}
          </For>
        </div>
        <div class="search">
          <input
            ref={searchEl}
            type="search"
            placeholder={market() === 'props' ? 'Search players or teams' : 'Search teams'}
            value={search()}
            onInput={(e) => setSearch(e.currentTarget.value)}
            onKeyDown={(e) => e.key === 'Escape' && (setSearch(''), e.currentTarget.blur())}
            aria-label="Search teams or players"
          />
          <kbd>/</kbd>
        </div>
        <Seg
          label="Date"
          value={dateF()}
          onChange={setDateF}
          options={[
            { value: 'today', label: 'Today' },
            { value: 'tomorrow', label: 'Tomorrow' },
            { value: 'all', label: 'All' },
          ]}
        />
        <label class="switch" classList={{ disabled: market() === 'h2h' }} title={market() === 'h2h' ? 'Moneyline has no lines' : 'Only games where books post different lines'}>
          <input type="checkbox" checked={diffOnly()} disabled={market() === 'h2h'} onChange={(e) => setDiffOnly(e.currentTarget.checked)} />
          <span class="track" />
          Different lines only
        </label>
        <BookPicker books={allBooks()} />

      </div>

      <Show
        when={st.screen}
        fallback={
          <Show when={st.error} fallback={<SkeletonRows rows={10} cols={14} />}>
            <EmptyState title="Couldn't load odds" tone="error">
              <p>{st.error}</p>
              <p class="muted">Retrying automatically every few seconds.</p>
            </EmptyState>
          </Show>
        }
      >
        <Show
          when={events().length > 0}
          fallback={
            <Show when={(st.screen?.events.length ?? 0) > 0} fallback={<EmptyState title={`No ${MARKET_LABEL[market()].toLowerCase()} odds for this sport right now`} />}>
              <EmptyState title="No games match your filters">
                <button class="btn" onClick={clearFilters}>Clear filters</button>
              </EmptyState>
            </Show>
          }
        >
          <Show when={visibleBooks().length > 0} fallback={<EmptyState title="All sportsbooks are hidden"><p class="muted">Use the Books menu to pick some.</p></EmptyState>}>
            <div class="grid-scroll" classList={{ 'is-props': market() === 'props' }} style={{ '--nbooks': visibleBooks().length }}>
              <div class="grid">
                <div class="ghead">
                  <div class="h-ev sk-ev">Game</div>
                  <div class="g-row g-row-head">
                    <div class="c-out sk-out">{market() === 'totals' ? 'Total' : market() === 'props' ? 'Player · line · stat' : 'Outcome'}</div>
                    <div class="c-best sk-best">Best odds</div>
                    <div class="c-fair sk-fair" title="No-vig fair odds at the consensus line">Fair</div>
                    <div class="c-evp sk-evp" title="EV% of the best price vs fair">EV%</div>
                    <For each={visibleBooks()}>
                      {(b) => (
                        <div class="c-bk h-bk" title={bookTitle(b)}>
                          <BookChip book={b} size="md" />
                          <Show when={bookType(b) !== 'sportsbook'}>
                            <span class={`btype-tag btype-${bookType(b)}`}>{bookType(b) === 'dfs' ? 'DFS' : 'EX'}</span>
                          </Show>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
                <For each={events()}>{(ev) => <EventBlock ev={ev} books={visibleBooks()} market={market()} query={search().trim().toLowerCase()} />}</For>
              </div>
            </div>
            <div class="grid-foot">
              <span>{events().length} of {st.screen!.events.length} games · {visibleBooks().length} books</span>
              <div class="legend">
                <span class="lg lg-ev">+EV (cell shows EV%)</span>
                <span class="lg lg-best">Best price</span>
                <span class="lg lg-line">Best line</span>
                <span class="lg lg-diff">Off-consensus line</span>
              </div>
            </div>
          </Show>
        </Show>
      </Show>
    </div>
  );
}

function EventBlock(p: { ev: Ev; books: string[]; market: Market; query: string }) {
  // Player search: if the query matches outcome names (not a team), show only those rows.
  const outcomes = createMemo(() => {
    const q = p.query;
    if (!q || p.ev.home_team.toLowerCase().includes(q) || p.ev.away_team.toLowerCase().includes(q)) return p.ev.outcomes;
    const hit = p.ev.outcomes.filter((o) => o.name.toLowerCase().includes(q));
    return hit.length ? hit : p.ev.outcomes;
  });
  const start = createMemo(() => fmtStart(p.ev.commence_time));
  const hasDiff = createMemo(() => p.market !== 'h2h' && p.ev.outcomes.some((o) => p.books.some((b) => isDiff(o, b))));
  return (
    <div class="evb">
      <div class="c-ev sk-ev">
        <div class="ev-info">
        <div class="ev-time">
          <Show when={p.ev.live} fallback={<><span class="ev-day">{start().day}</span> {start().time}</>}>
            <span class="badge-live">Live</span>
          </Show>
          <Show when={hasDiff()}>
            <span class="tag-diff" title="Books are posting different lines">≠ lines</span>
          </Show>
        </div>
        <div class="ev-team" title={p.ev.away_team}>{p.ev.away_team}</div>
        <div class="ev-team" title={p.ev.home_team}>
          <span class="at">@</span> {p.ev.home_team}
        </div>
        </div>
      </div>
      <div class="ev-rows">
        <For each={outcomes()}>{(o) => <OutcomeRow o={o} books={p.books} market={p.market} />}</For>
      </div>
    </div>
  );
}

function OutcomeRow(p: { o: Row; books: string[]; market: Market }) {
  return (
    <div class="g-row">
      <div class="c-out sk-out">
        <span class="o-name" title={p.o.name}>{p.o.name}</span>
        <Show when={p.o.consensus_point !== null && p.market !== 'props'}>
          <span class="o-pt">{fmtPoint(p.o.consensus_point, p.market, p.o.name)}</span>
        </Show>
      </div>
      <BestCell o={p.o} market={p.market} />
      <div class="c-fair sk-fair">
        <Show when={p.o.fair_american !== null} fallback={<span class="dash">—</span>}>
          <span class="px">{fmtOdds(p.o.fair_american!, oddsFormat())}</span>
          <span class="sub">{fmtPct(p.o.fair_prob ?? 0)}</span>
        </Show>
      </div>
      <div class="c-evp sk-evp" classList={{ pos: (p.o.ev_pct ?? 0) > 0, neg: (p.o.ev_pct ?? 0) < 0 }}>
        {p.o.ev_pct === null ? '—' : fmtSignedPct(p.o.ev_pct)}
      </div>
      <For each={p.books}>{(b) => <BookCell o={p.o} book={b} market={p.market} />}</For>
    </div>
  );
}

function BestCell(p: { o: Row; market: Market }) {
  return (
    <div class="c-best sk-best">
      <Show when={p.o.best} fallback={<span class="dash">—</span>}>
        {(b) => (
          <div class="best-main">
            <BookChip book={b().book} />
            <Show when={b().point !== null}>
              <span class="ln">{fmtPoint(b().point, p.market, p.o.name)}</span>
            </Show>
            <span class="px best-px">{fmtOdds(b().american, oddsFormat())}</span>
          </div>
        )}
      </Show>
      <Show when={p.o.best_line}>
        {(bl) => (
          <div class="best-line" title={`Best line: ${bookTitle(bl().book)} ${fmtPoint(bl().point, p.market, p.o.name)} ${fmtOdds(bl().american, oddsFormat())}`}>
            <span class="bl-label">Best line</span>
            <BookChip book={bl().book} />
            <span class="ln">{fmtPoint(bl().point, p.market, p.o.name)}</span>
            <span class="px">{fmtOdds(bl().american, oddsFormat())}</span>
          </div>
        )}
      </Show>
    </div>
  );
}

function BookCell(p: { o: Row; book: string; market: Market }) {
  let el: HTMLDivElement | undefined;
  const cell = () => p.o.cells[p.book];
  // Only this cell's effect runs when its price changes (fine-grained store).
  createEffect(
    on(
      () => cell()?.decimal,
      (cur, prev) => {
        if (cur === undefined || prev === undefined || cur === prev) return;
        flash(el, cur > prev ? 'up' : 'down');
      },
    ),
  );
  const isBest = () => {
    const c = cell();
    const b = p.o.best;
    return !!c && !!b && c.point === b.point && c.american === b.american;
  };
  const isBestLine = () => {
    const c = cell();
    const b = p.o.best_line;
    return !!c && !!b && c.point === b.point && c.american === b.american;
  };
  const tip = () => {
    const c = cell();
    if (!c) return `${bookTitle(p.book)}: not offered`;
    const t = new Date(c.last_update).toLocaleTimeString();
    const line = c.point !== null ? `${fmtPoint(c.point, p.market, p.o.name)} ` : '';
    if (bookType(p.book) === 'dfs') {
      const evd = c.ev_pct != null ? ` · ${c.ev_pct > 0 ? '+' : ''}${c.ev_pct.toFixed(2)}% vs breakeven` : '';
      return `${bookTitle(p.book)} · ${line}pick'em (payout set by entry type)${evd} · updated ${t}`;
    }
    const dec = americanToDecimal(c.american).toFixed(3);
    const evs = c.ev_pct != null ? ` · EV ${c.ev_pct > 0 ? '+' : ''}${c.ev_pct.toFixed(2)}%` : '';
    return `${bookTitle(p.book)} · ${line}${fmtOdds(c.american, 'american')} (${dec})${evs} · updated ${t}`;
  };
  // DFS apps quote a line, not a price (the feed's -137 is a placeholder).
  const dfs = () => bookType(p.book) === 'dfs';
  const ev = () => cell()?.ev_pct ?? null;
  const posEv = () => (ev() ?? 0) > 0;
  return (
    <div
      ref={el}
      class="c-bk cell"
      classList={{ best: isBest(), bline: isBestLine(), diff: isDiff(p.o, p.book), nocell: !cell(), pev: posEv() }}
      style={posEv() ? { '--t': Math.min(0.4, 0.1 + ev()! * 0.045) } : undefined}
      title={tip()}
      data-book={p.book}
      data-ev-pct={ev() ?? undefined}
    >
      <Show when={cell()} fallback={<span class="dash">—</span>}>
        {(c) => (
          <>
            <Show when={c().point !== null}>
              <span class="ln">{fmtPoint(c().point, p.market, p.o.name)}</span>
            </Show>
            <Show when={!dfs()} fallback={<span class="px px-dfs">pick</span>}>
              <span class="px">{fmtOdds(c().american, oddsFormat(), c().decimal)}</span>
            </Show>
            <Show when={posEv()}>
              <span class="cev">+{ev()!.toFixed(ev()! < 1 ? 2 : 1)}% EV</span>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}
