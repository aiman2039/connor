import type { RunActionView } from '../api/types.js';

/** The action is alive: it can be stopped, and the list is polled. */
export const isLive = (a: RunActionView) => a.state === 'running' || a.state === 'stopping';

/** Short state text for the button title and the output header. */
export function runStateLabel(a: RunActionView): string {
  if (a.state === 'failed') return a.exitCode == null ? 'failed' : `failed (exit ${a.exitCode})`;
  if (a.state === 'exited') return 'exited 0';
  return a.state;
}

/** Poll while an action runs or its output is open; stop otherwise. */
export function shouldPoll(actions: RunActionView[], open: string | null): boolean {
  return open !== null || actions.some(isLive);
}
