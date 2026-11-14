import { useEffect, useRef, useState, type ReactNode } from 'react';

import { api } from '../../api/api.js';

import type { AgentThreadView, WorktreeDiff } from '../../api/types.js';
import { deleteConfirmText } from '../../commands/accountCommands.js';
import { PrChips, PrDetails, usePrPanel, type PrState } from '../../forge/PrPanel.js';
import { mergeCommand, threadTitle } from '../agentView.js';
import { RunOutput, useRunActions, type RunActionsState } from '../RunOutput.js';
import { isLive, runStateLabel } from '../runActions.js';
import { copyCd, openInTerminal } from './WorktreeTerminal.js';
import { useUiMode } from '../../ui/uiMode.js';
import { word } from '../../ui/words.js';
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
  /** The change-requests button text, or null when there are none. */
  requestsLabel: string | null;
  requestsOpen: boolean;
  toggleRequests: () => void;
  /** The thread's actions (`ThreadMenu`), the second part of the one Actions menu. */
  threadMenu?: (close: () => void) => ReactNode;
}

/** The one status row under the thread header: scope, tokens, branch, GitHub links, live
 *  run actions, Diff and the `Actions ▾` menu (merge, apply, run actions, pull request,
 *  checks). What an action opens (apply preview, run output, PR draft, checks) and the
 *  remove and delete confirmations show under it, only while open. */
