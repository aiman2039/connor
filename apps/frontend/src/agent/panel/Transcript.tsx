import { useEffect, useRef, type RefObject } from 'react';
import { ChevronRight, Sparkles, User } from 'lucide-react';

import type { AgentThreadHeader, AgentThreadView, ChangeRequest } from '../../api/types.js';
import { clip, delegationLine, delegationOf, describeToolCall, eventNote, liveReasoningTail, requestOrigin, type LiveReply } from '../agentView.js';
import { segments, type ActivityStep } from '../activity.js';
import { attachmentUrl, imageCaption } from '../imageAttach.js';
import { useUiMode } from '../../ui/uiMode.js';
import { keyOf, nextSteps, workLine, type ForkDraft } from './panelLogic.js';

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
  /** Opens what the task changed (Simple mode's "Show me the change"). */
  onShowChanges?: () => void;
}

/** The open thread's change requests, notices, transcript and notes. */
export function Transcript(p: Props) {
  const { thread, threads, requests, requestsOpen, busy, running, live, childLine, shownFrom, setClearedAt, notes, threadModel, composerRef, setInput, setForkDraft, open, acceptRequest, dismissRequest, reveal } = p;
  const logRef = useRef<HTMLDivElement>(null);
  const revealed = useRef<number | null>(null);
  const simple = useUiMode().mode === 'simple';
  // A search hit: show the whole history if /clear hid the line, then scroll to it once.
  useEffect(() => {
    if (!reveal || revealed.current === reveal.nonce) return;
    if (reveal.index < shownFrom) return setClearedAt(null);
    const line = logRef.current?.querySelector<HTMLElement>(`[data-entry="${reveal.index}"]`);
    if (!line) return;
    revealed.current = reveal.nonce;
    // A line inside a folded activity row: unfold it first.
    line.closest('details:not([open])')?.setAttribute('open', '');
    line.scrollIntoView({ block: 'center' });
    line.classList.remove('search-flash');
    void line.offsetWidth;
    line.classList.add('search-flash');
  }, [reveal, shownFrom, setClearedAt, thread.transcript.length]);
  /** One transcript line as Expert shows it (Simple folds tool runs into activity rows). */
  const renderEntry = (entry: AgentThreadView['transcript'][number], i: number) => {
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
            {simple && entry.kind === 'assistant' && i === thread.transcript.length - 1 && !running && (
              <span className="agent-work">{workLine(thread.model, threads.find((t) => t.id === thread.id)?.cost)}</span>
            )}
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
    return null;
  };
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
        {simple
          ? segments(thread.transcript, shownFrom, (i) => {
              const e = thread.transcript[i];
              return e?.kind === 'tool_call' && delegationOf(e, thread.transcript, threads, thread.id) !== null;
            }).map((seg) =>
              seg.kind === 'entry' ? (
                renderEntry(thread.transcript[seg.index]!, seg.index)
              ) : (
                <ActivityRow key={`a${seg.first}`} steps={seg.steps} summary={seg.summary} />
              ),
            )
          : thread.transcript.slice(shownFrom).map((entry, j) => renderEntry(entry, j + shownFrom))}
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
      {simple && (
        <div className="next-steps" aria-label="Next steps">
          {nextSteps(thread, running).map((step) => (
            <button
              key={step.id}
              type="button"
              className="chip next-step"
              disabled={!!busy}
              onClick={() => {
                if (step.text === null) return p.onShowChanges?.();
                setInput(step.text);
                composerRef.current?.focus();
              }}
            >
              {step.label}
            </button>
          ))}
        </div>
      )}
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

/** A run of tool calls in one row: "Read 3 files · changed 1 file", unfolding to each step
 *  in plain words. Each step keeps the transcript indexes, so a search hit can reach it. */
function ActivityRow({ steps, summary }: { steps: ActivityStep[]; summary: string }) {
  return (
    <details className="agent-activity" data-entry={steps[0]?.call}>
      <summary>
        <ChevronRight size={12} className="agent-activity-caret" aria-hidden="true" />
        {summary}
      </summary>
      <ul>
        {steps.map((s) => (
          <li key={s.call} data-entry={s.call} className={s.failed ? 'bad' : ''}>
            {s.result !== null && s.result !== s.call && <span data-entry={s.result} hidden />}
            <span className="agent-activity-mark" aria-hidden="true">
              {s.result === null ? '…' : s.failed ? '✗' : '✓'}
            </span>
            {s.label}
          </li>
        ))}
      </ul>
    </details>
  );
}
