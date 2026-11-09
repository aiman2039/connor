import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';

import { stepIndex } from '../commands/connorCommands.js';
import { ago, countLine, feedbackSubject, holdingComponent, inspectApi, mcpStateLabel, type ComponentSummary, type FeedbackSummary, type HooksView, type InspectView, type McpView } from '../commands/inspectCommands.js';
import { describeError } from '../ui/toasts.js';
import type { AgentThreadView } from '../api/types.js';

interface Props {
  view: InspectView;
  thread: AgentThreadView;
  busy: string;
  /** `/components`: start a new thread scoped to the folder. */
  onNewThread: (folder: string) => void;
  /** `/components`: show the component on the chart. */
  onOpenOnChart?: (folder: string) => void;
  /** Opens a file in the center editor at a line. */
  onOpenFile: (path: string, line: number) => void;
  onClose: () => void;
}

const TITLES: Record<InspectView['kind'], string> = {
  mcp: 'MCP servers',
  hooks: 'Hooks',
  components: 'Components',
  feedback: 'Feedback log',
};

/** `/mcp`, `/hooks`, `/components` and `/feedback` in the center pane. */
export function InspectCenterView({ view, thread, busy, onNewThread, onOpenOnChart, onOpenFile, onClose }: Props) {
  // Escape goes back to the chart, unless a menu is open or the user is typing.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (document.querySelector('.context-menu, .select-list, .popover-panel, .agent-dialog')) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT')) return;
      onClose();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onClose]);

  return (
    <div className="agent-center" data-inspect-view={view.kind}>
      <div className="agent-center-bar">
        <button className="icon ghost" title="Back to the chart (Esc)" aria-label="Close" onClick={onClose}>
          ✕
        </button>
        <strong>{TITLES[view.kind]}</strong>
        <span className="muted agent-center-thread" title={thread.id}>
          {thread.title || thread.goal || thread.id}
        </span>
      </div>
      <div className="agent-center-body">
        {view.kind === 'mcp' && <McpSection key={view.nonce} thread={thread} busy={busy} />}
        {view.kind === 'hooks' && <HooksSection key={view.nonce} thread={thread} />}
        {view.kind === 'components' && <ComponentsSection key={view.nonce} thread={thread} busy={busy} onNewThread={onNewThread} onOpenOnChart={onOpenOnChart} onOpenFile={onOpenFile} />}
        {view.kind === 'feedback' && <FeedbackSection key={view.nonce} />}
      </div>
    </div>
  );
}

