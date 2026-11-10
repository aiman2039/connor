import type { ReactNode } from 'react';
import type { AttentionReport, AgentThreadHeader } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { AttentionList } from '../attention/AttentionList.js';
import { threadTitle } from '../agent/agentView.js';
import { Icon } from '../ui/Icon.js';
import { Resizer } from '../ui/Resizer.js';

export type DrawerTab = 'files' | 'threads' | 'worktrees';

/** The app pages the rail links to (the same ids as the top bar's tabs). */
export type RailPage = 'workspace' | 'providers' | 'usage' | 'settings';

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
  /** `GET /api/agent/attention`, kept current by its SSE; null before it loads. */
  attention: AttentionReport | null;
  nowMs: number;
  /** `New thread` (⌘N): the new-thread dialog in the Agent tab. */
  onNewThread: () => void;
  /** The Fleet / Needs-You board (center pane); `fleetOpen` marks it in the nav. */
  onFleet: () => void;
  fleetOpen: boolean;
  /** The pages of the app (Chart is the workspace). */
  onPage: (page: RailPage) => void;
}

const PAGES: { page: RailPage; label: string }[] = [
  { page: 'providers', label: 'Providers' },
  { page: 'usage', label: 'Usage' },
  { page: 'settings', label: 'Settings' },
];

/** The threads that work in their own git worktree. */
export function worktreeThreads(threads: readonly AgentThreadHeader[]): AgentThreadHeader[] {
  return threads.filter((t) => t.worktree);
}

/** The left rail: New thread, the nav (Threads, Chart, Worktrees, Files and the pages),
 * the Attention list, and the open list (threads, worktrees or the file tree). */
export function Drawer(p: Props) {
  const { open, setOpen, tab, setTab, resize, files, threads, activeThreadId, queueCounts, statusOf, onPickThread, onRefreshThreads, injectedFiles, compiledPrompt } = p;
  const worktrees = worktreeThreads(threads);
  const view = (id: DrawerTab, label: string, count?: number) => (
    <button
      className={`rail-item${tab === id ? ' active' : ''}`}
      aria-current={tab === id ? 'page' : undefined}
      onClick={() => {
        setTab(id);
        if (id !== 'files') onRefreshThreads();
      }}
    >
      <span>{label}</span>
      {count !== undefined && <span className="tab-count">{count}</span>}
    </button>
  );
  return (
    <aside className={`drawer${open ? ' open' : ''}`}>
      {open && <Resizer side="left" label="Resize the left panel" {...resize} />}
      <div className="drawer-head rail-head">
        <button className="primary rail-new" onClick={p.onNewThread} title="Start a new agent thread (⌘N)">
          <Icon name="plus" size={14} /> New thread <kbd>⌘N</kbd>
        </button>
        <button className="icon ghost" onClick={() => setOpen(false)} aria-label="Close">
          ×
        </button>
      </div>

      <nav className="rail-nav" aria-label="Workspace">
        {view('threads', 'Threads', threads.length)}
        <button className={`rail-item${p.fleetOpen ? ' active' : ''}`} onClick={p.onFleet} title="Every thread that needs you or works, with Approve once, Deny, Diff and Open">
          <span>Fleet</span>
          {p.attention && <span className="tab-count">{p.attention.blocked + p.attention.error + p.attention.done + p.attention.working}</span>}
        </button>
        <button className="rail-item" onClick={() => p.onPage('workspace')}>
          Chart
        </button>
        {view('worktrees', 'Worktrees', worktrees.length)}
        {view('files', 'Files')}
        {PAGES.map((page) => (
          <button key={page.page} className="rail-item" onClick={() => p.onPage(page.page)}>
            {page.label}
          </button>
        ))}
      </nav>

      <AttentionList report={p.attention} nowMs={p.nowMs} activeId={activeThreadId} onPick={onPickThread} />

      <div className={`drawer-body${tab === 'files' ? ' flush' : ''}`}>
        {tab === 'files' && files}

        {tab === 'worktrees' && (
          <div className="stack">
            {worktrees.map((t) => (
              <button key={t.id} className={`thread-item${t.id === activeThreadId ? ' active' : ''}`} onClick={() => onPickThread(t.id)}>
                <span className="thread-title">{threadTitle(t)}</span>
                <span className="thread-meta">
                  {statusOf(t)}
                  {t.worktree!.branch} · {t.worktree!.path}
                </span>
              </button>
            ))}
            {worktrees.length === 0 && <p className="empty">No thread works in its own worktree. New threads get one when the repo is a git checkout.</p>}
          </div>
        )}

        {tab === 'threads' && (
          <>
            <div className="stack">
              {threads.map((t) => (
                <button key={t.id} className={`thread-item${t.id === activeThreadId ? ' active' : ''}`} onClick={() => onPickThread(t.id)}>
                  <span className="thread-title">{t.title || t.goal || t.preview || t.id}</span>
                  <span className="thread-meta">
                    {statusOf(t)}
                    {displayScope(t.scope ?? '.')} · {queueCounts[t.id] ?? 0} items
                  </span>
                </button>
              ))}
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
