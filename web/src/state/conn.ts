import { createSignal } from 'solid-js';

export type ConnStatus = 'idle' | 'connecting' | 'live' | 'polling' | 'error';

export const [connStatus, setConnStatus] = createSignal<ConnStatus>('idle');
/** epoch ms of the freshest data currently on screen */
export const [updatedAt, setUpdatedAt] = createSignal<number | null>(null);

/** 1 Hz clock for "updated Xs ago" labels. */
export const [now, setNow] = createSignal(Date.now());
setInterval(() => setNow(Date.now()), 1000);
