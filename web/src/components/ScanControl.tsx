import { Show, createEffect, createMemo, createSignal, on } from 'solid-js';
import { errMsg, getJSON, postJSON } from '../lib/api';
import { route } from '../lib/router';
import { fmtAgo } from '../lib/format';
import { now } from '../state/conn';
import { health, loadHealth, loadSports } from '../state/meta';
import { showToast } from '../state/toast';
import { persisted } from '../lib/persist';
import type { RefreshEstimate, RefreshResult } from '../types';

const [withProps, setWithProps] = persisted<boolean>('ob.scan.props', false, (v): v is boolean => typeof v === 'boolean');
const STALE_SCAN_SECS = 30 * 60;

/** Manual ("budget") mode: user-triggered upstream scans with cost estimate and budget guard. */
export function ScanControl() {
  const sport = createMemo(() => {
    const s = route().params.get('sport');
    return s && s !== 'all' ? s : 'all';
  });
  const [est, setEst] = createSignal<RefreshEstimate | null>(null);
  const [busy, setBusy] = createSignal(false);

  const loadEstimate = async () => {
    try {
      setEst(await getJSON<RefreshEstimate>(`/api/refresh/estimate?sport=${encodeURIComponent(sport())}&props=1`));
    } catch {
      setEst(null);
    }
  };
  createEffect(on(sport, () => void loadEstimate()));

  const cost = () => {
    const e = est();
    return e ? e.main_credits + (withProps() ? e.props_credits : 0) : null;
  };
  const today = () => health()?.credits_today ?? 0;
  const daily = () => health()?.daily_budget ?? null;
  const monthly = () => health()?.monthly_budget ?? null;
  const blockReason = createMemo(() => {
    const c = cost();
    if (c === null) return null;
    const d = daily();
    if (d !== null && today() + c > d) return `Over daily budget: needs ~${c}, ${Math.max(0, d - today())} left today`;
    const m = monthly();
    const cm = health()?.credits_month ?? 0;
    if (m !== null && cm + c > m) return `Over monthly budget: needs ~${c}, ${Math.max(0, m - cm)} left this month`;
    return null;
  });
  const nextScan = () => {
    const ns = health()?.next_scan;
    if (!ns) return null;
    const d = new Date(ns);
    if (Number.isNaN(d.getTime())) return null;
    const t = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
    const sameDay = d.toDateString() === new Date().toDateString();
    return sameDay ? t : `${d.toLocaleDateString([], { weekday: 'short' })} ${t}`;
  };
  const scanAge = () => {
    const ls = health()?.last_scan;
    return ls ? Math.max(0, Math.round((now() - Date.parse(ls)) / 1000)) : null;
  };

  const scan = async () => {
    if (busy() || blockReason()) return;
    setBusy(true);
    try {
      const r = await postJSON<RefreshResult>(`/api/refresh?sport=${encodeURIComponent(sport())}&props=${withProps() ? 1 : 0}`);
      const budget = r.daily_budget !== null ? ` / ${r.daily_budget}` : '';
      if (r.ok) {
        showToast(
          `Scan complete: ${r.credits_spent} credits spent (today ${r.credits_today}${budget}).${r.skipped_reason ? ` ${r.skipped_reason}` : ''}`,
          r.skipped_reason ? 'warn' : 'ok',
        );
      } else {
        showToast(`Scan skipped: ${r.skipped_reason ?? 'no calls made'} (today ${r.credits_today}${budget}).`, 'warn');
      }
    } catch (e) {
      showToast(`Scan failed: ${errMsg(e)}`, 'error');
    } finally {
      setBusy(false);
      void loadHealth();
      void loadSports();
      void loadEstimate();
    }
  };

  const blockShort = () => (blockReason()?.startsWith('Over monthly') ? 'Over monthly budget' : 'Over daily budget');
  return (
    <div class="scan" id="scan-control" role="group" aria-label="Manual scan">
      <button
        id="scan-now"
        class="scan-btn"
        disabled={busy() || !!blockReason()}
        title={blockReason() ?? `Fetch fresh odds from upstream for ${sport() === 'all' ? 'all sports' : sport()}`}
        aria-label={`Scan now, estimated ${cost() ?? '?'} credits`}
        onClick={() => void scan()}
      >
        <Show when={busy()}>
          <span class="spinner" aria-hidden="true" />
        </Show>
        {busy() ? 'Scanning…' : 'Scan now'}
        <Show when={!busy() && cost() !== null}>
          <span class="scan-cost">~{cost()} cr</span>
        </Show>
      </button>
      <label class="scan-props" title={`Include player props (~${est()?.props_credits ?? '?'} credits, charged per event)`}>
        <input type="checkbox" id="scan-props" checked={withProps()} onChange={(e) => setWithProps(e.currentTarget.checked)} aria-label="Include player props in scan" />
        Props <span class="muted">~{est()?.props_credits ?? '?'}</span>
      </label>
      <Show when={blockReason()}>
        <span class="scan-block" id="scan-block-reason" title={blockReason()!}>{blockShort()}</span>
      </Show>
      <span class="scan-meta" title={`Credits used today / daily budget${health()?.requests_remaining != null ? ` · upstream requests remaining: ${health()!.requests_remaining}` : ''}`}>
        Today <b id="credits-today">{today()}</b>/{daily() ?? '∞'}
      </span>
      <span class="scan-meta" classList={{ 'scan-stale': (scanAge() ?? 0) > STALE_SCAN_SECS }} id="last-scan">
        Scanned {scanAge() === null ? 'never' : fmtAgo(scanAge()!)}
      </span>
      <Show when={nextScan()}>
        <span class="scan-meta" id="next-scan" data-next-scan={health()?.next_scan ?? undefined} title={health()?.scan_times?.length ? `Auto-scan times: ${health()!.scan_times!.join(', ')}` : 'Next scheduled auto-scan'}>
          Next auto-scan <b>{nextScan()}</b>
        </span>
      </Show>
    </div>
  );
}

export { STALE_SCAN_SECS };
