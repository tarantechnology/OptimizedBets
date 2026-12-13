const timers = new WeakMap<Element, ReturnType<typeof setTimeout>>();

/** Restartable CSS flash; direction 'up' = better for the bettor. */
export function flash(el: HTMLElement | undefined, dir: 'up' | 'down') {
  if (!el) return;
  el.classList.remove('fl-up', 'fl-down');
  void el.offsetWidth; // restart animation
  el.classList.add(dir === 'up' ? 'fl-up' : 'fl-down');
  clearTimeout(timers.get(el));
  timers.set(el, setTimeout(() => el.classList.remove('fl-up', 'fl-down'), 1250));
}
