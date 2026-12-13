import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import type { Arb } from '../types';
import { route, setParams } from '../lib/router';
import { createLiveFeed } from '../lib/live';
import { marketLabel, americanToDecimal, fmtMoney, fmtOdds, fmtPoint, fmtStart } from '../lib/format';
import { setUpdatedAt } from '../state/conn';
import { sportMap, sports } from '../state/meta';
import { arbStake, oddsFormat, setArbStake } from '../state/settings';
import { BookChip, bookTitle } from '../components/BookChip';
import { EmptyState, SkeletonRows } from '../components/States';

type Row = Arb & { id: string };
const arbId = (a: Arb) => `${a.event_id}|${a.market}|${a.point ?? ''}`;

export default function ArbPage() {
  const sport = createMemo(() => route().params.get('sport') || 'all');
  const [st, setSt] = createStore<{ rows: Row[] | null; error: string | null }>({ rows: null, error: null });

  createEffect(
    on(
      () => true,
      () => {
        const stop = createLiveFeed<Arb[]>({
          stream: '/api/stream?arbs=1',
          event: 'arbs',
          poll: '/api/arbs?sport=all',
          pollMs: 5000,
          onData: (d) => {
            for (const a of d) (a as Row).id = arbId(a);
            setUpdatedAt(Date.now());
            setSt('error', null);
            if (!st.rows) setSt('rows', d as Row[]);
            else setSt('rows', reconcile(d as Row[], { key: 'id', merge: true }));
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

  const rows = createMemo(() => (st.rows ?? []).filter((a) => sport() === 'all' || a.sport === sport()));

  return (
    <div class="page table-page">
      <header class="page-head">
        <div class="page-head-row">
          <h1 class="page-title">Arbitrage</h1>
        </div>
        <p class="method">Guaranteed-profit combinations across books at matching lines. Prices move fast — confirm every leg before placing.</p>
      </header>
      <div class="filters">
        <label class="ctl">
          <span class="ctl-label">Sport</span>
          <select value={sport()} onChange={(e) => setParams({ sport: e.currentTarget.value === 'all' ? null : e.currentTarget.value })}>
            <option value="all">All sports</option>
            <For each={sports() ?? []}>{(s) => <option value={s.key}>{s.title}</option>}</For>
          </select>
        </label>
        <label class="ctl">
          <span class="ctl-label">Default total stake</span>
          <span class="money-in">
            $
            <input type="number" min="1" step="10" value={arbStake()} onInput={(e) => { const v = Number(e.currentTarget.value); if (v > 0) setArbStake(v); }} />
          </span>
        </label>
        <span class="count"><b>{rows().length}</b> opportunities</span>
      </div>
      <Show
        when={st.rows}
        fallback={
          <Show when={st.error} fallback={<SkeletonRows rows={6} cols={6} />}>
            <EmptyState title="Couldn't load arbitrage" tone="error"><p>{st.error}</p></EmptyState>
          </Show>
        }
      >
        <Show when={rows().length > 0} fallback={<EmptyState title="No arbitrage right now"><p class="muted">Arbs are rare and short-lived — this list updates live.</p></EmptyState>}>
          <div class="arb-list">
            <For each={rows()}>{(a) => <ArbCard a={a} />}</For>
          </div>
        </Show>
      </Show>
    </div>
  );
}

function ArbCard(p: { a: Row }) {
  const [custom, setCustom] = createSignal<number | null>(null);
  const total = () => custom() ?? arbStake();
  const start = createMemo(() => fmtStart(p.a.commence_time));
  const legs = createMemo(() =>
    p.a.legs.map((l) => {
      const stake = (total() * l.stake_pct) / 100; // stake_pct is a percent (contract)
      return { l, stake, ret: stake * americanToDecimal(l.american) };
    }),
  );
  const guaranteed = createMemo(() => Math.min(...legs().map((x) => x.ret)));
  const lineLabel = () =>
    p.a.market === 'h2h' ? '' : p.a.market === 'totals' || p.a.market.startsWith('player_') ? ` ${p.a.point ?? ''}` : p.a.point !== null ? ` ±${Math.abs(p.a.point)}` : '';

  return (
    <article class="arb-card">
      <header class="arb-head">
        <div class="arb-profit">+{p.a.profit_pct.toFixed(2)}%</div>
        <div class="arb-game">
          <div class="game-teams">{p.a.away_team} <span class="at">@</span> {p.a.home_team}</div>
          <div class="game-meta">
            <Show when={p.a.live} fallback={<span class="muted">{start().day} {start().time}</span>}>
              <span class="badge-live">Live</span>
            </Show>
            <span class="sport-tag">{sportMap().get(p.a.sport)?.title ?? p.a.sport}</span>
            <span class="muted">{marketLabel(p.a.market)}{lineLabel()}</span>
          </div>
        </div>
      </header>
      <table class="dtable legs">
        <thead>
          <tr>
            <th>Bet</th>
            <th>Book</th>
            <th class="num">Line</th>
            <th class="num">Odds</th>
            <th class="num">Stake %</th>
            <th class="num">Stake</th>
            <th class="num">Return</th>
          </tr>
        </thead>
        <tbody>
          <For each={legs()}>
            {(x) => (
              <tr>
                <td class="bet">{x.l.outcome}</td>
                <td><span class="book-cell"><BookChip book={x.l.book} /> {bookTitle(x.l.book)}</span></td>
                <td class="num ln">{x.l.point === null ? '—' : fmtPoint(x.l.point, p.a.market, x.l.outcome)}</td>
                <td class="num px">{fmtOdds(x.l.american, oddsFormat())}</td>
                <td class="num">{x.l.stake_pct.toFixed(2)}%</td>
                <td class="num strong">{fmtMoney(x.stake)}</td>
                <td class="num">{fmtMoney(x.ret)}</td>
              </tr>
            )}
          </For>
        </tbody>
      </table>
      <footer class="arb-foot">
        <label class="money-in">
          Total stake $
          <input type="number" min="1" step="10" value={total()} onInput={(e) => { const v = Number(e.currentTarget.value); setCustom(v > 0 ? v : null); }} />
        </label>
        <span>
          Guaranteed return <b>{fmtMoney(guaranteed())}</b>
          <span class="pos"> (+{fmtMoney(guaranteed() - total())})</span>
        </span>
      </footer>
    </article>
  );
}