export function StatusStrip(p: Props) {
  const { thread, mainId, busy, diff, toggleDiff, removing, setRemoving, removeWorktree, deleting, setDeleting, deleteThread, setNotes, setInput, onApplied } = p;
  const [applying, setApplying] = useState(false);
  const wt = thread.worktree;
  const live = wt?.exists ? thread.id : null;
  const run = useRunActions(live);
  const pr = usePrPanel(live, setInput);
  const { mode } = useUiMode();
  const simple = mode === 'simple';
  return (
    <>
      <div className="agent-strip" aria-label="Thread status">
        {wt && simple ? (
          <span className="chip" title={`The agent works in a separate copy of the project (${wt.branch}); your files change only when you keep its changes`}>
            {word('worktree', mode)}
          </span>
        ) : wt ? (
          <span className="agent-branch mono" title={`Branch of this thread's worktree ${wt.path}, from ${wt.base.slice(0, 10)}. Scope: ${thread.scope === '.' ? 'repo root' : thread.scope}`}>
            {wt.branch}
          </span>
        ) : (
          <span className={simple ? 'agent-strip-scope' : 'mono agent-strip-scope'} title={word('scope', mode)}>
            {thread.scope === '.' ? word('repoRoot', mode) : thread.scope}
          </span>
        )}
        {!simple && (
          <span className="agent-strip-tokens" title="Tokens the last model call used">
            {Math.round(thread.contextTokens / 1000)}k
          </span>
        )}
        {wt && !wt.exists && (
          <span className="chip muted" title="The folder was removed; the next run restores it from the branch">
            folder removed
          </span>
        )}
        {wt?.setupFailed && (
          <span className="chip danger-text" title="scripts.setup failed; its output is in the thread. It does not run again for this worktree">
            setup failed
          </span>
        )}
        <PrChips forge={pr.forge} />
        {run.actions.filter(isLive).map((a) => (
          <button
            key={a.name}
            className={`sm ghost run-chip${run.open === a.name ? ' on' : ''}`}
            title={`${a.command} · ${runStateLabel(a)}: show its output`}
            onClick={() => run.setOpen(run.open === a.name ? null : a.name)}
          >
            ● {a.name}
          </button>
        ))}
        {p.requestsLabel && (
          <button className={`sm ghost${p.requestsOpen ? ' on' : ''}`} title="Changes agents asked for in other components" aria-expanded={p.requestsOpen} onClick={p.toggleRequests}>
            {p.requestsLabel}
          </button>
        )}
        <span className="agent-strip-gap" />
        <ActionsButton worktree={!!wt?.exists}>
          {(close) => (
            <div className="agent-menu" role="menu" aria-label="Thread actions">
              {wt?.exists && (
                <ActionsMenu
                  applying={applying}
                  run={run}
                  pr={pr}
                  close={close}
                  diffOpen={!!diff}
                  onDiff={() => void toggleDiff()}
                  onCopyCd={() => void copyCd(thread.id).then((note) => setNotes([note]))}
                  onTerminal={() => void openInTerminal(thread.id).then((note) => setNotes([note]))}
                  onCopyMerge={() => {
                    const cmd = mergeCommand(wt.branch);
                    void navigator.clipboard?.writeText(cmd).catch(() => {});
                    setNotes([`Copied: ${cmd}`]);
                  }}
                  onApply={() => setApplying((a) => !a)}
                />
              )}
              {wt?.exists && p.threadMenu && <div className="agent-menu-label">Thread</div>}
              {p.threadMenu?.(close)}
            </div>
          )}
        </ActionsButton>
      </div>

      {simple && wt?.exists && !thread.running && (
        <SafeCopyBanner
          threadId={thread.id}
          version={thread.transcript.length}
          busy={!!busy}
          onSee={() => void toggleDiff()}
          onKeep={() => setApplying(true)}
          onReview={pr.toggleDraft}
          onThrowAway={() => setRemoving('confirm')}
        />
      )}

      {removing === 'confirm' && (
        <div className="agent-worktree" role="alertdialog" aria-label="Remove worktree">
          <span className="muted">
            {simple
              ? `Throw away this task's safe copy? Its unsaved changes are lost; changes it saved stay on the branch ${wt?.branch ?? ''}.`
              : 'Delete the worktree folder? The branch is kept.'}
          </span>
          <button className="sm danger" onClick={() => void removeWorktree(false)}>
            {simple ? 'Throw away' : 'Remove'}
          </button>
          <button className="sm" onClick={() => setRemoving('idle')}>Cancel</button>
        </div>
      )}
      {removing === 'dirty' && (
        <div className="agent-worktree" role="alertdialog" aria-label="Remove worktree">
          <span className="muted">It has uncommitted changes.</span>
          <button className="sm danger" onClick={() => void removeWorktree(true)}>
            Discard and remove
          </button>
          <button className="sm" onClick={() => setRemoving('idle')}>Keep</button>
        </div>
      )}
      {wt && applying && <ApplyPanel threadId={thread.id} busy={!!busy} onApplied={onApplied} onClose={() => setApplying(false)} />}
      <RunOutput run={run} />
      <PrDetails pr={pr} busy={!!busy} />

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

/** `Actions ▾`: the thread's one menu (worktree actions, then the thread's), under the
 *  button. Closes on a pick, Escape or an outside click. */
function ActionsButton({ children, worktree }: { children: (close: () => void) => ReactNode; worktree: boolean }) {
  const [open, setOpen] = useState(false);
  const { mode } = useUiMode();
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    window.addEventListener('mousedown', outside, true);
    window.addEventListener('keydown', key);
    return () => {
      window.removeEventListener('mousedown', outside, true);
      window.removeEventListener('keydown', key);
    };
  }, [open]);
  return (
    <div className="agent-menu-wrap" ref={ref}>
      <button className={`sm ghost${open ? ' on' : ''}`} aria-haspopup="menu" aria-expanded={open} title={worktree ? 'Thread actions: diff, merge, apply, run actions, pull request, checks, then inspect, compact, hand off, archive, delete' : 'Thread actions: inspect, compact, hand off, archive, delete'} onClick={() => setOpen((o) => !o)}>
        {word('actions', mode)} ▾
      </button>
      {open && children(() => setOpen(false))}
    </div>
  );
}

interface MenuProps {
  /** The apply preview is open. */
  applying: boolean;
  run: RunActionsState;
  pr: PrState;
  close: () => void;
  /** The worktree diff is open in the center. */
  diffOpen: boolean;
  onDiff: () => void;
  onCopyCd: () => void;
  onTerminal: () => void;
  onCopyMerge: () => void;
  onApply: () => void;
}

/** The worktree's actions: merge and apply, each run action (start or stop, output), and
 *  the pull request (draft or push, checks). The first part of the Actions menu. */
