import { useState } from 'react';

import { initialModel } from '../../api/agentModels.js';
import { api } from '../../api/api.js';
import { costDetail, usageShort } from '../../api/cost.js';
import type { AgentModels, AgentRunStarted, AgentThreadHeader, AgentThreadView } from '../../api/types.js';
import { visibleThreads } from '../../commands/accountCommands.js';
import { Icon } from '../../ui/Icon.js';
import { Select } from '../../ui/Select.js';
import { threadLabel, threadTitle, threadTree } from '../agentView.js';
import { keyOf, type ForkDraft, type NewDraft } from './panelLogic.js';

interface Props {
  thread: AgentThreadView | null;
  threads: AgentThreadHeader[];
  /** `/threads`: each increment opens the thread picker. */
  threadPicker: number;
  showArchived: boolean;
  setShowArchived: (update: (on: boolean) => boolean) => void;
  mainId: string | null;
  labelContext: { nowMs: number; scope: string | null; mainId: string | null };
  busy: string;
  models: AgentModels | null;
  threadModel: { provider: string; model: string } | null;
  removing: 'idle' | 'confirm' | 'dirty';
  setRemoving: (state: 'idle' | 'confirm' | 'dirty') => void;
  open: (id: string) => Promise<void>;
  setForkDraft: (draft: ForkDraft) => void;
  setNewDraft: (draft: NewDraft) => void;
  refreshModels: () => Promise<unknown>;
  run: (label: string, start: () => Promise<AgentRunStarted>) => Promise<void>;
  setThread: (thread: AgentThreadView) => void;
  setNotes: (notes: string[]) => void;
  refreshList: () => Promise<void>;
  showError: (e: unknown) => void;
  archiveThread: (id: string, archived: boolean) => Promise<void>;
  /** "Delete thread…": the `/delete` command (it asks to confirm). */
  onDelete: () => void;
  /** "Inspect prompt…": the context views (message, system, wraps, rules, history). */
  onInspectPrompt: () => void;
  /** "Save lessons to .connor.md…": puts the lessons message in the composer (#728). */
  onSaveLessons?: () => void;
}

/** The open thread's name and state, a compact thread switcher (`/threads`; the Threads
 * drawer is the main one), fork and new-thread buttons, and the thread actions menu. */
export function ThreadHeader(p: Props) {
  const { thread, threads, threadPicker, showArchived, mainId, labelContext, busy, models, threadModel } = p;
  const { open, setForkDraft, setNewDraft, refreshModels } = p;
  const [menuOpen, setMenuOpen] = useState(false);
  // The open thread's tokens and estimated cost, from its list row.
  const row = thread ? threads.find((t) => t.id === thread.id) : undefined;
  const usage = row ? usageShort(row.usage, row.cost) : null;
  const status = row?.status && row.status !== 'idle' ? row.status : null;
  return (
    <div className="agent-head">
      <span className="agent-thread-name" data-testid="agent-thread-name" title={thread ? `${thread.id} · ${thread.model}` : undefined}>
        {thread ? (thread.id === mainId ? 'Main · you' : threadTitle(thread)) : 'No thread open'}
      </span>
      {status && (
        <span className={`thread-state state-${status}`} data-testid="agent-thread-state">
          {status}
        </span>
      )}
      <Select
        className="thread-switch"
        value=""
        openSignal={threadPicker}
        aria-label="Switch agent thread"
        title="Switch thread (/threads)"
        placeholder="Switch"
        options={threadTree(visibleThreads(threads, showArchived, thread?.id ?? null), mainId).map(({ thread: t, depth }) => {
          // The open thread has its transcript and its newest title and goal.
          const row = threadLabel(t.id === thread?.id ? { ...t, title: thread.title ?? undefined, goal: thread.goal, transcript: thread.transcript } : t, labelContext);
          return {
            value: t.id,
            label: `${' '.repeat(depth)}${depth ? '└ ' : ''}${t.id === thread?.id ? '● ' : ''}${row.label}`,
            detail: row.detail,
            hint: `${t.id} · ${t.model}`,
          };
        })}
        onChange={(id) => void open(id)}
      />
      {usage && row?.cost && (
        <span className="agent-usage" data-testid="thread-usage" title={costDetail(row.cost, row.model)}>
          {row.cost.microUsd != null ? `${usage} est.` : usage}
        </span>
      )}
      <button
        className="icon ghost"
        disabled={!thread || !!busy || !!thread.pending}
        title="Fork this thread after its last finished reply"
        aria-label="Fork thread"
        onClick={() => thread && setForkDraft({ goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) })}
      >
        <Icon name="fork" />
      </button>
      <button
        className="icon ghost"
        disabled={!!busy}
        title="New thread"
        aria-label="New thread"
        onClick={() => {
          void refreshModels();
          setNewDraft({ scope: '.', goal: '', model: keyOf(initialModel(models, threadModel)) });
        }}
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
        {menuOpen && thread && <ThreadMenu {...p} thread={thread} close={() => setMenuOpen(false)} />}
      </div>
    </div>
  );
}

