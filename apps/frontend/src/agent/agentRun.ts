// Follows a server-side agent run on `GET …/events`.

import { api } from '../api/api.js';
import type { AgentEvent, AgentRunEnded, AgentRunResponse } from '../api/types.js';
import { isStreamPiece } from './agentView.js';

/** Waits for the thread's run to end; `onEvent` gets each progress event. */
function followRun(id: string, onEvent: (event: AgentEvent) => void): Promise<AgentRunEnded> {
  return new Promise((resolve) => {
    const source = new EventSource(`/api/agent/threads/${encodeURIComponent(id)}/events`);
    source.addEventListener('agent', (e) => onEvent(JSON.parse((e as MessageEvent<string>).data) as AgentEvent));
    source.addEventListener('end', (e) => {
      source.close();
      resolve(JSON.parse((e as MessageEvent<string>).data) as AgentRunEnded);
    });
    // `EventSource` reconnects by itself and resumes after the last event it got.
  });
}

/** The one attention stream of the page and its listeners (a browser allows few streams
 * per host, so the panels share it). */
const attention: { source: EventSource | null; listeners: Set<() => void> } = { source: null, listeners: new Set() };

/** Calls `onChange` when the stream (re)connects and on each `thread.attention_changed`
 * event of `GET /api/agent/attention/events`. Returns the function that stops it; the
 * stream closes when its last listener stops. */
export function followAttention(onChange: () => void): () => void {
  attention.listeners.add(onChange);
  if (attention.source) {
    // Already connected: this listener reads its data once now, as on a connect.
    if (attention.source.readyState === EventSource.OPEN) onChange();
  } else {
    const source = new EventSource('/api/agent/attention/events');
    const notify = () => attention.listeners.forEach((listener) => listener());
    source.addEventListener('open', notify);
    source.addEventListener('thread.attention_changed', notify);
    attention.source = source;
  }
  return () => {
    attention.listeners.delete(onChange);
    if (attention.listeners.size === 0 && attention.source) {
      attention.source.close();
      attention.source = null;
    }
  };
}

/** The run's result, built from the stream: its events (without the pieces of streamed
 * model calls, as in the server's own response) and the final thread. */
export async function waitForRun(id: string, onEvent: (event: AgentEvent) => void): Promise<AgentRunResponse> {
  const events: AgentEvent[] = [];
  const ended = await followRun(id, (event) => {
    if (!isStreamPiece(event)) events.push(event);
    onEvent(event);
  });
  if ('idle' in ended) return { end: 'done', events, thread: await api.agentThread(id) };
  if ('error' in ended) throw new Error(ended.error);
  return { end: ended.end, events, thread: ended.thread };
}
