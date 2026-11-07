/** Floating notices: pure list helpers, so the UI only renders. */

export type ToastLevel = 'info' | 'warn' | 'error';

export interface Toast {
  id: number;
  text: string;
  level: ToastLevel;
  /** How many times the same notice arrived; shown as ×N. */
  count: number;
  /** Time of the last arrival (ms); info and warnings fade from here. */
  at: number;
}

/** Info and warnings fade after this; errors stay until dismissed. */
export const TOAST_TTL_MS = 5000;
const MAX_TOASTS = 5;

/** Adds a notice. The same text and level collapses into one toast with a higher count. */
export function pushToast(list: Toast[], text: string, level: ToastLevel, id: number, now: number): Toast[] {
  const same = list.find((t) => t.text === text && t.level === level);
  if (same) {
    const bumped = { ...same, count: same.count + 1, at: now };
    return [...list.filter((t) => t !== same), bumped];
  }
  const next = [...list, { id, text, level, count: 1, at: now }];
  while (next.length > MAX_TOASTS) {
    // Drop the oldest notice that fades anyway; drop the oldest error only when all are errors.
    const victim = next.findIndex((t) => t.level !== 'error');
    next.splice(victim >= 0 ? victim : 0, 1);
  }
  return next;
}

export function isExpired(toast: Toast, now: number, ttl = TOAST_TTL_MS): boolean {
  return toast.level !== 'error' && now - toast.at >= ttl;
}

/** Milliseconds until the next toast expires, or null when none will. */
export function nextExpiry(list: Toast[], now: number, ttl = TOAST_TTL_MS): number | null {
  const times = list.filter((t) => t.level !== 'error').map((t) => Math.max(0, t.at + ttl - now));
  return times.length ? Math.min(...times) : null;
}

/** Readable text for a thrown value. A 5xx with an empty body means the proxy found no backend. */
export function describeError(error: unknown): string {
  const raw = (error instanceof Error ? error.message : String(error)).replace(/^\w*Error:\s*/, '').trim();
  const empty = /^\S+ failed \((\d{3})\):?$/.exec(raw);
  if (empty?.[1]?.startsWith('5')) return `Backend unreachable or restarting (${empty[1]})`;
  if (/^(Failed to fetch|NetworkError|Load failed)/i.test(raw)) return 'Backend unreachable or restarting';
  return raw;
}
