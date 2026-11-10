import { useCallback, useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { RunActionView } from '../api/types.js';
import { describeError } from '../ui/toasts.js';
import { isLive, shouldPoll } from './runActions.js';

const POLL_MS = 1000;

/** The worktree's run actions and the one whose output is open. */
export interface RunActionsState {
  actions: RunActionView[];
  /** The action whose output shows, or null. */
  open: string | null;
  setOpen: (name: string | null) => void;
  error: string;
  /** Starts the action (and opens its output), or stops it when it is alive. */
  act: (a: RunActionView) => void;
}

/**
 * The worktree's run actions (`scripts.run.<name>` in the main checkout's root
 * `.connor.jsonc`), polled while one is alive or its output is open. Empty when the repo
 * has none, and for `null` (a thread without a worktree folder).
 */
export function useRunActions(threadId: string | null): RunActionsState {
  const [actions, setActions] = useState<RunActionView[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState('');

  const load = useCallback(async () => {
    if (!threadId) return;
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
    if (!threadId) return;
    setError('');
    try {
      await api.runAction(threadId, a.name, isLive(a) ? 'stop' : 'start');
      if (!isLive(a)) setOpen(a.name);
      await load();
    } catch (e) {
      setError(describeError(e));
    }
  }

  return { actions, open, setOpen, error, act: (a) => void act(a) };
}

/** The end of the output of the open run action, and the last error; nothing otherwise. */
export function RunOutput({ run }: { run: RunActionsState }) {
  const shown = run.actions.find((a) => a.name === run.open);
  if (!shown && !run.error) return null;
  return (
    <div className="agent-run" aria-label="Run actions">
      {run.error && <span className="danger-text">{run.error}</span>}
      {shown && (
        <pre className="run-output mono" aria-label={`Output of ${shown.name}`}>
          {shown.output || 'No output yet.'}
        </pre>
      )}
    </div>
  );
}
