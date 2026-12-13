import { errMsg, getJSON, openStream, type StreamLike } from './api';
import { setConnStatus } from '../state/conn';

export interface FeedOptions<T> {
  /** SSE url; omit for poll-only feeds */
  stream?: string;
  /** SSE event name carrying the payload */
  event?: string;
  /** REST fallback url */
  poll: string;
  pollMs?: number;
  onData: (data: T) => void;
  onError?: (message: string) => void;
}

/**
 * SSE subscription with exponential-backoff reconnect. While SSE is down we
 * poll the REST endpoint every `pollMs` so data stays fresh; polling stops as
 * soon as the stream reopens. Returns a disposer.
 */
export function createLiveFeed<T>(o: FeedOptions<T>): () => void {
  const pollMs = o.pollMs ?? 5000;
  let disposed = false;
  let es: StreamLike | null = null;
  let streamOpen = false;
  let attempt = 0;
  let gotData = false;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let pollTimer: ReturnType<typeof setInterval> | undefined;
  let inFlight = false;

  const deliver = (d: T) => {
    if (disposed) return;
    gotData = true;
    o.onData(d);
  };

  async function pollOnce() {
    if (inFlight || disposed) return;
    inFlight = true;
    try {
      const d = await getJSON<T>(o.poll);
      deliver(d);
      if (!streamOpen && !disposed) setConnStatus('polling');
    } catch (e) {
      if (disposed) return;
      if (!streamOpen) setConnStatus('error');
      if (!gotData) o.onError?.(errMsg(e));
    } finally {
      inFlight = false;
    }
  }

  function startPolling() {
    if (pollTimer || disposed) return;
    void pollOnce();
    pollTimer = setInterval(pollOnce, pollMs);
  }
  function stopPolling() {
    clearInterval(pollTimer);
    pollTimer = undefined;
  }

  async function connect() {
    if (disposed) return;
    if (!o.stream || !o.event) return startPolling();
    let src: StreamLike;
    try {
      src = await openStream(o.stream);
    } catch {
      return scheduleReconnect();
    }
    if (disposed) return src.close();
    es = src;
    src.onOpen(() => {
      streamOpen = true;
      attempt = 0;
      stopPolling();
      setConnStatus('live');
    });
    src.on(o.event, (raw) => {
      try {
        deliver(JSON.parse(raw) as T);
      } catch {
        /* ignore malformed frame */
      }
    });
    src.onError(() => {
      src.close();
      if (es === src) es = null;
      streamOpen = false;
      if (disposed) return;
      setConnStatus(gotData ? 'polling' : 'error');
      startPolling();
      scheduleReconnect();
    });
  }

  function scheduleReconnect() {
    if (disposed) return;
    const delay = Math.min(30_000, 1000 * 2 ** attempt) * (0.8 + Math.random() * 0.4);
    attempt++;
    clearTimeout(retryTimer);
    retryTimer = setTimeout(connect, delay);
  }

  setConnStatus('connecting');
  void connect();
  // If the stream hasn't produced a payload quickly, fetch once via REST.
  const kick = setTimeout(() => !gotData && void pollOnce(), 2500);

  return () => {
    disposed = true;
    clearTimeout(kick);
    clearTimeout(retryTimer);
    stopPolling();
    es?.close();
    es = null;
  };
}
