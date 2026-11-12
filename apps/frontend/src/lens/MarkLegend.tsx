import { MARK_STYLE, RUNTIME_ONLY_STYLE } from './marks.js';

/** The line samples: how an edge is known. The dashes are the ones the edges use. */
const LINES: readonly { key: string; label: string; dash?: string; round?: boolean }[] = [
  { key: 'declared', label: 'Declared in spec' },
  { key: 'code', label: 'Found in code', dash: MARK_STYLE.undeclared.dash },
  { key: 'runtime', label: 'Seen at runtime', dash: RUNTIME_ONLY_STYLE.dash, round: true },
];

/** The fixed legend under the components chart: the three line styles, the two colors
 *  (amber = not in the spec, accent = the selected card's edges) and the card status key. */
export function MarkLegend() {
  return (
    <div className="mark-legend" aria-label="Chart legend">
      {LINES.map((l) => (
        <span key={l.key}>
          <svg width="24" height="6" aria-hidden="true">
            <line x1="1" y1="3" x2="23" y2="3" stroke="var(--ink-2)" strokeWidth={l.round ? 2.4 : 2} strokeDasharray={l.dash} strokeLinecap={l.round ? 'round' : undefined} />
          </svg>
          {l.label}
        </span>
      ))}
      <span>
        <i className="swatch notspec" aria-hidden="true" />
        Not in spec
      </span>
      <span>
        <i className="swatch own" aria-hidden="true" />
        Links of the selected card
      </span>
      <span className="mark-legend-gap" />
      <span className="mark-legend-status">
        <b className="is-approved" title="Someone checked this part's description against its code">● Approved</b> · <b className="is-needs-ok" title="The description is new or the code changed since: review it and Approve">◐ Needs OK</b> · <b className="is-no-spec" title="This part has no spec (.connor.md) yet">◌ No spec</b> · <span title="How much of the part's code its spec covers">% = spec coverage</span>
      </span>
    </div>
  );
}
