import { For, type JSX } from 'solid-js';

export function SkeletonRows(props: { rows?: number; cols?: number }) {
  return (
    <div class="skeleton" aria-busy="true" aria-label="Loading">
      <For each={Array.from({ length: props.rows ?? 8 })}>
        {() => (
          <div class="sk-row">
            <For each={Array.from({ length: props.cols ?? 10 })}>{(_, i) => <div class="sk-bar" style={{ width: i() === 0 ? '160px' : '56px' }} />}</For>
          </div>
        )}
      </For>
    </div>
  );
}

export function EmptyState(props: { title: string; children?: JSX.Element; tone?: 'error' }) {
  return (
    <div class="empty" classList={{ 'empty-error': props.tone === 'error' }}>
      <div class="empty-title">{props.title}</div>
      {props.children}
    </div>
  );
}
