// Follows a server-side agent run on `GET …/events`.

import { api } from '../api/api.js';
import type { AgentEvent, AgentRunEnded, AgentRunResponse } from '../api/types.js';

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

/** The run's result, built from the stream: its events and the final thread. */
export async function waitForRun(id: string, onEvent: (event: AgentEvent) => void): Promise<AgentRunResponse> {
  const events: AgentEvent[] = [];
  const ended = await followRun(id, (event) => {
    events.push(event);
    onEvent(event);
  });
  if (ended.idle) return { end: 'done', events, thread: await api.agentThread(id) };
  if (ended.error !== undefined) throw new Error(ended.error);
  return { end: ended.end, events, thread: ended.thread };
}
