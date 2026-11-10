import type { ReactNode } from 'react';
import type { AgentThreadHeader } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { Resizer } from '../ui/Resizer.js';

export type DrawerTab = 'files' | 'threads';

interface Props {
  open: boolean;
  setOpen: (open: boolean) => void;
  tab: DrawerTab;
  setTab: (tab: DrawerTab) => void;
  resize: { width: number; onResize: (w: number) => void; onCommit: () => void; onReset: () => void };
  /** The Files tab: the file tree. */
  files: ReactNode;
  threads: AgentThreadHeader[];
  activeThreadId: string | undefined;
  queueCounts: Record<string, number>;
  /** The state prefix of a thread row (blocked, error, …). */
  statusOf: (t: AgentThreadHeader) => string;
  onPickThread: (id: string) => void;
  onRefreshThreads: () => void;
  injectedFiles: string[];
  compiledPrompt: string;
}

/** The left drawer: the file tree, or the threads with their queues and the injected prompt. */
export function Drawer({ open, setOpen, tab, setTab, resize, files, threads, activeThreadId, queueCounts, statusOf, onPickThread, onRefreshThreads, injectedFiles, compiledPrompt }: Props) {
  return (
    <aside className={`drawer${open ? ' open' : ''}`}>
      {open && <Resizer side="left" label="Resize the left panel" {...resize} />}
      <div className="drawer-head">
        <div className="drawer-tabs">
          <button className={tab === 'files' ? 'active' : ''} onClick={() => setTab('files')}>
            Files
          </button>
          <button
            className={tab === 'threads' ? 'active' : ''}
            onClick={() => {
              setTab('threads');
              onRefreshThreads();
            }}
          >
            Threads
            <span className="tab-count">{threads.length}</span>
          </button>
        </div>
        <button className="icon ghost" onClick={() => setOpen(false)} aria-label="Close">
          ×
        </button>
      </div>

      <div className={`drawer-body${tab === 'files' ? ' flush' : ''}`}>
        {tab === 'files' && files}

        {tab === 'threads' && (
          <>
            <div className="stack">
              {threads.map((t) => (
                <button
                  key={t.id}
                  className={`thread-item${t.id === activeThreadId ? ' active' : ''}`}
                  onClick={() => {
                    onPickThread(t.id);
                    setOpen(false);
                  }}
                >
                  <span className="thread-title">{t.title || t.goal || t.preview || t.id}</span>
                  <span className="thread-meta">
                    {statusOf(t)}
                    {displayScope(t.scope ?? '.')} · {queueCounts[t.id] ?? 0} items
                  </span>
                </button>
              ))}
              {threads.length === 0 && (
                <p className="empty">
                  No threads yet. Select a folder or file and open a review queue, or start one in the Agent tab.
                </p>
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
