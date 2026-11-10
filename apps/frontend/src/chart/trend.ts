import type { FindingsTrend } from '../api/types.js';
import { visibleOwner } from './chartView.js';

/** One value per commit, oldest first; `null` where no full check ran on that commit. */
export type TrendSeries = (number | null)[];

/** Finding counts per visible folder over the trend's commits (a hidden component's
 *  findings count for its visible ancestor). Only folders with a finding in some commit. */
export function trendByFolder(trend: FindingsTrend, visible: readonly string[]): Map<string, TrendSeries> {
  const out = new Map<string, TrendSeries>();
  trend.commits.forEach((commit, i) => {
    for (const [folder, n] of Object.entries(commit.entry?.components ?? {})) {
      const owner = visibleOwner(folder, visible);
      if (!owner || n <= 0) continue;
      let series = out.get(owner);
      if (!series) {
        series = trend.commits.map((c) => (c.entry ? 0 : null));
        out.set(owner, series);
      }
      series[i] = (series[i] ?? 0) + n;
    }
  });
  return out;
}

/** SVG path of a sparkline in a `width` x `height` box: one segment per run of commits
 *  with a value; a commit with no run breaks the line. Empty with no values. */
export function sparkPath(values: TrendSeries, width: number, height: number): string {
  const max = Math.max(1, ...values.map((v) => v ?? 0));
  const step = values.length > 1 ? width / (values.length - 1) : 0;
  const parts: string[] = [];
  let open = false;
  values.forEach((v, i) => {
    if (v === null) {
      open = false;
      return;
    }
    const x = (values.length > 1 ? i * step : width / 2).toFixed(1);
    const y = (height - (v / max) * height).toFixed(1);
    parts.push(`${open ? 'L' : 'M'}${x} ${y}`);
    open = true;
  });
  return parts.join(' ');
}

/** `12 → 3 over 8 checked commits`, for a tooltip. */
export function trendSummary(values: TrendSeries): string {
  const known = values.filter((v): v is number => v !== null);
  if (known.length === 0) return 'no checked commits';
  return `${known[0]} → ${known[known.length - 1]} finding(s) over ${known.length} checked commit(s)`;
}
