import { useEffect, useState } from 'react';
import { api } from '../api/api.js';
import type { AgentThreadHeader } from '../api/types.js';
import { Select } from '../ui/Select.js';
import { threadLabel, type ThreadMapData } from './threadMap.js';

interface Props {
  threads: readonly AgentThreadHeader[];
  /** Selected thread id; '' = none. */
  value: string;
  disabled: boolean;
  onChange: (id: string) => void;
  /** Reloads the thread list (on focus). */
  onRefresh: () => void;
}

/** Thread row of the overlay panel: pick an agent thread to show on the chart. */
export function ThreadControls({ threads, value, disabled, onChange, onRefresh }: Props) {
  const shown = threads.filter((t) => !t.archived);
  return (
    <>
      <span className="overlay-label">Thread</span>
      <Select
        value={value}
        disabled={disabled}
        title="Show an agent thread on the chart: its scope, the components its worktree changed, the uses it added or removed, its open change requests and its delegated sub-agents"
        aria-label="Thread"
        onFocus={onRefresh}
        options={[
          { value: '', label: 'Thread: none' },
          ...shown.map((t) => ({ value: t.id, label: threadLabel(t), hint: t.id })),
        ]}
        onChange={onChange}
      />
    </>
  );
}

/** Loads what the thread overlay needs for thread `id`; `null` while none is picked.
 *  A thread with no worktree (or a removed one) has unknown files and diff, not an error. */
export function useThreadMapData(id: string, threads: readonly AgentThreadHeader[], onError: (e: unknown) => void): ThreadMapData | null {
  const [loaded, setLoaded] = useState<Omit<ThreadMapData, 'threads'> | null>(null);
  const header = threads.find((t) => t.id === id);
  // A new save of the thread (`last_ms`) reloads its diff.
  const lastMs = header?.last_ms;
  useEffect(() => {
    if (!id) {
      setLoaded(null);
      return;
    }
    let live = true;
    const thread = { id };
    void Promise.all([
      api.agentDiff(id).catch(() => null),
      api.agentCompare(id).catch(() => null),
      api.requests('open').catch((e: unknown) => {
        onError(e);
        return [];
      }),
    ]).then(([diff, compare, requests]) => {
      if (live) setLoaded({ thread, files: diff?.files ?? null, diff: compare, requests });
    });
    return () => {
      live = false;
    };
    // `onError` is not a dependency: a new callback each render must not reload.
  }, [id, lastMs]);
  if (!loaded || loaded.thread.id !== id) return null;
  return { ...loaded, thread: header ?? loaded.thread, threads };
}