/** The thread actions menu (the header's ⋯). */
export function ThreadMenu(p: Props & { thread: AgentThreadView; close: () => void }) {
  const { thread, threads, busy, showArchived, setShowArchived, removing, setRemoving, run, setThread, setNotes, refreshList, showError, archiveThread, onDelete, onInspectPrompt, close } = p;
  return (
    <div className="agent-menu" role="menu" onMouseLeave={close}>
      <button
        role="menuitem"
        title="The message, system prompt, prefix/suffix, rules and history as the model gets them (center pane)"
        onClick={() => {
          close();
          onInspectPrompt();
        }}
      >
        Inspect prompt…
      </button>
      {p.onSaveLessons && (
        <button
          role="menuitem"
          disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
          title="Put a message in the composer that asks the agent to add what it learned to the component's .connor.md; the write waits for your approval"
          onClick={() => {
            close();
            p.onSaveLessons!();
          }}
        >
          Save lessons to .connor.md…
        </button>
      )}
      <button
        role="menuitem"
        disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
        title="Summarize older turns now (also happens automatically above 150k tokens)"
        onClick={() => {
          close();
          void run('Compacting…', () => api.startAgent(thread.id, { compact: {} }));
        }}
      >
        Compact history
      </button>
      <button
        role="menuitem"
        disabled={!!busy}
        title="Start a fresh thread with the same scope, goal and summary"
        onClick={() => {
          close();
          void api
            .handoffAgent(thread.id)
            .then(async (fresh) => {
              setThread(fresh);
              setNotes([`Handed off from ${thread.id}`]);
              await refreshList();
            })
            .catch(showError);
        }}
      >
        Hand off to a fresh thread
      </button>
      <button
        role="menuitem"
        disabled={!!busy}
        title="Hide this thread from thread lists; /archive off shows it again"
        onClick={() => {
          close();
          void archiveThread(thread.id, !threads.find((t) => t.id === thread.id)?.archived);
        }}
      >
        {threads.find((t) => t.id === thread.id)?.archived ? 'Unarchive thread' : 'Archive thread'}
      </button>
      <button
        role="menuitem"
        onClick={() => {
          close();
          setShowArchived((on) => !on);
        }}
      >
        {showArchived ? 'Hide archived threads' : `Show archived threads (${threads.filter((t) => t.archived).length})`}
      </button>
      {thread.worktree?.exists && removing === 'idle' && !threads.find((t) => t.id === thread.id)?.delegated_by_call && (
        <button
          role="menuitem"
          disabled={!!busy}
          title="Delete the worktree folder; the branch is kept"
          onClick={() => {
            close();
            setRemoving('confirm');
          }}
        >
          Remove worktree…
        </button>
      )}
      <button
        role="menuitem"
        disabled={!!busy || !!thread.pending}
        title="Delete this thread and its worktree folder; the branch is kept"
        onClick={() => {
          close();
          onDelete();
        }}
      >
        Delete thread…
      </button>
    </div>
  );
}
