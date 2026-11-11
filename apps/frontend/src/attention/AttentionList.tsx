import type { AttentionReport } from '../api/types.js';
import { attentionGroups } from './groups.js';

interface Props {
  report: AttentionReport | null;
  nowMs: number;
  activeId: string | undefined;
  onPick: (id: string) => void;
  /** Opens the Fleet board (all threads that need you or work). */
  onFleet: () => void;
}

/** The left rail's ATTENTION list: the threads that need the user, by state, with the
 * count per state and each thread's age. */
export function AttentionList({ report, nowMs, activeId, onPick, onFleet }: Props) {
  const groups = attentionGroups(report, nowMs);
  return (
    <section className="attention" aria-label="Attention">
      <h3 className="attention-head">
        <button className="attention-fleet" onClick={onFleet} title="Open the Fleet board: every thread that needs you or works">
          Attention <span aria-hidden>›</span>
        </button>
      </h3>
      {report === null && <p className="note">Loading…</p>}
      {report !== null && groups.length === 0 && <p className="note">Nothing needs you.</p>}
      {groups.map((g) => (
        <div key={g.status} className={`attention-group state-${g.status}`}>
          <div className="attention-title" title={g.hint}>
            <span>{g.title}</span>
            {g.status === 'working' && report?.stalled ? <span className="attention-stalled">{report.stalled} stalled</span> : null}
            <span className="tab-count">{g.count}</span>
          </div>
          {g.items.map((item) => (
            <button key={item.id} className={`attention-item${item.id === activeId ? ' active' : ''}`} title={item.id} onClick={() => onPick(item.id)}>
              <span className="attention-label">{item.label}</span>
              {item.stalled && <span className="attention-stalled">{item.stalled}</span>}
              <span className="attention-age">{item.age}</span>
            </button>
          ))}
        </div>
      ))}
    </section>
  );
}