export function ActionsMenu({ applying, run, pr, close, diffOpen, onDiff, onCopyCd, onTerminal, onCopyMerge, onApply }: MenuProps) {
  const pick = (action: () => void) => () => {
    close();
    action();
  };
  const { mode } = useUiMode();
  if (mode === 'simple') {
    // The same actions by what they do for the user's files; terminal and git helpers are Expert only.
    return (
      <>
        <div className="agent-menu-label">This task's changes</div>
        <button role="menuitem" className={diffOpen ? 'on' : ''} title="What the agent changed in its safe copy" onClick={pick(onDiff)}>
          {diffOpen ? 'Hide changes' : 'See changes'}
        </button>
        <button role="menuitem" className={applying ? 'on' : ''} title="Preview, then confirm: copy these changes into your project" onClick={pick(onApply)}>
          Keep changes…
        </button>
        <button role="menuitem" className={pr.draft ? 'on' : ''} disabled={!!pr.work} title="Open a pull request so someone can review the changes" onClick={pick(pr.toggleDraft)}>
          {pr.forge.pr ? 'Update the review…' : 'Send for review…'}
        </button>
      </>
    );
  }
  return (
    <>
      <div className="agent-menu-label">Worktree</div>
      <button role="menuitem" className={diffOpen ? 'on' : ''} title="What the thread changed in its worktree" onClick={pick(onDiff)}>
        {diffOpen ? 'Hide diff' : 'Show diff'}
      </button>
      <button role="menuitem" title="Copy `cd <worktree folder>` to paste in your terminal" onClick={pick(onCopyCd)}>
        Copy cd
      </button>
      <button role="menuitem" title="Open your terminal app in this worktree (macOS Terminal; elsewhere the cd command is copied)" onClick={pick(onTerminal)}>
        Open in terminal
      </button>
      <div className="agent-menu-label">Branch</div>
      <button role="menuitem" title="Copy `git merge <branch>`. Connor never merges; run it in your main checkout" onClick={pick(onCopyMerge)}>
        Copy merge command
      </button>
      <button role="menuitem" className={applying ? 'on' : ''} title="Preview, then confirm: bring this branch's commits into the branch of your main checkout" onClick={pick(onApply)}>
        Apply to main checkout…
      </button>
      {run.actions.length > 0 && <div className="agent-menu-label">Run</div>}
      {run.actions.map((a) => (
        <div key={a.name} className="agent-menu-row">
          <button role="menuitem" className={isLive(a) ? 'danger-text' : ''} disabled={a.state === 'stopping'} title={`${a.command} · ${runStateLabel(a)}`} onClick={pick(() => run.act(a))}>
            {isLive(a) ? `Stop ${a.name}` : `Start ${a.name}`}
          </button>
          <button role="menuitem" className={`agent-menu-aside${run.open === a.name ? ' on' : ''}`} title={`Output of ${a.name}`} onClick={pick(() => run.setOpen(run.open === a.name ? null : a.name))}>
            {runStateLabel(a)}
          </button>
        </div>
      ))}
      <div className="agent-menu-label">GitHub</div>
      <button role="menuitem" className={pr.draft ? 'on' : ''} disabled={!!pr.work} onClick={pick(pr.toggleDraft)}>
        {pr.forge.pr ? 'Push…' : 'Draft PR…'}
      </button>
      {pr.forge.pr && (
        <button role="menuitem" className={pr.panel ? 'on' : ''} disabled={!!pr.work} onClick={pick(pr.toggleChecks)}>
          Checks
        </button>
      )}
    </>
  );
}

/** Simple mode: what the task changed in its safe copy, and what to do with it. Read again
 *  after each run (`version` is the transcript length). Hidden while nothing changed. */
function SafeCopyBanner(p: { threadId: string; version: number; busy: boolean; onSee: () => void; onKeep: () => void; onReview: () => void; onThrowAway: () => void }) {
  const [files, setFiles] = useState<number | null>(null);
  useEffect(() => {
    let live = true;
    api
      .agentDiff(p.threadId)
      .then((d) => live && setFiles(d.files.length))
      .catch(() => live && setFiles(null));
    return () => {
      live = false;
    };
  }, [p.threadId, p.version]);
  if (!files) return null;
  return (
    <div className="safe-copy" role="region" aria-label="This task's changes">
      <span className="safe-copy-text">
        <b>
          This task changed {files} file{files === 1 ? '' : 's'}
        </b>
        <small>In a safe copy: your project changes only when you keep them.</small>
      </span>
      <span className="row">
        <button className="sm" onClick={p.onSee}>
          See changes
        </button>
        <button className="sm primary" disabled={p.busy} onClick={p.onKeep}>
          Keep changes
        </button>
        <button className="sm" disabled={p.busy} onClick={p.onReview}>
          Send for review
        </button>
        <button className="sm ghost" disabled={p.busy} onClick={p.onThrowAway}>
          Throw away
        </button>
      </span>
    </div>
  );
}
