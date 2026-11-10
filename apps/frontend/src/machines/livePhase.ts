// The run phase of the thread open in the Agent panel, for the machine diagram. The panel
// publishes; the diagram reads. It lives outside React so it survives the panel unmounting.

import { useSyncExternalStore } from 'react';

import type { AgentEvent, RunPhaseView } from '../api/types.js';

/** A `phase` event of the run stream: the run machine took a transition. */
export function isPhaseEvent(event: AgentEvent): event is { type: 'phase' } & RunPhaseView {
  return event.type === 'phase' && typeof event.machine === 'string' && typeof event.phase === 'string';
}

export interface LivePhase {
  /** The thread open in the Agent panel; `null` for none. */
  threadId: string | null;
  /** Its last known phase; `null` until the status or a run event gives one. */
  view: RunPhaseView | null;
}

let current: LivePhase = { threadId: null, view: null };
const listeners = new Set<() => void>();

function set(next: LivePhase) {
  if (next.threadId === current.threadId && next.view === current.view) return;
  current = next;
  for (const listener of listeners) listener();
}

/** The Agent panel opened `threadId` (or closed its thread). */
export function publishThread(threadId: string | null) {
  if (threadId !== current.threadId) set({ threadId, view: null });
}

/** A phase for `threadId`: from its status or a `phase` event of its run. Phases of
 *  another thread are ignored. */
export function publishPhase(threadId: string, view: RunPhaseView) {
  if (threadId === current.threadId) set({ threadId, view });
}

export function livePhase(): LivePhase {
  return current;
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useLivePhase(): LivePhase {
  return useSyncExternalStore(subscribe, livePhase);
}
