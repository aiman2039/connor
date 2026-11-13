import { useEffect, useRef, type RefObject } from 'react';
import { Sparkles, User } from 'lucide-react';

import type { AgentThreadHeader, AgentThreadView, ChangeRequest } from '../../api/types.js';
import { clip, delegationLine, delegationOf, describeToolCall, eventNote, liveReasoningTail, requestOrigin, type LiveReply } from '../agentView.js';
import { attachmentUrl, imageCaption } from '../imageAttach.js';
import { keyOf, type ForkDraft } from './panelLogic.js';

interface Props {
  thread: AgentThreadView;
  threads: AgentThreadHeader[];
  requests: ChangeRequest[];
  requestsOpen: boolean;
  busy: string;
  running: boolean;
  /** The reply of the model call in progress, as it streams. */
  live: LiveReply;
  /** What the child of a running `delegate` call does now. */
  childLine: string | null;
  /** `/clear`: the first entry shown. */
  shownFrom: number;
  setClearedAt: (cleared: null) => void;
  notes: string[];
  threadModel: { provider: string; model: string } | null;
  composerRef: RefObject<HTMLTextAreaElement | null>;
  setInput: (text: string) => void;
  setForkDraft: (draft: ForkDraft) => void;
  open: (id: string) => Promise<void>;
  acceptRequest: (r: ChangeRequest) => Promise<void>;
  dismissRequest: (r: ChangeRequest) => Promise<void>;
  /** A thread search result to show: the transcript line `index` scrolls into view and
   * flashes once per `nonce`. */
  reveal?: { index: number; nonce: number } | null;
}

