import { useCallback, useEffect, useState } from 'react';

import { alwaysLabel, clip, contextTabs, describeApproval, describeToolCall, diffLineClass, mergeCommand, requestOrigin, requestsLabel, ruleTokens, runNotes, threadTitle, threadTree, wrapChip } from './agentView.js';
import { api } from './api.js';
import { describeError } from './toasts.js';
import { Icon } from './Icon.js';
import { Select } from './Select.js';
import type { ContextTab } from './agentView.js';
import type { AgentDecision, AgentRunResponse, AgentThreadHeader, AgentThreadView, ChangeRequest, PromptPreview, WorktreeDiff } from './types.js';

export interface AgentScopeRequest {
  scope: string;
  goal: string;
  /** Changes on every request so the same scope can be opened twice. */
  nonce: number;
  /** Text added to the thread as context (e.g. what is selected on the chart). */
  context?: string;
  /** Ask whether to start a new thread or continue an existing one. */
  ask?: boolean;
}

/** localStorage key: this browser's main thread (one per person/browser). */
const MAIN_KEY = 'connor.mainThread';

function readMain(): string | null {
  try {
    return window.localStorage.getItem(MAIN_KEY);
  } catch {
    return null;
  }
}

function writeMain(id: string) {
  try {
    window.localStorage.setItem(MAIN_KEY, id);
  } catch {
    // Private mode or blocked storage: the main thread is just not remembered.
  }
}

interface ForkDraft {
  /** Transcript `fork_at`; undefined = after the last finished turn. */
  keep?: number;
  goal: string;
  scope: string;
  mode: 'full' | 'summary';
}

interface SelectionDraft {
  scope: string;
  goal: string;
  context: string;
  where: 'new' | 'continue';
  target: string;
}

interface Props {
  /** Set by "Agent here" on a node: start a new thread with this scope. */
  request: AgentScopeRequest | null;
  /** Server model label, shown so the user knows what runs. */
  modelLabel: string;
}

