import type { LegendGroup } from './legend.js';

/** The legend of the edges on screen, one group per overlay. */
export function ChartLegend({ groups }: { groups: readonly LegendGroup[] }) {
  if (groups.length === 0) return null;
  return (
    <span className="chart-legend" aria-label="Edge colors">
      {groups.map((g) => (
        <span key={g.title} className="chart-legend-group">
          <b>{g.title}</b>
          {g.rows.map((r) => (
            <span key={r.key}>
              <svg width="18" height="4" aria-hidden="true">
                <line x1="0" y1="2" x2="18" y2="2" stroke={r.color} strokeWidth="2" strokeDasharray={r.dash} />
              </svg>
              {r.label}
            </span>
          ))}
        </span>
      ))}
    </span>
  );
}