/** Loads `load()` once; `reload` runs it again. */
function useLoad<T>(load: () => Promise<T>) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState('');
  const loader = useRef(load);
  loader.current = load;
  const reload = () =>
    loader
      .current()
      .then((d) => {
        setData(d);
        setError('');
      })
      .catch((e) => setError(describeError(e)));
  useEffect(() => {
    void reload();
    // Each view mounts with a new key (nonce), so one load per mount is enough.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return { data, error, reload };
}

function McpSection({ thread, busy }: { thread: AgentThreadView; busy: string }) {
  const { data, error, reload } = useLoad<McpView>(() => inspectApi.mcp(thread.id));
  const [restarting, setRestarting] = useState('');
  const [restartError, setRestartError] = useState('');

  async function restart(name: string) {
    setRestarting(name);
    setRestartError('');
    try {
      await inspectApi.restartMcp(thread.id, name);
      await reload();
    } catch (e) {
      setRestartError(describeError(e));
    } finally {
      setRestarting('');
    }
  }

  if (error) return <p className="agent-error">{error}</p>;
  if (!data) return <p className="muted">Loading…</p>;
  return (
    <section className="agent-center-section">
      <h2>MCP servers</h2>
      <p className="muted">
        From <code>.connor.jsonc</code> <code>mcp</code>, root → scope <code>{thread.scope}</code>. Servers start with the thread's first run in this server process; every tool call asks for approval.
      </p>
      {restartError && <p className="agent-error">{restartError}</p>}
      {data.servers.length === 0 ? (
        <p className="muted">No MCP servers for this thread.</p>
      ) : (
        <div className="inspect-list" aria-label="MCP servers">
          {data.servers.map((s) => (
            <div key={s.name} className="agent-request" data-mcp-server={s.name}>
              <div className="agent-request-head">
                <strong className="mono">{s.name}</strong>
                <span className="chip" data-mcp-state={s.state}>
                  {mcpStateLabel(s.state)}
                </span>
              </div>
              <span className="mono muted">{s.command.join(' ')}</span>
              {s.state === 'running' && s.tools.length > 0 ? (
                <span>tools: {s.tools.map((t) => `mcp__${s.name}__${t}`).join(', ')}</span>
              ) : (
                s.allowed && <span className="muted">allowed tools: {s.allowed.join(', ')}</span>
              )}
              {s.state === 'failed' && <pre className="inspect-pre">{s.error}</pre>}
              <div className="row">
                <span className="muted" />
                <button className="sm" disabled={!!busy || restarting !== ''} onClick={() => void restart(s.name)}>
                  {restarting === s.name ? 'Restarting…' : s.state === 'running' ? 'Restart' : 'Start'}
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
      {data.notes.map((n) => (
        <p key={n} className="muted">
          {n}
        </p>
      ))}
    </section>
  );
}

function HooksSection({ thread }: { thread: AgentThreadView }) {
  const { data, error } = useLoad<HooksView>(() => inspectApi.hooks(thread.id));
  if (error) return <p className="agent-error">{error}</p>;
  if (!data) return <p className="muted">Loading…</p>;
  const now = Date.now();
  return (
    <section className="agent-center-section">
      <h2>Hooks</h2>
      <p className="muted">
        From <code>.connor.jsonc</code> <code>hooks</code>, root first, down to scope <code>{thread.scope}</code>. “Last” is the last run in this server process.
      </p>
      {data.hooks.length === 0 ? (
        <p className="muted">No hooks for this thread.</p>
      ) : (
        <table className="agent-center-table">
          <thead>
            <tr>
              <td>Event</td>
              <td>Command</td>
              <td>From</td>
              <td>Last</td>
            </tr>
          </thead>
          <tbody>
            {data.hooks.map((h, i) => (
              <tr key={`${h.folder}-${h.event}-${i}`} data-hook-event={h.event}>
                <td className="mono">
                  {h.event}
                  {h.tools.length > 0 && <div className="muted">tools: {h.tools.join(', ')}</div>}
                </td>
                <td className="mono">{h.command.join(' ')}</td>
                <td className="mono">{h.folder === '.' ? 'repo root' : h.folder}</td>
                <td>
                  {h.last ? (
                    <>
                      <span className="chip">{h.last.result}</span> <span className="muted">{ago(h.last.atMs, now)}</span>
                      {h.last.text && <div className="muted">{h.last.text}</div>}
                    </>
                  ) : (
                    <span className="muted">has not run</span>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {data.notes.map((n) => (
        <p key={n} className="muted">
          {n}
        </p>
      ))}
    </section>
  );
}

function ComponentsSection({
  thread,
  busy,
  onNewThread,
  onOpenOnChart,
  onOpenFile,
}: {
  thread: AgentThreadView;
  busy: string;
  onNewThread: (folder: string) => void;
  onOpenOnChart?: (folder: string) => void;
  onOpenFile: (path: string, line: number) => void;
}) {
  const { data, error } = useLoad<ComponentSummary[]>(() => inspectApi.components());
  const list = data ?? [];
  const here = holdingComponent(
    list.map((c) => c.folder),
    thread.scope,
  );
  const [active, setActive] = useState<number | null>(null);
  const index = active ?? Math.max(0, list.findIndex((c) => c.folder === here));
  const ref = useRef<HTMLDivElement>(null);
  const filled = list.length > 0;
  useEffect(() => {
    if (filled) ref.current?.focus();
  }, [filled]);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    if (list.length === 0) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setActive(stepIndex(index, e.key === 'ArrowDown' ? 1 : -1, list.length));
    } else if (e.key === 'Enter' && !busy && list[index]) {
      e.preventDefault();
      onNewThread(list[index]!.folder);
    }
  };

  if (error) return <p className="agent-error">{error}</p>;
  if (!data) return <p className="muted">Loading…</p>;
  return (
    <section className="agent-center-section">
      <h2>Components</h2>
      <p className="muted">Every folder with a .connor.jsonc. Enter (or “New thread here”) starts a new thread scoped to the component.</p>
      {list.length === 0 ? (
        <p className="muted">No components.</p>
      ) : (
        <div className="inspect-list" role="listbox" aria-label="Components" tabIndex={0} ref={ref} onKeyDown={onKeyDown}>
          {list.map((c, i) => (
            <div key={c.folder} role="option" aria-selected={i === index} className={`agent-request${i === index ? ' active' : ''}`} onMouseEnter={() => setActive(i)} data-component={c.folder}>
              <div className="agent-request-head">
                <span className="chip mono">{c.folder === '.' ? 'repo root' : c.folder}</span>
                <strong>{c.title ?? '(no title)'}</strong>
                {c.folder === here && <span className="muted">(this thread's component)</span>}
              </div>
              {c.oneLiner && <div className="agent-request-details">{c.oneLiner}</div>}
              <div className="row">
                <span className="muted">
                  {c.fileFindings > 0 ? `${c.fileFindings} finding(s) in its .connor files` : c.specFile ? '' : 'no .connor.md'}
                </span>
                {c.specFile && (
                  <button className="sm" onClick={() => onOpenFile(c.specFile!, 1)}>
                    Spec
                  </button>
                )}
                {onOpenOnChart && (
                  <button className="sm" onClick={() => onOpenOnChart(c.folder)}>
                    Open on chart
                  </button>
                )}
                <button className="sm primary" disabled={!!busy} onClick={() => onNewThread(c.folder)}>
                  New thread here
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function FeedbackSection() {
  const { data, error } = useLoad<FeedbackSummary>(() => inspectApi.feedback());
  if (error) return <p className="agent-error">{error}</p>;
  if (!data) return <p className="muted">Loading…</p>;
  const now = Date.now();
  return (
    <section className="agent-center-section">
      <h2>Feedback log</h2>
      <p className="muted">
        {data.total} decision(s) in <code>.connor-state/feedback/decisions.jsonl</code> (local only)
        {data.skipped > 0 ? ` · ${data.skipped} unreadable line(s)` : ''}.
      </p>
      {data.total === 0 ? (
        <p className="muted">No decisions yet. Approving an inferred edge, answering a review item or a permission prompt adds one.</p>
      ) : (
        <>
          <h3>By source</h3>
          <table className="agent-center-table" aria-label="Counts">
            <tbody>
              {Object.entries(data.counts).map(([source, counts]) => (
                <tr key={source}>
                  <td className="mono">{source}</td>
                  <td>{countLine(counts)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <h3>Latest {data.records.length}</h3>
          <table className="agent-center-table" aria-label="Latest decisions">
            <tbody>
              {data.records.map((r, i) => (
                <tr key={`${r.at_ms}-${i}`}>
                  <td className="muted">{ago(r.at_ms, now)}</td>
                  <td className="mono">{r.source}</td>
                  <td>
                    <span className="chip">{r.decision}</span>
                  </td>
                  <td>
                    {feedbackSubject(r.subject)}
                    <div className="muted">
                      scope {r.scope}
                      {r.thread_id ? ` · thread ${r.thread_id}` : ''}
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}
    </section>
  );
}