/** Native agent threads: scoped tool use with permission prompts. */
export function AgentPanel({ request, modelLabel }: Props) {
  const [threads, setThreads] = useState<AgentThreadHeader[]>([]);
  const [thread, setThread] = useState<AgentThreadView | null>(null);
  const [notes, setNotes] = useState<string[]>([]);
  const [input, setInput] = useState('');
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  const [summaryDraft, setSummaryDraft] = useState<string | null>(null);
  const [preview, setPreview] = useState<PromptPreview | null>(null);
  const [ctxTab, setCtxTab] = useState<ContextTab | null>(null);
  const previewOpen = ctxTab !== null;
  const [mainId, setMainId] = useState<string | null>(() => readMain());
  const [forkDraft, setForkDraft] = useState<ForkDraft | null>(null);
  const [selectionDraft, setSelectionDraft] = useState<SelectionDraft | null>(null);
  const [listed, setListed] = useState(false);
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  /** `confirm`: asked once; `dirty`: the server refused because of uncommitted changes. */
  const [removing, setRemoving] = useState<'idle' | 'confirm' | 'dirty'>('idle');
  /** Open change requests agents filed for other components. */
  const [requests, setRequests] = useState<ChangeRequest[]>([]);
  const [requestsOpen, setRequestsOpen] = useState(false);

  const refreshRequests = useCallback(async () => {
    try {
      setRequests(await api.requests('open'));
    } catch {
      // The count is a hint; a failed refresh keeps the last one.
    }
  }, []);

  // A different thread: close its diff and any pending remove confirmation.
  useEffect(() => {
    setDiff(null);
    setRemoving('idle');
    void refreshRequests();
  }, [thread?.id, refreshRequests]);

  async function acceptRequest(r: ChangeRequest) {
    setBusy('Opening request…');
    setError('');
    try {
      const { thread: opened } = await api.acceptRequest(r.id);
      setThread(opened);
      setNotes([`Opened change request “${clip(r.title, 80)}” as a thread scoped to ${r.component}. Its details go with your first message.`]);
      setRequestsOpen(false);
      await Promise.all([refreshList(), refreshRequests()]);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy('');
    }
  }

  async function dismissRequest(r: ChangeRequest) {
    setError('');
    try {
      await api.dismissRequest(r.id);
      await refreshRequests();
    } catch (e) {
      setError(describeError(e));
    }
  }

  async function toggleDiff() {
    if (!thread) return;
    if (diff) {
      setDiff(null);
      return;
    }
    setError('');
    try {
      setDiff(await api.agentDiff(thread.id));
    } catch (e) {
      setError(describeError(e));
    }
  }

  async function removeWorktree(force: boolean) {
    if (!thread) return;
    setError('');
    try {
      setThread(await api.removeAgentWorktree(thread.id, force));
      setRemoving('idle');
      setDiff(null);
    } catch (e) {
      const text = String(e);
      if (!force && text.includes('409')) setRemoving('dirty');
      else setError(describeError(e));
    }
  }

  // The preview drives the composer chips; refresh it (debounced) while the panel shows it.
  const threadId = thread?.id;
  useEffect(() => {
    if (!threadId) {
      setPreview(null);
      return;
    }
    const timer = window.setTimeout(
      () => {
        api
          .previewAgent(threadId, previewOpen ? input : '')
          .then(setPreview)
          .catch(() => setPreview(null));
      },
      previewOpen ? 300 : 0,
    );
    return () => window.clearTimeout(timer);
  }, [threadId, previewOpen, previewOpen ? input : '']);

  const refreshList = useCallback(async () => {
    try {
      setThreads(await api.agentThreads());
      setListed(true);
    } catch (e) {
      setError(describeError(e));
    }
  }, []);

  useEffect(() => {
    void refreshList();
  }, [refreshList]);

  // This browser's main thread: open it, or create it at the repo root the first time.
  useEffect(() => {
    if (!listed || thread || request) return;
    const known = mainId && threads.some((t) => t.id === mainId);
    if (known) {
      void open(mainId);
      return;
    }
    void (async () => {
      try {
        const created = await api.createAgentThread('.', 'Main');
        writeMain(created.id);
        setMainId(created.id);
        // The user may have opened or started a thread while this was in flight.
        setThread((current) => current ?? created);
        await refreshList();
      } catch (e) {
        setError(`Could not create the main thread: ${describeError(e)}`);
      }
    })();
    // Runs once the list is loaded; `open` is stable enough for this one-shot.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [listed]);

  useEffect(() => {
    if (!request) return;
    if (request.ask) {
      setSelectionDraft({
        scope: request.scope,
        goal: request.goal,
        context: request.context ?? '',
        where: 'new',
        target: thread?.id ?? mainId ?? '',
      });
      return;
    }
    void startThread(request.scope, request.goal, request.context);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request]);

  async function startThread(scope: string, goal: string, context?: string) {
    setBusy('Creating thread…');
    setError('');
    try {
      let created = await api.createAgentThread(scope, goal);
      if (context?.trim()) created = await api.addAgentContext(created.id, context);
      setThread(created);
      setNotes(context?.trim() ? ['The selection is added to your next message.'] : []);
      await refreshList();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy('');
    }
  }

  async function continueWith(id: string, context: string) {
    setError('');
    try {
      setThread(await api.addAgentContext(id, context));
      setNotes(['The selection is added to your next message.']);
    } catch (e) {
      setError(describeError(e));
    }
  }

  async function fork(draft: ForkDraft) {
    if (!thread) return;
    setBusy(draft.mode === 'summary' ? 'Forking and summarizing…' : 'Forking…');
    setError('');
    try {
      const forked = await api.forkAgent(thread.id, {
        keep: draft.keep,
        goal: draft.goal.trim() || undefined,
        scope: draft.scope.trim() || undefined,
        mode: draft.mode,
      });
      setThread(forked);
      setNotes([`Forked from ${threadTitle(thread)}`]);
      setForkDraft(null);
      await refreshList();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy('');
    }
  }

  async function open(id: string) {
    setError('');
    try {
      setThread(await api.agentThread(id));
      setNotes([]);
    } catch (e) {
      setError(describeError(e));
    }
  }

  async function run(label: string, call: () => Promise<AgentRunResponse>) {
    setBusy(label);
    setError('');
    try {
      const response = await call();
      setThread(response.thread);
      setNotes(runNotes(response));
    } catch (e) {
      setError(describeError(e));
      if (thread) {
        // The server saves the thread even when the model call fails; show what it kept.
        void open(thread.id);
      }
    } finally {
      setBusy('');
      // The run may have filed change requests.
      void refreshRequests();
    }
  }

  function send() {
    const text = input.trim();
    if (!thread || !text) return;
    setInput('');
    void run('Agent working…', () => api.sendAgentMessage(thread.id, text));
  }

  function decide(decision: AgentDecision) {
    if (!thread) return;
    void run('Continuing…', () => api.decideAgent(thread.id, decision));
  }

  return (
    <div className="agent-panel">
      <div className="agent-head">
        <Select
          value={thread?.id ?? ''}
          aria-label="Agent thread"
          placeholder={threads.length ? 'Open a thread…' : 'No agent threads yet'}
          options={threadTree(threads, mainId).map(({ thread: t, depth }) => ({
            value: t.id,
            // The open thread has its transcript, so it can fall back to the first user message.
            label: `${'\u2003'.repeat(depth)}${depth ? '└ ' : ''}${t.id === mainId ? 'Main · you' : threadTitle(t.id === thread?.id ? thread : t)}`,
            hint: `${t.id} · ${t.model}`,
          }))}
          onChange={(id) => void open(id)}
        />
        <button
          className="icon ghost"
          disabled={!thread || !!busy || !!thread.pending}
          title="Fork this thread after its last finished reply"
          aria-label="Fork thread"
          onClick={() => thread && setForkDraft({ goal: '', scope: thread.scope, mode: 'full' })}
        >
          <Icon name="fork" />
        </button>
        <button
          className="icon ghost"
          disabled={!!busy}
          title="New thread at the repo root"
          aria-label="New thread"
          onClick={() => void startThread('.', '')}
        >
          <Icon name="plus" />
        </button>
        <div className="agent-menu-wrap">
          <button
            className="icon ghost"
            disabled={!thread}
            aria-label="Thread actions"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen((o) => !o)}
          >
            <Icon name="more" />
          </button>
          {menuOpen && thread && (
            <div className="agent-menu" role="menu" onMouseLeave={() => setMenuOpen(false)}>
              <button
                role="menuitem"
                disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
                title="Summarize older turns now (also happens automatically above 150k tokens)"
                onClick={() => {
                  setMenuOpen(false);
                  void run('Compacting…', () => api.compactAgent(thread.id));
                }}
              >
                Compact history
              </button>
              <button
                role="menuitem"
                disabled={!!busy}
                title="Start a fresh thread with the same scope, goal and summary"
                onClick={() => {
                  setMenuOpen(false);
                  void api
                    .handoffAgent(thread.id)
                    .then(async (fresh) => {
                      setThread(fresh);
                      setNotes([`Handed off from ${thread.id}`]);
                      await refreshList();
                    })
                    .catch((e) => setError(describeError(e)));
                }}
              >
                Hand off to a fresh thread
              </button>
            </div>
          )}
        </div>
      </div>

      {!thread && (
        <div className="empty-state">
          <h3>No agent thread</h3>
          <p>Select a node and click “Agent here” in the Inspector to start one scoped to it.</p>
        </div>
      )}

      {thread && (
        <>
          <div className="agent-meta" title={`Server model: ${modelLabel || "checking…"} (CONNOR_PROVIDER / CONNOR_MODEL)`}>
            <span className="agent-model-chip" title={`Provider ${thread.provider}, model ${thread.model}`}>
              {thread.provider} · {thread.model}
            </span>
            <span className="mono">{thread.scope === '.' ? 'repo root' : thread.scope}</span>
            <span>·</span>
            <span>{Math.round(thread.contextTokens / 1000)}k tokens</span>
            {requestsLabel(requests) && (
              <button
                className={`sm${requestsOpen ? ' on' : ''}`}
                title="Changes agents asked for in other components"
                aria-expanded={requestsOpen}
                onClick={() => setRequestsOpen((o) => !o)}
              >
                {requestsLabel(requests)}
              </button>
            )}
          </div>

          {thread.worktree && (
            <div className="agent-worktree">
              <span className="chip mono" title={`Worktree ${thread.worktree.path}, from ${thread.worktree.base.slice(0, 10)}`}>
                {thread.worktree.branch}
              </span>
              {thread.worktree.exists ? (
                <>
                  <button className={`sm${diff ? ' on' : ''}`} onClick={() => void toggleDiff()}>
                    Diff
                  </button>
                  <button
                    className="sm"
                    title="Copy `git merge <branch>`. Connor never merges; run it in your main checkout"
                    onClick={() => {
                      const cmd = mergeCommand(thread.worktree!.branch);
                      void navigator.clipboard?.writeText(cmd).catch(() => {});
                      setNotes([`Copied: ${cmd}`]);
                    }}
                  >
                    Copy merge
                  </button>
                  {removing === 'idle' && (
                    <button className="sm" disabled={!!busy} title="Delete the worktree folder; the branch is kept" onClick={() => setRemoving('confirm')}>
                      Remove
                    </button>
                  )}
                  {removing === 'confirm' && (
                    <>
                      <span className="muted">Delete the folder? The branch is kept.</span>
                      <button className="sm danger" onClick={() => void removeWorktree(false)}>
                        Remove
                      </button>
                      <button className="sm" onClick={() => setRemoving('idle')}>Cancel</button>
                    </>
                  )}
                  {removing === 'dirty' && (
                    <>
                      <span className="muted">It has uncommitted changes.</span>
                      <button className="sm danger" onClick={() => void removeWorktree(true)}>
                        Discard and remove
                      </button>
                      <button className="sm" onClick={() => setRemoving('idle')}>Keep</button>
                    </>
                  )}
                </>
              ) : (
                <span className="muted">folder removed · the next run restores it from the branch</span>
              )}
            </div>
          )}

          <div className="agent-scroll">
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



          <div className="chat-log agent-log">
            {thread.transcript.map((entry, i) => {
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
                            onClick={() => setForkDraft({ keep: entry.fork_at, goal: '', scope: thread.scope, mode: 'full' })}
                          >
                            ⑂ Fork from here
                          </button>
                        )}
                      </span>
                      <span className="agent-text">{entry.text}</span>
                    </div>
                  );
                case 'tool_call':
                  return (
                    <div key={i} className="agent-tool mono">
                      → {describeToolCall(entry)}
                    </div>
                  );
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
          </div>

          {notes.map((note, i) => (
            <div key={i} className="agent-note">
              {note}
            </div>
          ))}

          {thread.pending && (
            <div className="card approval-banner">
              <h3>Permission needed</h3>
              <p>{describeApproval(thread.pending)}</p>
              <div className="row">
                <button className="primary" disabled={!!busy} onClick={() => decide('allow_once')}>
                  Allow once
                </button>
                <button disabled={!!busy} onClick={() => decide('allow_always')}>
                  {alwaysLabel(thread.pending)}
                </button>
                <button className="danger" disabled={!!busy} onClick={() => decide('deny')}>
                  Deny
                </button>
              </div>
            </div>
          )}

          </div>

          <div className="agent-composer">
          <div className="agent-ctx-tabs" role="tablist" aria-label="Context">
            {contextTabs(preview, {
              messages: thread.transcript.filter((e) => e.kind === 'user' || e.kind === 'assistant').length,
              contextTokens: thread.contextTokens,
              summary: thread.summary,
            }).map((t) => (
              <button
                key={t.id}
                role="tab"
                aria-selected={ctxTab === t.id}
                className={`sm ghost${ctxTab === t.id ? ' on' : ''}${t.id === 'wraps' && preview && wrapChip(preview) ? ' warn' : ''}`}
                title={t.title}
                onClick={() => setCtxTab((cur) => (cur === t.id ? null : t.id))}
              >
                {t.label}
              </button>
            ))}
          </div>
          {ctxTab && (
            <div className="agent-preview" role="tabpanel">
              {!preview && ctxTab !== 'history' && <div className="muted">Loading…</div>}
              {preview && ctxTab === 'message' && (
                <>
                  <div className="agent-preview-label">Message as sent (prefix + your text + suffix)</div>
                  <pre>{preview.userMessage || '(type a message to see it wrapped)'}</pre>
                  {preview.promptHooks.length > 0 && (
                    <div className="muted">Prompt hooks run on send and may add context or block: {preview.promptHooks.join(', ')}</div>
                  )}
                </>
              )}
              {preview && ctxTab === 'system' && (
                <>
                  <div className="agent-preview-label">System prompt · ~{preview.totalTokens} tokens</div>
                  <ul>
                    {preview.items.map((i) => (
                      <li key={i.source}>
                        {i.source} <span className="muted">~{i.tokens}</span>
                      </li>
                    ))}
                  </ul>
                  <details>
                    <summary>Full text</summary>
                    <pre>{preview.system}</pre>
                  </details>
                </>
              )}
              {preview && ctxTab === 'wraps' && (
                <>
                  {preview.wraps.length === 0 && (
                    <div className="muted">No prefix or suffix. Add a <code>prompt</code> block to a .connor.jsonc on this scope's path.</div>
                  )}
                  {preview.wraps.map((w) => (
                    <div key={w.folder} className="agent-wrap">
                      <div className="agent-preview-label">
                        {w.folder === '.' ? 'repo root' : w.folder}/.connor.jsonc
                      </div>
                      {(
                        [
                          ['systemPrefix', 'System prefix'],
                          ['systemSuffix', 'System suffix'],
                          ['userPrefix', 'Message prefix'],
                          ['userSuffix', 'Message suffix'],
                        ] as const
                      )
                        .filter(([k]) => (w.prompt[k] ?? '').trim())
                        .map(([k, label]) => (
                          <div key={k}>
                            <span className="muted">{label}</span>
                            <pre>{w.prompt[k]}</pre>
                          </div>
                        ))}
                    </div>
                  ))}
                </>
              )}
              {preview && ctxTab === 'rules' && (
                <>
                  <div className="agent-preview-label">Re-sent on every model call · ~{ruleTokens(preview)} tokens</div>
                  <ul>
                    {preview.items
                      .filter((i) => i.rule)
                      .map((i) => (
                        <li key={i.source}>
                          {i.source} <span className="muted">~{i.tokens}</span>
                        </li>
                      ))}
                  </ul>
                </>
              )}
              {ctxTab === 'history' && (
                <>
                  <div className="agent-preview-label">
                    {thread.transcript.length} entries · last call ~{Math.round(thread.contextTokens / 1000)}k tokens
                  </div>
                  <div className="row">
                    <button
                      className="sm"
                      disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
                      title="Summarize older turns now (also happens automatically above 150k tokens)"
                      onClick={() => void run('Compacting…', () => api.compactAgent(thread.id))}
                    >
                      Compact now
                    </button>
                  </div>
                  {!thread.summary && summaryDraft === null && <div className="muted">No summary yet. Compacting writes one.</div>}
          {(thread.summary || summaryDraft !== null) && (
            <details className="agent-summary" open>
              <summary>Summary of earlier turns</summary>
              {summaryDraft === null ? (
                <>
                  <pre>{thread.summary}</pre>
                  <button onClick={() => setSummaryDraft(thread.summary ?? '')}>Edit</button>
                </>
              ) : (
                <>
                  <textarea value={summaryDraft} onChange={(e) => setSummaryDraft(e.target.value)} />
                  <div className="row">
                    <button
                      className="primary"
                      onClick={() =>
                        void api
                          .setAgentSummary(thread.id, summaryDraft)
                          .then((t) => {
                            setThread(t);
                            setSummaryDraft(null);
                          })
                          .catch((e) => setError(describeError(e)))
                      }
                    >
                      Save summary
                    </button>
                    <button onClick={() => setSummaryDraft(null)}>Cancel</button>
                  </div>
                </>
              )}
            </details>
          )}
                </>
              )}
            </div>
          )}
          <div className="agent-input">
            <textarea
              value={input}
              rows={2}
              placeholder={thread.pending ? 'Answer the permission request first' : 'Ask the agent…'}
              disabled={!!busy || !!thread.pending}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) send();
              }}
            />
            <div className="agent-input-bar">
              <span className="muted">⌘↵ to send</span>
              <button className="sm primary" disabled={!!busy || !!thread.pending || !input.trim()} onClick={send}>
                {busy || 'Send'}
              </button>
            </div>
          </div>
          {error && <div className="agent-error">{error}</div>}
          </div>
        </>
      )}

      {forkDraft && thread && (
        <div className="agent-dialog-bg" onClick={() => setForkDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Fork thread" onClick={(e) => e.stopPropagation()}>
            <h3>{forkDraft.keep === undefined ? 'Fork this thread' : 'Fork from this reply'}</h3>
            <label className="field">
              <span>Goal</span>
              <input
                value={forkDraft.goal}
                placeholder={thread.goal || 'Same goal'}
                onChange={(e) => setForkDraft({ ...forkDraft, goal: e.target.value })}
              />
            </label>
            <label className="field">
              <span>Scope</span>
              <input value={forkDraft.scope} onChange={(e) => setForkDraft({ ...forkDraft, scope: e.target.value })} />
            </label>
            <div className="field" role="radiogroup" aria-label="Start from">
              <span>Start from</span>
              {(
                [
                  ['full', 'Full history', 'Every message up to this point. Exact, costs more per turn.'],
                  ['summary', 'Summary', 'The copy is compacted into a summary you can edit. Cheaper; uses the model once.'],
                ] as const
              ).map(([mode, label, hint]) => (
                <button
                  key={mode}
                  role="radio"
                  aria-checked={forkDraft.mode === mode}
                  className={`choice${forkDraft.mode === mode ? ' on' : ''}`}
                  onClick={() => setForkDraft({ ...forkDraft, mode })}
                >
                  <strong>{label}</strong>
                  <small>{hint}</small>
                </button>
              ))}
            </div>
            <div className="row">
              <button onClick={() => setForkDraft(null)}>Cancel</button>
              <button className="primary" disabled={!!busy} onClick={() => void fork(forkDraft)}>
                {busy || 'Fork'}
              </button>
            </div>
          </div>
        </div>
      )}

      {selectionDraft && (
        <div className="agent-dialog-bg" onClick={() => setSelectionDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Agent with this selection" onClick={(e) => e.stopPropagation()}>
            <h3>Agent with this selection</h3>
            <pre className="agent-selection">{selectionDraft.context}</pre>
            <div className="field" role="radiogroup" aria-label="Where">
              <span>Where</span>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'new'}
                className={`choice${selectionDraft.where === 'new' ? ' on' : ''}`}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'new' })}
              >
                <strong>New thread</strong>
                <small>Scope {selectionDraft.scope}. The selection goes with your first message.</small>
              </button>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'continue'}
                className={`choice${selectionDraft.where === 'continue' ? ' on' : ''}`}
                disabled={threads.length === 0}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'continue' })}
              >
                <strong>Continue a thread</strong>
                <small>Adds the selection to that thread's next message.</small>
              </button>
            </div>
            {selectionDraft.where === 'continue' && (
              <label className="field">
                <span>Thread</span>
                <Select
                  value={selectionDraft.target}
                  aria-label="Thread to continue"
                  placeholder="Pick a thread…"
                  options={threadTree(threads, mainId).map(({ thread: t, depth }) => ({
                    value: t.id,
                    label: `${'\u2003'.repeat(depth)}${t.id === mainId ? 'Main · you' : threadTitle(t)}`,
                  }))}
                  onChange={(target) => setSelectionDraft({ ...selectionDraft, target })}
                />
              </label>
            )}
            <div className="row">
              <button onClick={() => setSelectionDraft(null)}>Cancel</button>
              <button
                className="primary"
                disabled={!!busy || (selectionDraft.where === 'continue' && !selectionDraft.target)}
                onClick={() => {
                  const d = selectionDraft;
                  setSelectionDraft(null);
                  if (d.where === 'new') void startThread(d.scope, d.goal, d.context);
                  else void continueWith(d.target, d.context);
                }}
              >
                Start
              </button>
            </div>
          </div>
        </div>
      )}

      {error && !thread && <div className="agent-error">{error}</div>}
    </div>
  );
}
