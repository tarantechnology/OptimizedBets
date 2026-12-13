import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js';
import { createStore, reconcile } from 'solid-js/store';
import type { Slip, SlipRule, SlipsEnvelope } from '../types';
import { createLiveFeed } from '../lib/live';
import { fmtAgo, fmtAmerican, fmtPct, fmtSignedPct, fmtStart } from '../lib/format';
import { now, setUpdatedAt } from '../state/conn';
import { BookChip, bookTitle } from '../components/BookChip';
import { EmptyState, SkeletonRows } from '../components/States';
import { STALE_SCAN_SECS } from '../components/ScanControl';
import { BetLink } from '../components/BetLink';

type Keyed = Slip & { id: string };
const slipId = (s: Slip) => `${s.book}|${s.legs.map((l) => l.bet).join('|')}`;
const domId = (id: string) => `slip-${id.replace(/[^a-zA-Z0-9_-]+/g, '-')}`;

export function ruleLine(r: SlipRule): string {
  const pays =
    r.payouts.length === 1 && r.payouts[0][0] === r.legs
      ? `pays ${r.payouts[0][1]}x`
      : `pays ${r.payouts.map(([k, m]) => `${k} of ${r.legs} = ${m}x`).join(', ')}`;
  return `${bookTitle(r.book)} · ${r.legs}-pick · ${pays} · leg breakeven ${fmtPct(r.breakeven_leg_prob, 2)}`;
}

