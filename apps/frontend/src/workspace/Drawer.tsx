import { House } from 'lucide-react';
import { useState, type CSSProperties, type ReactNode } from 'react';
import type { AttentionReport, AgentThreadHeader } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { threadTitle } from '../agent/agentView.js';
import { AttentionList } from '../attention/AttentionList.js';
import { hueOf } from '../ui/hue.js';
import { Icon } from '../ui/Icon.js';
import { Resizer } from '../ui/Resizer.js';

export type DrawerTab = 'files' | 'open' | 'threads';

interface Props {
  open: boolean;
  setOpen: (open: boolean) => void;
  tab: DrawerTab;
  setTab: (tab: DrawerTab) => void;
  resize: { width: number; onResize: (w: number) => void; onCommit: () => void; onReset: () => void };
  /** The Files tab: the file tree. */
  files: ReactNode;
  /** The Open tab: the files open in the editor, and how many. */
  openFiles: ReactNode;
  openCount: number;
  threads: AgentThreadHeader[];
  activeThreadId: string | undefined;
  queueCounts: Record<string, number>;
  /** The state prefix of a thread row (blocked, error, …). */
  statusOf: (t: AgentThreadHeader) => string;
  onPickThread: (id: string) => void;
  onRefreshThreads: () => void;
  injectedFiles: string[];
  compiledPrompt: string;
  /** `GET /api/agent/attention`, kept current by its SSE; null before it loads. */
  attention: AttentionReport | null;
  nowMs: number;
  /** The Fleet / Needs-You board (center pane), opened from the Attention header. */
  onFleet: () => void;
  /** Deletes a thread (its worktree folder too; the branch stays). `dirty`: the worktree has
   * uncommitted changes and `force` was off. */
  onDeleteThread: (id: string, force: boolean) => Promise<'done' | 'dirty'>;
  /** Component folder → hue: a thread row takes the hue of the component that holds its scope. */
  hues: ReadonlyMap<string, string>;
}

/** The left rail: the Attention list (its header opens Fleet), the Threads / Files
 * toggle, and the open list. */
export function Drawer(p: Props) {
  const { open, setOpen, tab, setTab, resize, files, threads, activeThreadId, queueCounts, statusOf, onPickThread, onRefreshThreads, injectedFiles, compiledPrompt, hues } = p;
  // The row that asks to confirm a delete; `dirty` once the server refused for local changes.
  const [confirm, setConfirm] = useState<{ id: string; dirty: boolean } | null>(null);
  const remove = async (id: string, force: boolean) => {
    const result = await p.onDeleteThread(id, force);
    setConfirm(result === 'dirty' ? { id, dirty: true } : null);
  };
  const show = (id: DrawerTab) => {
    setTab(id);
    if (id === 'threads') onRefreshThreads();
  };
  return (
    <aside className={`drawer${open ? ' open' : ''}`}>
      {open && <Resizer side="left" label="Resize the left panel" {...resize} />}
      <AttentionList report={p.attention} nowMs={p.nowMs} activeId={activeThreadId} onPick={onPickThread} onFleet={p.onFleet} />

      <div className="rail-toggle" role="tablist" aria-label="Rail list">
        <button role="tab" aria-selected={tab === 'threads'} className={tab === 'threads' ? 'active' : ''} onClick={() => show('threads')}>
          Threads <span className="rail-toggle-count">{threads.length}</span>
        </button>
        <button role="tab" aria-selected={tab === 'files'} className={tab === 'files' ? 'active' : ''} onClick={() => show('files')}>
          Files
        </button>
        <button role="tab" aria-selected={tab === 'open'} className={tab === 'open' ? 'active' : ''} onClick={() => show('open')} title="The files open in the editor">
          Open <span className="rail-toggle-count">{p.openCount}</span>
        </button>
        <button className="icon ghost rail-close" onClick={() => setOpen(false)} aria-label="Close the left panel" title="Close the left panel">
          ×
        </button>
      </div>

      <div className={`drawer-body${tab === 'files' ? ' flush' : ''}`}>
        {tab === 'files' && files}
        {tab === 'open' && p.openFiles}

        {tab === 'threads' && (
          <>
            <div className="stack">
              {threads.map((t) =>
                confirm?.id === t.id ? (
                  <div key={t.id} className="thread-confirm" role="alertdialog" aria-label="Delete thread">
                    <span className="thread-title">{t.title || t.goal || t.preview || t.id}</span>
                    <span className="thread-meta">
                      {confirm.dirty ? 'Its worktree has uncommitted changes. Discard them?' : t.worktree ? 'Delete the thread and its worktree folder? The branch stays.' : 'Delete the thread?'}
                    </span>
                    <span className="thread-confirm-actions">
                      <button className="sm danger" onClick={() => void remove(t.id, confirm.dirty)}>
                        {confirm.dirty ? 'Discard and delete' : 'Delete'}
                      </button>
                      <button className="sm" onClick={() => setConfirm(null)}>
                        Cancel
                      </button>
                    </span>
                  </div>
                ) : (
                  <div key={t.id} className="thread-row">
                    <button
                      className={`thread-item${t.id === activeThreadId ? ' active' : ''}`}
                      title={t.id}
                      style={threadHue(t, hues)}
                      onClick={() => onPickThread(t.id)}
                    >
                      <ThreadAvatar title={threadTitle(t)} />
                      <span className="thread-text">
                        <span className="thread-title">{threadTitle(t)}</span>
                        <span className="thread-meta">
                          {statusOf(t)}
                          <span className="thread-scope">{displayScope(t.scope ?? '.')}</span> · {queueCounts[t.id] ?? 0} items
                          {t.worktree && ` · ${t.worktree.branch}`}
                        </span>
                      </span>
                    </button>
                    <button className="icon ghost thread-delete" aria-label="Delete thread" title="Delete thread" onClick={() => setConfirm({ id: t.id, dirty: false })}>
                      <Icon name="trash" size={13} />
                    </button>
                  </div>
                ),
              )}
              {threads.length === 0 && (
                <p className="empty">No threads yet. Start one with New thread, or select a folder or file and open a review queue.</p>
              )}
            </div>

            <section className="drawer-section">
              <h3>Injected system prompt</h3>
              <p className="note">Rebuilt every turn, never stored in chat history</p>
              <div className="chips">
                {injectedFiles.map((f) => (
                  <span key={f} className="pill on">
                    {f}
                  </span>
                ))}
                {injectedFiles.length === 0 && <span className="note">No AGENTS.md in chain</span>}
              </div>
              <details className="disclosure">
                <summary>Preview prompt</summary>
                <pre>{compiledPrompt}</pre>
              </details>
            </section>
          </>
        )}
      </div>
    </aside>
  );
}

/** The `--hue` of a thread row: its scope's component; none at the repo root. */
function threadHue(t: AgentThreadHeader, hues: ReadonlyMap<string, string>): CSSProperties | undefined {
  const hue = hueOf(t.scope ?? '.', hues);
  return hue ? ({ '--hue': hue } as CSSProperties) : undefined;
}

/** A thread's tile: a home mark for a main thread, else the first letter of its name. */
function ThreadAvatar({ title }: { title: string }) {
  const letter = title.match(/[\p{L}\p{N}]/u)?.[0]?.toUpperCase() ?? '·';
  return (
    <span className="thread-avatar" aria-hidden="true">
      {title === 'Main' ? <House size={13} /> : letter}
    </span>
  );
}
