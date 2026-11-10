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

/** Calls `onChange` when the stream (re)connects and on each `thread.attention_changed`
 * event of `GET /api/agent/attention/events`. Returns the function that stops it. */
export function followAttention(onChange: () => void): () => void {
  const source = new EventSource('/api/agent/attention/events');
  source.addEventListener('open', onChange);
  source.addEventListener('thread.attention_changed', onChange);
  return () => source.close();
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