export default function SlipsPage() {
  const [st, setSt] = createStore<{ rules: SlipRule[] | null; slips: Keyed[]; error: string | null }>({ rules: null, slips: [], error: null });
  const [book, setBook] = createSignal('all');
  const [scanAt, setScanAt] = createSignal<number | null>(null);
  const scanAge = () => {
    const t = scanAt();
    return t === null ? null : Math.max(0, Math.round((now() - t) / 1000));
  };

  createEffect(
    on(
      () => true,
      () => {
        const stop = createLiveFeed<SlipsEnvelope>({
          stream: '/api/stream?slips=1',
          event: 'slips',
          poll: '/api/slips',
          onData: (d) => {
            if (!d || !Array.isArray(d.slips)) return;
            for (const s of d.slips) (s as Keyed).id = slipId(s);
            setUpdatedAt(Date.parse(d.generated_at) || Date.now());
            setScanAt(typeof d.scan_age_secs === 'number' ? Date.now() - d.scan_age_secs * 1000 : null);
            setSt('error', null);
            setSt('rules', reconcile(d.rules, { key: 'book' }));
            setSt('slips', reconcile(d.slips as Keyed[], { key: 'id', merge: true }));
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

  /** One section per platform, in rule order; slips ranked by EV. */
  const sections = createMemo(() =>
    (st.rules ?? [])
      .filter((r) => book() === 'all' || r.book === book())
      .map((r) => ({ rule: r, slips: st.slips.filter((s) => s.book === r.book).sort((a, b) => b.ev_pct - a.ev_pct) })),
  );

  return (
    <div class="page table-page" id="slips-page">
      <header class="page-head">
        <div class="page-head-row">
          <h1 class="page-title" id="slips-title">DFS Slips</h1>
          <Show when={scanAge() !== null}>
            <span class="scan-age" classList={{ 'scan-stale': scanAge()! > STALE_SCAN_SECS }} id="slips-scan-age">
              Odds scanned {fmtAgo(scanAge()!)}
            </span>
          </Show>
          <nav class="export" aria-label="Export slips">
            <span class="muted">Export</span>
            <a id="slips-export-txt" href={`/api/slips.txt${book() !== 'all' ? `?book=${encodeURIComponent(book())}` : ''}`} target="_blank" rel="noopener">TXT</a>
            <a id="slips-export-json" href={`/api/slips${book() !== 'all' ? `?book=${encodeURIComponent(book())}` : ''}`} target="_blank" rel="noopener">JSON</a>
          </nav>
        </div>
        <p class="method" id="slips-methodology">
          Pick'em entries built from DFS props using sharp-weighted no-vig fair odds. Legs come from different games and players and are assumed independent.
        </p>
      </header>
      <div class="filters" role="search" aria-label="Filter DFS slips">
        <label class="ctl">
          <span class="ctl-label">Platform</span>
          <select id="slips-book" aria-label="DFS platform" value={book()} onChange={(e) => setBook(e.currentTarget.value)}>
            <option value="all">All platforms</option>
            <For each={st.rules ?? []}>{(r) => <option value={r.book}>{bookTitle(r.book)}</option>}</For>
          </select>
        </label>
        <span class="count" id="slips-count" aria-live="polite"><b>{st.slips.length}</b> slips</span>
      </div>
      <Show
        when={st.rules}
        fallback={
          <Show when={st.error} fallback={<SkeletonRows rows={8} cols={6} />}>
            <EmptyState title="Couldn't load DFS slips" tone="error"><p>{st.error}</p><p class="muted">Retrying automatically.</p></EmptyState>
          </Show>
        }
      >
        <div class="slips-scroll">
          <For each={sections()}>
            {(sec) => (
              <section class="slip-section" aria-labelledby={`slips-h-${sec.rule.book}`} data-book={sec.rule.book} id={`slips-${sec.rule.book}`}>
                <div class="slip-section-head">
                  <h2 class="slip-rule" id={`slips-h-${sec.rule.book}`}>
                    <BookChip book={sec.rule.book} size="md" /> {ruleLine(sec.rule)}
                  </h2>
                  <p class="slip-payout-note" id={`slips-payout-note-${sec.rule.book}`}>
                    ⚠ Payout multipliers vary by state/promo — verify in the app before entering.
                  </p>
                </div>
                <Show when={sec.slips.length > 0} fallback={<p class="muted slip-none">No slips with EV ≥ 0% on this platform right now.</p>}>
                  <ol class="slip-list">
                    <For each={sec.slips}>{(s, i) => <SlipCard s={s} rank={i() + 1} />}</For>
                  </ol>
                </Show>
              </section>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}

function SlipCard(p: { s: Keyed; rank: number }) {
  return (
    <li
      class="slip-card"
      id={domId(p.s.id)}
      data-book={p.s.book}
      data-entry-type={p.s.entry_type}
      data-ev-pct={p.s.ev_pct}
      data-hit-prob={p.s.hit_prob_all}
      data-legs={p.s.legs.map((l) => l.bet).join(' | ')}
      data-link={p.s.link ?? undefined}
      data-link-kind={p.s.link_kind ?? undefined}
    >
      <article aria-label={`${p.s.book_title} ${p.s.entry_type}, EV ${fmtSignedPct(p.s.ev_pct)}`}>
        <header class="slip-head">
          <span class="slip-rank">#{p.rank}</span>
          <span class="slip-ev" classList={{ neg: p.s.ev_pct < 0 }}>EV {fmtSignedPct(p.s.ev_pct)}</span>
          <span class="slip-stat">All legs hit <b>{fmtPct(p.s.hit_prob_all, 1)}</b></span>
          <span class="slip-stat">Expected return <b>{p.s.expected_return_multiple.toFixed(2)}x</b></span>
          <span class="slip-link">
            <BetLink link={p.s.link} kind={p.s.link_kind} book={p.s.book_title || bookTitle(p.s.book)} label={`${p.s.entry_type} entry`} />
          </span>
        </header>
        <ol class="slip-legs">
          <For each={p.s.legs}>
            {(l) => {
              const st = fmtStart(l.commence_time);
              return (
                <li class="slip-leg" data-bet={l.bet} data-player={l.player ?? undefined} data-fair-prob={l.fair_prob} data-market={l.market} data-link={l.link ?? undefined}>
                  <div class="leg-line">
                    <span class="leg-bet">{l.bet}</span>
                    <span class="leg-meta">
                      fair {fmtPct(l.fair_prob, 1)} ({fmtAmerican(l.fair_american)}) · {l.reference_count} refs
                      <Show when={l.sharp_reference}> · Sharp</Show>
                    </span>
                    <BetLink link={l.link} kind={l.link_kind} book={p.s.book_title || bookTitle(p.s.book)} label={l.bet} />
                  </div>
                  <div class="leg-event">
                    {l.event} · {st.day} {st.time}
                  </div>
                </li>
              );
            }}
          </For>
        </ol>
      </article>
    </li>
  );
}
