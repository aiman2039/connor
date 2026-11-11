import { findingLocation } from '../commands/connorCommands.js';
import { groupFindings, nothingToReview, severityCounts, type ReviewFinding, type ReviewState } from '../commands/reviewCommands.js';
import type { AgentThreadView } from '../api/types.js';

interface Props {
  review: ReviewState | null;
  thread: AgentThreadView;
  /** Opens a file in the center editor at a line. */
  onOpenFile: (path: string, line: number) => void;
  /** "Send to agent": adds the findings as a `[context]` note. */
  onSend: () => void;
  busy: string;
}

/** `/review` in the center pane: model findings grouped by file, then the check findings. */
export function ReviewSection({ review, thread, onOpenFile, onSend, busy }: Props) {
  if (!review || review.status === 'running') {
    return (
      <section className="agent-center-section">
        <h2>Review</h2>
        <p className="muted" role="status">
          Reviewing {review ? review.label : 'the changes'}… Runs connor check (all stages) for the touched components, then asks the thread&apos;s model.
        </p>
      </section>
    );
  }
  if (review.status === 'error') {
    return (
      <section className="agent-center-section">
        <h2>Review</h2>
        {nothingToReview(review.error) ? <p className="muted">{nothingToReview(review.error)}</p> : <p className="agent-error">{review.error}</p>}
      </section>
    );
  }
  const { report } = review;
  const groups = groupFindings(report.findings);
  const counts = severityCounts(report.findings);
  const worktree = thread.worktree;
  return (
    <section className="agent-center-section review-view" data-review-findings={report.findings.length}>
      <h2>Review · {report.label}</h2>
      <div className="row review-head">
        <span className="muted">
          {report.findings.length} finding(s){counts ? ` (${counts})` : ''} · {report.check.length} connor check finding(s) · {report.files.length} file(s)
        </span>
        <button className="sm primary" disabled={!!busy || (report.findings.length === 0 && report.check.length === 0)} onClick={onSend} title="Add the findings as context to your next message">
          Send to agent
        </button>
      </div>
      {worktree && <p className="muted">The changes are on branch {worktree.branch}; a click opens the file of the main tree (/diff shows the branch).</p>}
      {report.skipped.length > 0 && (
        <p className="muted">
          Not reviewed (too large):{' '}
          {report.skipped.map((s) => (
            <span key={s.path} className="mono" title={s.reason}>
              {s.path}{' '}
            </span>
          ))}
        </p>
      )}
      {groups.length === 0 ? (
        <p className="muted">The model found no problems.</p>
      ) : (
        groups.map((group) => (
          <div key={group.file} className="review-file">
            <h3 className="mono">{group.file}</h3>
            {group.findings.map((f, i) => (
              <FindingRow key={`${f.line}-${i}`} finding={f} onOpen={() => onOpenFile(f.file, f.line ?? 1)} />
            ))}
          </div>
        ))
      )}
      <h3>connor check{report.components.length ? ` · ${report.components.join(', ')}` : ''}</h3>
      {report.check.length === 0 ? (
        <p className="muted">No findings for the touched components.</p>
      ) : (
        <div className="connor-list connor-findings">
          {report.check.map((d, i) => (
            <button key={`${d.code}-${d.file}-${d.line}-${i}`} className="connor-finding" onClick={() => onOpenFile(d.file, d.line ?? 1)}>
              <span className="connor-finding-head">
                <span className="chip mono">{d.code}</span>
                <span className="mono">{findingLocation(d)}</span>
              </span>
              <span>{d.message}</span>
            </button>
          ))}
        </div>
      )}
    </section>
  );
}

function FindingRow({ finding, onOpen }: { finding: ReviewFinding; onOpen: () => void }) {
  return (
    <button className="connor-finding review-finding" onClick={onOpen} title="Open the file at this line">
      <span className="connor-finding-head">
        <span className={`chip review-severity ${finding.severity}`}>{finding.severity}</span>
        {finding.line !== null && <span className="mono">L{finding.line}</span>}
        <strong>{finding.title}</strong>
      </span>
      {finding.detail && <span>{finding.detail}</span>}
      {finding.suggestion && <span className="muted">Fix: {finding.suggestion}</span>}
    </button>
  );
}