/** The open thread's change requests, notices, transcript and notes. */
export function Transcript(p: Props) {
  const { thread, threads, requests, requestsOpen, busy, running, live, childLine, shownFrom, setClearedAt, notes, threadModel, composerRef, setInput, setForkDraft, open, acceptRequest, dismissRequest, reveal } = p;
  const logRef = useRef<HTMLDivElement>(null);
  const revealed = useRef<number | null>(null);
  // A search hit: show the whole history if /clear hid the line, then scroll to it once.
  useEffect(() => {
    if (!reveal || revealed.current === reveal.nonce) return;
    if (reveal.index < shownFrom) return setClearedAt(null);
    const line = logRef.current?.querySelector<HTMLElement>(`[data-entry="${reveal.index}"]`);
    if (!line) return;
    revealed.current = reveal.nonce;
    line.scrollIntoView({ block: 'center' });
    line.classList.remove('search-flash');
    void line.offsetWidth;
    line.classList.add('search-flash');
  }, [reveal, shownFrom, setClearedAt, thread.transcript.length]);
  return (
    <>
      {requestsOpen && requests.length > 0 && (
        <div className="agent-requests" aria-label="Change requests">
          {requests.map((r) => (
            <div key={r.id} className="agent-request">
              <div className="agent-request-head">
                <span className="chip mono">{r.component}</span>
                <strong>{r.title}</strong>
              </div>
              {r.details && <div className="agent-request-details">{clip(r.details, 280)}</div>}
              <div className="row">
                <span className="muted">{requestOrigin(r)}</span>
                <button className="sm primary" disabled={!!busy} onClick={() => void acceptRequest(r)}>
                  Open as thread
                </button>
                <button className="sm" disabled={!!busy} onClick={() => void dismissRequest(r)}>
                  Dismiss
                </button>
              </div>
            </div>
          ))}
        </div>
      )}

      {(thread.notices ?? []).map((note, i) => (
        <div key={`n${i}`} className="agent-note">
          {note}
        </div>
      ))}

      {shownFrom > 0 && (
        <div className="agent-note">
          View cleared; {shownFrom} earlier entries are hidden (the history is kept).{' '}
          <button className="linkish" onClick={() => setClearedAt(null)}>
            Show all
          </button>
        </div>
      )}

      <div className="chat-log agent-log" ref={logRef}>
        {thread.transcript.length === 0 && !running && (
          <div className="agent-empty">
            <h3>Working in {thread.scope === '.' ? 'repo root' : thread.scope}</h3>
            <p>
              {thread.permissions === 'ask'
                ? 'The agent can read anywhere. Writes outside this folder, commands off the allowlist and MCP tools pause for your approval.'
                : 'The agent can read anywhere and runs without asking (permissions: auto). Rule files and the turn-end gate still ask; plan mode stays read-only.'}
            </p>
          </div>
        )}
        {thread.transcript.slice(shownFrom).map((entry, j) => {
          const i = j + shownFrom;
          switch (entry.kind) {
            case 'user':
            case 'assistant':
              return (
                <div key={i} data-entry={i} className={`chat-msg ${entry.kind}`}>
                  <span className="chat-role">
                    <RoleMark who={entry.kind} />
                    {entry.kind === 'assistant' && entry.fork_at !== undefined && (
                      <button
                        className="linkish fork-here"
                        disabled={!!busy || !!thread.pending}
                        onClick={() => setForkDraft({ keep: entry.fork_at, goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) })}
                      >
                        ⑂ Fork from here
                      </button>
                    )}
                  </span>
                  <span className="agent-text">{entry.text}</span>
                </div>
              );
            case 'tool_call': {
              const delegation = delegationOf(entry, thread.transcript, threads, thread.id);
              if (delegation) {
                const child = delegation.child;
                return (
                  <button
                    key={i} data-entry={i}
                    className={`linkish agent-tool delegation mono${delegation.outcome === 'failed' ? ' bad' : ''}`}
                    disabled={!child}
                    title={child ? 'Open the delegated thread' : 'The delegated thread is not in the list yet'}
                    onClick={() => child && void open(child.id)}
                  >
                    {delegationLine(delegation)}
                  </button>
                );
              }
              return (
                <div key={i} data-entry={i} className="agent-tool mono">
                  → {describeToolCall(entry)}
                </div>
              );
            }
            case 'image':
              return (
                <div key={i} data-entry={i} className="chat-msg user agent-image-msg">
                  <span className="chat-role">
                    <RoleMark who="user" />
                  </span>
                  <a href={attachmentUrl(thread.id, entry.sha256)} target="_blank" rel="noreferrer" title={imageCaption(entry)}>
                    <img className="agent-image" src={attachmentUrl(thread.id, entry.sha256)} alt={entry.name || 'attached image'} loading="lazy" />
                  </a>
                  <span className="muted agent-image-caption">{imageCaption(entry)}</span>
                </div>
              );
            case 'reasoning':
              return (
                <details key={i} data-entry={i} className="agent-thinking">
                  <summary>Thinking</summary>
                  <div className="agent-thinking-text">{entry.text}</div>
                </details>
              );
            case 'notice':
              return (
                <div key={i} data-entry={i} className="agent-note">
                  {entry.text}
                </div>
              );
            case 'event': {
              const note = eventNote(entry.event);
              return note ? (
                <div key={i} data-entry={i} className="agent-note">
                  {note}
                </div>
              ) : null;
            }
            case 'tool_result':
              return (
                <details key={i} data-entry={i} className={`agent-result${entry.is_error ? ' bad' : ''}`}>
                  <summary className="mono">
                    {entry.is_error ? '✗' : '✓'} {entry.content.split('\n')[0]?.slice(0, 120)}
                  </summary>
                  <pre>{entry.content}</pre>
                </details>
              );
          }
        })}
        {childLine && (
          <div className="agent-tool delegation mono agent-child-progress" aria-live="polite">
            {childLine}
          </div>
        )}
        {live.reasoning.trim() && (
          <div className="agent-live-reasoning" aria-label="The model's reasoning, live">
            {liveReasoningTail(live.reasoning)}
          </div>
        )}
        {live.text.trim() && (
          <div className="chat-msg assistant agent-live" aria-live="polite">
            <span className="chat-role">
              <RoleMark who="assistant" />
            </span>
            <span className="agent-text">{live.text}</span>
          </div>
        )}
      </div>

      {notes.map((note, i) => (
        <div key={i} className="agent-note">
          {note}
        </div>
      ))}
    </>
  );
}

/** Who speaks: a small avatar and a name, "You" (accent) or "Agent" (violet). */
function RoleMark({ who }: { who: 'user' | 'assistant' }) {
  const Glyph = who === 'user' ? User : Sparkles;
  return (
    <>
      <span className="chat-avatar" aria-hidden="true">
        <Glyph size={11} />
      </span>
      {who === 'user' ? 'You' : 'Agent'}
    </>
  );
}
