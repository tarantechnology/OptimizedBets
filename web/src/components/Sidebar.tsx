import { For, Show, createMemo } from 'solid-js';
import { route, setParams } from '../lib/router';
import { sports, sportsError, loadSports } from '../state/meta';
import type { Sport } from '../types';

export function Sidebar(props: { activeSport: string }) {
  const groups = createMemo(() => {
    const m = new Map<string, Sport[]>();
    for (const s of sports() ?? []) {
      const g = m.get(s.group);
      if (g) g.push(s);
      else m.set(s.group, [s]);
    }
    return [...m.entries()];
  });
  const allowAll = () => route().page !== 'odds';
  const total = createMemo(() => (sports() ?? []).reduce((a, s) => a + s.event_count, 0));
  const pick = (key: string) => setParams({ sport: key === 'all' ? null : key });

  return (
    <aside class="sidebar">
      <div class="sb-title">Sports</div>
      <Show when={sports()} fallback={
        <Show when={sportsError()} fallback={<div class="sb-skel"><For each={[1, 2, 3, 4, 5, 6]}>{() => <div class="sk-bar" />}</For></div>}>
          <div class="sb-err">
            Couldn't load sports.
            <button class="link" onClick={() => void loadSports()}>Retry</button>
          </div>
        </Show>
      }>
        <Show when={allowAll()}>
          <button class="sb-item" classList={{ active: props.activeSport === 'all' }} onClick={() => pick('all')}>
            <span>All sports</span>
            <span class="cnt">{total()}</span>
          </button>
        </Show>
        <For each={groups()}>
          {([group, list]) => (
            <div class="sb-group">
              <div class="sb-group-name">{group}</div>
              <For each={list}>
                {(s) => (
                  <button
                    class="sb-item"
                    classList={{ active: props.activeSport === s.key, dim: s.event_count === 0 }}
                    onClick={() => pick(s.key)}
                    title={s.key}
                  >
                    <span>{s.title}</span>
                    <span class="cnt">{s.event_count}</span>
                  </button>
                )}
              </For>
            </div>
          )}
        </For>
      </Show>
    </aside>
  );
}
