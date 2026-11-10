import { useState } from 'react';

import type { AgentThreadView, WorktreeDiff } from '../../api/types.js';
import { deleteConfirmText } from '../../commands/accountCommands.js';
import { PrPanel } from '../../forge/PrPanel.js';
import { mergeCommand, threadTitle } from '../agentView.js';
import { RunActionsBar } from '../RunActionsBar.js';
import { ApplyPanel } from './ApplyPanel.js';

interface Props {
  thread: AgentThreadView;
  mainId: string | null;
  busy: string;
  diff: WorktreeDiff | null;
  toggleDiff: () => Promise<void>;
  removing: 'idle' | 'confirm' | 'dirty';
  setRemoving: (state: 'idle' | 'confirm' | 'dirty') => void;
  removeWorktree: (force: boolean) => Promise<void>;
  deleting: { force: boolean; dirty: boolean } | null;
  setDeleting: (state: null) => void;
  deleteThread: (force: boolean) => Promise<void>;
  setNotes: (notes: string[]) => void;
  setInput: (text: string) => void;
  /** The thread after "Apply to main checkout". */
  onApplied: (thread: AgentThreadView) => void;
}

/** The thread's worktree row (branch, diff, merge command, apply to main checkout, remove),
 *  its run actions and pull request rows, and the delete confirm row. */
export function WorktreeBar(p: Props) {
  const { thread, mainId, busy, diff, toggleDiff, removing, setRemoving, removeWorktree, deleting, setDeleting, deleteThread, setNotes, setInput, onApplied } = p;
  const [applying, setApplying] = useState(false);
  return (
    <>
      {thread.worktree && (
        <div className="agent-worktree">
          <span className="agent-branch mono" title={`Worktree ${thread.worktree.path}, from ${thread.worktree.base.slice(0, 10)}`}>
            {thread.worktree.branch}
          </span>
          {thread.worktree.exists ? (
            <>
              <button className={`sm ghost${diff ? ' on' : ''}`} onClick={() => void toggleDiff()}>
                Diff
              </button>
              <button
                className="sm ghost"
                title="Copy `git merge <branch>`. Connor never merges; run it in your main checkout"
                onClick={() => {
                  const cmd = mergeCommand(thread.worktree!.branch);
                  void navigator.clipboard?.writeText(cmd).catch(() => {});
                  setNotes([`Copied: ${cmd}`]);
                }}
              >
                Copy merge
              </button>
              <button
                className={`sm ghost${applying ? ' on' : ''}`}
                title="Preview, then confirm: bring this branch's commits into the branch of your main checkout"
                onClick={() => setApplying((a) => !a)}
              >
                Apply…
              </button>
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
          {thread.worktree.setupFailed && (
            <span className="chip danger-text" title="scripts.setup failed; its output is in the thread. It does not run again for this worktree">
              setup failed
            </span>
          )}
        </div>
      )}
      {thread.worktree && applying && <ApplyPanel threadId={thread.id} busy={!!busy} onApplied={onApplied} onClose={() => setApplying(false)} />}
      {thread.worktree?.exists && <RunActionsBar threadId={thread.id} />}
      {thread.worktree?.exists && <PrPanel threadId={thread.id} busy={!!busy} onPrompt={(text) => setInput(text)} />}

      {deleting && (
        <div className="agent-worktree agent-delete" role="alertdialog" aria-label="Delete thread">
          <span className="muted">
            {deleting.dirty
              ? 'The worktree has uncommitted changes. Discard them and delete the thread? The branch is kept.'
              : deleteConfirmText({ title: threadTitle(thread), isMain: thread.id === mainId, worktree: thread.worktree ?? null, force: deleting.force })}
          </span>
          <button className="sm danger" disabled={!!busy} onClick={() => void deleteThread(deleting.force || deleting.dirty)}>
            {deleting.dirty ? 'Discard and delete' : thread.id === mainId ? 'Delete main thread' : 'Delete'}
          </button>
          <button className="sm" onClick={() => setDeleting(null)}>
            Cancel
          </button>
        </div>
      )}
    </>
  );
}
