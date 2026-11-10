import { useCallback, useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { RunActionView } from '../api/types.js';
import { describeError } from '../ui/toasts.js';
import { isLive, runStateLabel, shouldPoll } from './runActions.js';

const POLL_MS = 1000;

/**
 * The worktree's run actions (`scripts.run.<name>` in the main checkout's root `.connor.jsonc`):
 * one start/stop button each, and the end of the output of the one that is open. Hidden when the
 * repo has none.
 */
export function RunActionsBar({ threadId }: { threadId: string }) {
  const [actions, setActions] = useState<RunActionView[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState('');

  const load = useCallback(async () => {
    try {
      setActions(await api.runActions(threadId));
    } catch (e) {
      setError(describeError(e));
    }
  }, [threadId]);

  useEffect(() => {
    setActions([]);
    setOpen(null);
    setError('');
    void load();
  }, [load]);

  useEffect(() => {
    if (!shouldPoll(actions, open)) return;
    const timer = window.setTimeout(() => void load(), POLL_MS);
    return () => window.clearTimeout(timer);
  }, [actions, open, load]);

  async function act(a: RunActionView) {
    setError('');
    try {
      await api.runAction(threadId, a.name, isLive(a) ? 'stop' : 'start');
      if (!isLive(a)) setOpen(a.name);
      await load();
    } catch (e) {
      setError(describeError(e));
    }
  }

  if (actions.length === 0 && !error) return null;
  const shown = actions.find((a) => a.name === open);
  return (
    <div className="agent-run" aria-label="Run actions">
      <div className="agent-worktree">
        <span className="muted">Run</span>
        {actions.map((a) => (
          <span key={a.name} className={`run-action ${a.state}`}>
            <button
              className={`sm${isLive(a) ? ' danger' : ''}`}
              disabled={a.state === 'stopping'}
              title={`${a.command} · ${runStateLabel(a)}`}
              onClick={() => void act(a)}
            >
              {isLive(a) ? `Stop ${a.name}` : `Start ${a.name}`}
            </button>
            <button
              className={`sm ghost${open === a.name ? ' on' : ''}`}
              title={`Output of ${a.name}`}
              onClick={() => setOpen(open === a.name ? null : a.name)}
            >
              {runStateLabel(a)}
            </button>
          </span>
        ))}
        {error && <span className="danger-text">{error}</span>}
      </div>
      {shown && (
        <pre className="run-output mono" aria-label={`Output of ${shown.name}`}>
          {shown.output || 'No output yet.'}
        </pre>
      )}
    </div>
  );
}
