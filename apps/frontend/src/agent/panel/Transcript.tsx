import type { RefObject } from 'react';

import type { AgentThreadHeader, AgentThreadView, ChangeRequest, WorktreeDiff } from '../../api/types.js';
import { STARTER_PROMPTS, clip, delegationLine, delegationOf, describeToolCall, diffLineClass, eventNote, liveReasoningTail, requestOrigin, type LiveReply } from '../agentView.js';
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
  diff: WorktreeDiff | null;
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
}

/** The open thread's change requests, worktree diff, notices, transcript and notes. */
export function Transcript(p: Props) {
  const { thread, threads, requests, requestsOpen, busy, running, live, childLine, diff, shownFrom, setClearedAt, notes, threadModel, composerRef, setInput, setForkDraft, open, acceptRequest, dismissRequest } = p;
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

      {diff && (
        <div className="agent-diff">
          <div className="agent-preview-label">
            {diff.files.length} file(s) changed since {diff.base.slice(0, 10)}
            {diff.truncated ? ' · diff truncated' : ''}
          </div>
          <ul>
            {diff.files.map((f) => (
              <li key={f} className="mono">
                {f}
              </li>
            ))}
          </ul>
          {diff.diff ? (
            <pre>
              {diff.diff.split('\n').map((line, i) => (
                <span key={i} className={`diff-${diffLineClass(line) || 'ctx'}`}>
                  {line}
                  {'\n'}
                </span>
              ))}
            </pre>
          ) : (
            <div className="muted">No changes yet.</div>
          )}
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

      <div className="chat-log agent-log">
        {thread.transcript.length === 0 && !running && (
          <div className="agent-empty">
            <h3>Working in {thread.scope === '.' ? 'repo root' : thread.scope}</h3>
            <p>The agent can read anywhere. Writes outside this folder pause for your approval.</p>
            {STARTER_PROMPTS.map((prompt) => (
              <button
                key={prompt}
                className="agent-starter"
                onClick={() => {
                  setInput(prompt);
                  composerRef.current?.focus();
                }}
              >
                {prompt}
              </button>
            ))}
          </div>
        )}
        {thread.transcript.slice(shownFrom).map((entry, j) => {
          const i = j + shownFrom;
          switch (entry.kind) {
            case 'user':
            case 'assistant':
              return (
                <div key={i} className={`chat-msg ${entry.kind}`}>
                  <span className="chat-role">
                    {entry.kind}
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
                    key={i}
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
                <div key={i} className="agent-tool mono">
                  → {describeToolCall(entry)}
                </div>
              );
            }
            case 'image':
              return (
                <div key={i} className="chat-msg user agent-image-msg">
                  <span className="chat-role">user</span>
                  <a href={attachmentUrl(thread.id, entry.sha256)} target="_blank" rel="noreferrer" title={imageCaption(entry)}>
                    <img className="agent-image" src={attachmentUrl(thread.id, entry.sha256)} alt={entry.name || 'attached image'} loading="lazy" />
                  </a>
                  <span className="muted agent-image-caption">{imageCaption(entry)}</span>
                </div>
              );
            case 'notice':
              return (
                <div key={i} className="agent-note">
                  {entry.text}
                </div>
              );
            case 'event': {
              const note = eventNote(entry.event);
              return note ? (
                <div key={i} className="agent-note">
                  {note}
                </div>
              ) : null;
            }
            case 'tool_result':
              return (
                <details key={i} className={`agent-result${entry.is_error ? ' bad' : ''}`}>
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
            <span className="chat-role">assistant</span>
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
