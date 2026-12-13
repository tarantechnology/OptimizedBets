import { createSignal } from 'solid-js';

export interface Toast {
  id: number;
  text: string;
  tone: 'ok' | 'warn' | 'error';
}

export const [toasts, setToasts] = createSignal<Toast[]>([]);
let seq = 0;

export function showToast(text: string, tone: Toast['tone'] = 'ok', ms = 7000) {
  const id = ++seq;
  setToasts((t) => [...t, { id, text, tone }]);
  setTimeout(() => dismissToast(id), ms);
}
export const dismissToast = (id: number) => setToasts((t) => t.filter((x) => x.id !== id));
