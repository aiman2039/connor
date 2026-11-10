import { useCallback, useEffect, useState } from 'react';

import { api } from '../../api/api.js';
import type { AgentThreadView, ApplyMethod, ApplyPreview } from '../../api/types.js';
import { describeError } from '../../ui/toasts.js';
import { APPLY_METHODS, applyBody, applyMethodLabel, canConfirmApply } from '../worktreeApply.js';

interface Props {
  threadId: string;
  /** The agent is working: the confirm waits. */
  busy: boolean;
  /** The thread after the apply (its worktree may be removed). */
  onApplied: (thread: AgentThreadView) => void;
  onClose: () => void;
}

/**
 * "Apply to main checkout": a preview first (method, commits, files, predicted conflicts,
 * what blocks it), then only the user's confirm applies it. A conflict aborts and leaves
 * the main checkout as it was. Connor never applies by itself.
 */
export function ApplyPanel({ threadId, busy, onApplied, onClose }: Props) {
  const [preview, setPreview] = useState<ApplyPreview | null>(null);
  const [remove, setRemove] = useState(false);
  const [work, setWork] = useState('');
  const [error, setError] = useState('');

  const load = useCallback(
    async (method?: ApplyMethod) => {
      setError('');
      setWork('Reading…');
      try {
        setPreview(await api.applyPreview(threadId, method));
      } catch (e) {
        setError(describeError(e));
      } finally {
        setWork('');
      }
    },
    [threadId],
  );

  useEffect(() => {
    setPreview(null);
    void load();
  }, [load]);

  const confirm = async () => {
    if (!preview) return;
    setError('');
    setWork('Applying…');
    try {
      const reply = await api.applyWorktree(threadId, applyBody(preview, remove));
      onApplied(reply.thread);
      onClose();
    } catch (e) {
      setError(describeError(e));
      void load(preview.method);
    } finally {
      setWork('');
    }
  };

  return (
    <div className="pr-draft" role="dialog" aria-label="Apply to main checkout">
      <div className="agent-worktree">
        <span className="muted">Apply to main checkout</span>
        {APPLY_METHODS.map((m) => (
          <button
            key={m}
            className={`sm ghost${preview?.method === m ? ' on' : ''}`}
            aria-pressed={preview?.method === m}
            disabled={!!work || (!!preview && !preview.methods.includes(m))}
            onClick={() => void load(m)}
          >
            {applyMethodLabel(m)}
          </button>
        ))}
        {work && <span className="muted">{work}</span>}
      </div>
      {preview && (
        <>
          <p>{preview.summary}</p>
          <p className="muted mono">
            {preview.branch} → {preview.targetBranch ?? 'detached HEAD'} at {preview.target.slice(0, 10)}
          </p>
          {preview.commits.length > 0 && (
            <ul className="pr-list">
              {preview.commits.map((c) => (
                <li key={c.id}>
                  <span className="mono">{c.id.slice(0, 10)}</span> {c.summary}
                </li>
              ))}
            </ul>
          )}
          {preview.files.length > 0 && <p className="muted mono">{preview.files.join(', ')}</p>}
          {!preview.conflictsKnown && <p className="muted">Conflicts cannot be predicted for this method; a conflict aborts and leaves the main checkout as it was.</p>}
          {preview.uncommitted > 0 && <p className="muted">{preview.uncommitted} uncommitted file(s) in the worktree are not applied; commit them first.</p>}
          {preview.blockers.length > 0 && (
            <ul className="pr-blockers">
              {preview.blockers.map((b) => (
                <li key={b} className="danger-text">
                  {b}
                </li>
              ))}
            </ul>
          )}
          <label className="pr-draft-check">
            <input type="checkbox" checked={remove} onChange={(e) => setRemove(e.target.checked)} />
            Remove the worktree folder after (the branch stays)
          </label>
        </>
      )}
      {error && <p className="danger-text">{error}</p>}
      <div className="agent-worktree">
        <button className="sm primary" disabled={!preview || !canConfirmApply(preview) || !!work || busy} onClick={() => void confirm()}>
          Confirm apply
        </button>
        <button className="sm ghost" disabled={!!work} onClick={() => void load(preview?.method)}>
          Refresh
        </button>
        <button className="sm" onClick={onClose}>
          Cancel
        </button>
        {busy && <span className="muted">The agent is working; wait for it to finish.</span>}
      </div>
    </div>
  );
}
