import { For } from 'solid-js';
import { dismissToast, toasts } from '../state/toast';

export function Toasts() {
  return (
    <div class="toasts" role="status" aria-live="polite" id="toasts">
      <For each={toasts()}>
        {(t) => (
          <div class={`toast toast-${t.tone}`}>
            <span>{t.text}</span>
            <button class="toast-x" aria-label="Dismiss" onClick={() => dismissToast(t.id)}>×</button>
          </div>
        )}
      </For>
    </div>
  );
}
