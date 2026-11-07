/** Pure keyboard helpers for the themed Select listbox. */

export interface OptionLike {
  label: string;
  disabled?: boolean;
}

/** Index of the next enabled option from `from` in `step` direction (no wrap), or `from` when none. */
export function stepEnabled(options: OptionLike[], from: number, step: 1 | -1): number {
  for (let i = from + step; i >= 0 && i < options.length; i += step) {
    if (!options[i]!.disabled) return i;
  }
  return from;
}

/** First or last enabled option, or -1. */
export function edgeEnabled(options: OptionLike[], last: boolean): number {
  const start = last ? options.length : -1;
  const found = stepEnabled(options, start, last ? -1 : 1);
  return found === start ? -1 : found;
}

/**
 * Type-ahead: the first enabled option after `from` whose label starts with `query`
 * (case-insensitive), wrapping around. A repeated single letter cycles through matches.
 */
export function typeAhead(options: OptionLike[], query: string, from: number): number {
  const q = query.toLowerCase();
  if (!q) return -1;
  const single = q.length > 1 && [...q].every((c) => c === q[0]) ? q[0]! : null;
  const needle = single ?? q;
  // A fresh multi-letter query may still match the current option; a cycling one moves on.
  const startOffset = needle.length > 1 ? 0 : 1;
  for (let k = 0; k < options.length; k++) {
    const i = (Math.max(from, 0) + startOffset + k) % options.length;
    const option = options[i]!;
    if (!option.disabled && option.label.toLowerCase().startsWith(needle)) return i;
  }
  return -1;
}
