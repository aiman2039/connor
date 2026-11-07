import { useCallback, useEffect, useState } from 'react';

import { alwaysLabel, describeApproval, describeToolCall, ruleTokens, runNotes, threadTitle, wrapChip } from './agentView.js';
import { api } from './api.js';
import { Select } from './Select.js';
import type { AgentDecision, AgentRunResponse, AgentThreadHeader, AgentThreadView, PromptPreview } from './types.js';

export interface AgentScopeRequest {
  scope: string;
  goal: string;
  /** Changes on every request so the same scope can be opened twice. */
  nonce: number;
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
  const [previewOpen, setPreviewOpen] = useState(false);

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
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    void refreshList();
  }, [refreshList]);

  useEffect(() => {
    if (!request) return;
    void (async () => {
      setBusy('Creating thread…');
      setError('');
      try {
        const created = await api.createAgentThread(request.scope, request.goal);
        setThread(created);
        setNotes([]);
        await refreshList();
      } catch (e) {
        setError(String(e));
      } finally {
        setBusy('');
      }
    })();
  }, [request, refreshList]);

  async function open(id: string) {
    setError('');
    try {
      setThread(await api.agentThread(id));
      setNotes([]);
    } catch (e) {
      setError(String(e));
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
      setError(String(e));
      if (thread) {
        // The server saves the thread even when the model call fails; show what it kept.
        void open(thread.id);
      }
    } finally {
      setBusy('');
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
          options={threads.map((t) => ({
            value: t.id,
            // The open thread has its transcript, so it can fall back to the first user message.
            label: threadTitle(t.id === thread?.id ? thread : t),
            hint: `${t.id} · ${t.model}`,
          }))}
          onChange={(id) => void open(id)}
        />
        <span className="mono" title="Set with CONNOR_PROVIDER / CONNOR_MODEL">
          {modelLabel || 'model: checking…'}
        </span>
      </div>

      {!thread && (
        <div className="empty-state">
          <h3>No agent thread</h3>
          <p>Select a node and click “Agent here” in the Inspector to start one scoped to it.</p>
        </div>
      )}

      {thread && (
        <>
          <div className="chat-head">
            <h3>{thread.goal || 'Agent thread'}</h3>
            <span className="mono">
              scope {thread.scope} · {thread.model} · {Math.round(thread.contextTokens / 1000)}k tokens
            </span>
          </div>

          <div className="row">
            <button
              disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
              title="Summarize older turns now (also happens automatically above 150k tokens)"
              onClick={() => void run('Compacting…', () => api.compactAgent(thread.id))}
            >
              Compact
            </button>
            <button
              disabled={!!busy}
              title="Start a fresh thread with the same scope, goal and summary"
              onClick={() =>
                void api
                  .handoffAgent(thread.id)
                  .then(async (fresh) => {
                    setThread(fresh);
                    setNotes([`Handed off from ${thread.id}`]);
                    await refreshList();
                  })
                  .catch((e) => setError(String(e)))
              }
            >
              Handoff
            </button>
          </div>

          {(thread.summary || summaryDraft !== null) && (
            <details className="agent-summary" open={summaryDraft !== null}>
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
                          .catch((e) => setError(String(e)))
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

          <div className="chat-log agent-log">
            {thread.transcript.map((entry, i) => {
              switch (entry.kind) {
                case 'user':
                case 'assistant':
                  return (
                    <div key={i} className={`chat-msg ${entry.kind}`}>
                      <span className="chat-role">{entry.kind}</span>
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

          {preview && (
            <div className="agent-chips">
              {wrapChip(preview) && (
                <span className="chip warn" title={preview.wraps.map((w) => w.folder).join(', ')}>
                  {wrapChip(preview)}
                </span>
              )}
              <span className="chip" title="Rules re-sent on every model call">
                rules ~{ruleTokens(preview)} tokens
              </span>
              {preview.promptHooks.length > 0 && (
                <span className="chip" title={preview.promptHooks.join('\n')}>
                  {preview.promptHooks.length} prompt hook(s)
                </span>
              )}
            </div>
          )}
          {previewOpen && preview && (
            <div className="agent-preview" aria-label="What will be sent">
              <div className="agent-preview-label">Message as sent</div>
              <pre>{preview.userMessage || '(empty)'}</pre>
              {preview.wraps.length > 0 && (
                <>
                  <div className="agent-preview-label">Prompt wraps</div>
                  <ul>
                    {preview.wraps.map((w) => (
                      <li key={w.folder}>
                        <code>{w.folder}</code>{' '}
                        {(['systemPrefix', 'systemSuffix', 'userPrefix', 'userSuffix'] as const)
                          .filter((k) => (w.prompt[k] ?? '').trim())
                          .join(', ')}
                      </li>
                    ))}
                  </ul>
                </>
              )}
              <div className="agent-preview-label">System prompt · ~{preview.totalTokens} tokens</div>
              <ul>
                {preview.items.map((i) => (
                  <li key={i.source}>
                    {i.source} <span className="muted">~{i.tokens}</span>
                  </li>
                ))}
              </ul>
              <details>
                <summary>Full system prompt</summary>
                <pre>{preview.system}</pre>
              </details>
              {preview.promptHooks.length > 0 && (
                <div className="muted">Prompt hooks run on send and may add context or block: {preview.promptHooks.join(', ')}</div>
              )}
            </div>
          )}
          <div className="agent-input">
            <textarea
              value={input}
              placeholder={thread.pending ? 'Answer the permission request first' : 'Ask the agent…'}
              disabled={!!busy || !!thread.pending}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) send();
              }}
            />
            <button
              className={previewOpen ? 'on' : ''}
              title="Show exactly what will be sent: prompt wraps, rules and the system prompt"
              onClick={() => setPreviewOpen((open) => !open)}
            >
              Preview
            </button>
            <button className="primary" disabled={!!busy || !!thread.pending || !input.trim()} onClick={send}>
              {busy || 'Send'}
            </button>
          </div>
        </>
      )}

      {error && <div className="agent-error">{error}</div>}
    </div>
  );
}
