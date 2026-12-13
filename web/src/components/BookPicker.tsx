import { For, Show, createSignal, onCleanup, onMount } from 'solid-js';
import { hiddenSet, setHiddenBooks, toggleBook } from '../state/settings';
import { BookChip, bookTitle } from './BookChip';

export function BookPicker(props: { books: string[] }) {
  const [open, setOpen] = createSignal(false);
  let root!: HTMLDivElement;
  const shown = () => props.books.filter((b) => !hiddenSet().has(b)).length;

  onMount(() => {
    const onDoc = (e: MouseEvent) => open() && !root.contains(e.target as Node) && setOpen(false);
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setOpen(false);
    document.addEventListener('mousedown', onDoc);
    document.addEventListener('keydown', onKey);
    onCleanup(() => {
      document.removeEventListener('mousedown', onDoc);
      document.removeEventListener('keydown', onKey);
    });
  });

  return (
    <div class="picker" ref={root}>
      <button class="btn" aria-haspopup="listbox" aria-expanded={open()} onClick={() => setOpen((v) => !v)}>
        Books <b>{shown()}</b>/{props.books.length} <span class="caret">▾</span>
      </button>
      <Show when={open()}>
        <div class="picker-pop" role="listbox" aria-multiselectable="true">
          <div class="picker-actions">
            <button class="link" onClick={() => setHiddenBooks((h) => h.filter((k) => !props.books.includes(k)))}>All</button>
            <button class="link" onClick={() => setHiddenBooks((h) => [...new Set([...h, ...props.books])])}>None</button>
          </div>
          <For each={props.books}>
            {(b) => (
              <label class="picker-item">
                <input type="checkbox" checked={!hiddenSet().has(b)} onChange={() => toggleBook(b)} />
                <BookChip book={b} />
                <span>{bookTitle(b)}</span>
              </label>
            )}
          </For>
        </div>
      </Show>
    </div>
  );
}
