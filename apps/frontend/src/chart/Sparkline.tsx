import { sparkPath, trendSummary, type TrendSeries } from './trend.js';

/** A small line of finding counts per commit, oldest left. */
export function Sparkline({ values, width = 44, height = 12 }: { values: TrendSeries; width?: number; height?: number }) {
  const path = sparkPath(values, width, height);
  if (!path) return null;
  return (
    <svg
      className="sparkline"
      width={width}
      height={height + 2}
      viewBox={`0 -1 ${width} ${height + 2}`}
      role="img"
      aria-label={`Findings trend: ${trendSummary(values)}`}
    >
      <title>{`Findings per commit, oldest left: ${trendSummary(values)}`}</title>
      <path d={path} />
    </svg>
  );
}
