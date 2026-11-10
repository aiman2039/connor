import type { FindingsTrend } from '../api/types.js';
import { Sparkline } from './Sparkline.js';

interface Props {
  trend: FindingsTrend | null;
  disabled: boolean;
  onToggle: () => void;
  /** Index of the commit the chart is compared with; `null` = none picked. */
  pick: number | null;
  onPick: (index: number) => void;
}

/** History row of the overlay panel: the findings trend toggle, the total findings per
 *  commit, and a commit slider that compares the chart with the picked commit. */
export function HistoryControls({ trend, disabled, onToggle, pick, onPick }: Props) {
  const commits = trend?.commits ?? [];
  const index = pick ?? commits.length - 1;
  const picked = commits[index];
  return (
    <>
      <span className="overlay-label">History</span>
      <div className="history-controls">
        <button
          className={trend ? 'on' : ''}
          aria-pressed={trend !== null}
          disabled={disabled}
          title="Findings per component over the last 20 commits, from saved `connor check` runs (a full run saves its counts for HEAD)"
          onClick={onToggle}
        >
          Trend
        </button>
        {trend && commits.length > 1 && (
          <>
            <Sparkline values={commits.map((c) => c.entry?.total ?? null)} width={60} />
            <input
              type="range"
              className="history-slider"
              min={0}
              max={commits.length - 1}
              value={index}
              disabled={disabled}
              aria-label="Compare the chart with a commit"
              aria-valuetext={picked ? `${picked.sha.slice(0, 7)} ${picked.subject}` : undefined}
              title="Pick a commit: the chart shows what changed since it (Compare)"
              onChange={(e) => onPick(Number(e.target.value))}
            />
          </>
        )}
        {trend && picked && (
          <span className="history-pick" title={`${picked.sha}\n${picked.subject}\n${historyLine(picked.entry)}`}>
            {picked.sha.slice(0, 7)}
            {picked.entry ? ` · ${picked.entry.total}` : ' · –'}
          </span>
        )}
      </div>
    </>
  );
}

function historyLine(entry: FindingsTrend['commits'][number]['entry']): string {
  if (!entry) return 'no saved check run';
  return `${entry.total} finding(s)${entry.dirty ? ' (run had uncommitted changes)' : ''}`;
}
