import { useCallback, useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { PrDraft, PrPanel as PrPanelView, ThreadForge } from '../api/types.js';
import { describeError } from '../ui/toasts.js';
import { answerPrompt, checkMark, checkState, checksPending } from './prChecks.js';

const POLL_MS = 15000;

/** The thread's GitHub state and its actions; `PrChips` and `PrDetails` render it. */
export interface PrState {
  forge: ThreadForge;
  draft: (PrDraft & { commit: boolean }) | null;
  setDraft: (draft: (PrDraft & { commit: boolean }) | null) => void;
  panel: PrPanelView | null;
  /** What is being done now ("Drafting…"), or empty. */
  work: string;
  error: string;
  /** "Draft PR…" / "Push…": opens the draft, or closes it when open. */
  toggleDraft: () => void;
  /** "Checks": reads the checks, or closes them when open. */
  toggleChecks: () => void;
  loadChecks: () => Promise<void>;
  confirm: () => void;
  fix: (checkId: number) => void;
  onPrompt: (text: string) => void;
}

/**
 * The thread's GitHub state: its issue and pull request, "Draft PR" (edit, then confirm:
 * only then is the branch pushed and the pull request opened), and the checks with
 * one-click prompts (`onPrompt` puts them in the composer). Connor never merges. Empty
 * for `null` (a thread without a worktree folder).
 */
export function usePrPanel(threadId: string | null, onPrompt: (text: string) => void): PrState {
  const [forge, setForge] = useState<ThreadForge>({});
  const [draft, setDraft] = useState<(PrDraft & { commit: boolean }) | null>(null);
  const [panel, setPanel] = useState<PrPanelView | null>(null);
  const [work, setWork] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    setForge({});
    setDraft(null);
    setPanel(null);
    setError('');
    if (threadId) api.threadForge(threadId).then(setForge, () => setForge({}));
  }, [threadId]);

  const run = useCallback(async (label: string, job: () => Promise<void>) => {
    if (!threadId) return;
    setError('');
    setWork(label);
    try {
      await job();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setWork('');
    }
  }, [threadId]);

  const loadChecks = useCallback(() => run('Reading checks…', async () => setPanel(await api.prChecks(threadId!))), [run, threadId]);

  useEffect(() => {
    if (!threadId || !panel || !checksPending(panel.checks)) return;
    const timer = window.setTimeout(() => void api.prChecks(threadId).then(setPanel, () => {}), POLL_MS);
    return () => window.clearTimeout(timer);
  }, [panel, threadId]);

  const openDraft = () =>
    run('Drafting…', async () => {
      const d = await api.draftPr(threadId!);
      setDraft({ ...d, commit: d.uncommitted > 0 });
    });

  const confirm = () =>
    draft &&
    run(draft.existing ? 'Pushing…' : 'Pushing and opening the pull request…', async () => {
      const { title, body, branch, base, commit } = draft;
      setForge(await api.createPr(threadId!, { title, body, branch, base, commit }));
      setDraft(null);
    });

  const fix = (checkId: number) => run('Reading the log…', async () => onPrompt((await api.prCheckPrompt(threadId!, checkId)).text));

  return {
    forge,
    draft,
    setDraft,
    panel,
    work,
    error,
    toggleDraft: () => (draft ? setDraft(null) : void openDraft()),
    toggleChecks: () => (panel ? setPanel(null) : void loadChecks()),
    loadChecks,
    confirm: () => void confirm(),
    fix: (checkId) => void fix(checkId),
    onPrompt,
  };
}

/** The issue and pull request links of the thread. */
export function PrChips({ forge }: { forge: ThreadForge }) {
  return (
    <>
      {forge.issue && (
        <a className="chip" href={forge.issue.url} target="_blank" rel="noreferrer" title={forge.issue.title}>
          Issue #{forge.issue.number}
        </a>
      )}
      {forge.pr && (
        <a className="chip" href={forge.pr.url} target="_blank" rel="noreferrer" title={forge.pr.title}>
          PR #{forge.pr.number}
        </a>
      )}
    </>
  );
}

/** The open pull request draft and the checks panel; nothing while both are closed. */
export function PrDetails({ pr, busy }: { pr: PrState; busy: boolean }) {
  const { draft, setDraft, panel, work, error, loadChecks, confirm, fix, onPrompt } = pr;
  if (!draft && !panel && !work && !error) return null;
  return (
    <div className="pr-panel" aria-label="GitHub">
      {(work || error) && (
        <div className="agent-worktree">
          {work && <span className="muted">{work}</span>}
          {error && <span className="danger-text">{error}</span>}
        </div>
      )}

      {draft && (
        <div className="pr-draft" role="dialog" aria-label="Pull request draft">
          <label>
            Title
            <input value={draft.title} onChange={(e) => setDraft({ ...draft, title: e.target.value })} />
          </label>
          <label>
            Description
            <textarea rows={8} value={draft.body} onChange={(e) => setDraft({ ...draft, body: e.target.value })} />
          </label>
          <div className="pr-draft-row">
            <label>
              Branch
              <input className="mono" value={draft.branch} onChange={(e) => setDraft({ ...draft, branch: e.target.value })} />
            </label>
            <label>
              Into
              <input className="mono" value={draft.base} onChange={(e) => setDraft({ ...draft, base: e.target.value })} />
            </label>
          </div>
          {draft.uncommitted > 0 && (
            <label className="pr-draft-check">
              <input type="checkbox" checked={draft.commit} onChange={(e) => setDraft({ ...draft, commit: e.target.checked })} />
              Commit the {draft.uncommitted} uncommitted file(s) first, with the title as the message
            </label>
          )}
          <p className="muted">
            {draft.commits.length} commit(s), {draft.files.length} file(s).{' '}
            {draft.existing
              ? `Confirm pushes to \`${draft.branch}\`, which updates PR #${draft.existing.number}.`
              : `Confirm pushes \`${draft.branch}\` to GitHub and opens a pull request into \`${draft.base}\`.`}{' '}
            Connor never merges.
          </p>
          <div className="agent-worktree">
            <button className="sm primary" disabled={!!work || busy || !draft.title.trim()} onClick={confirm}>
              {draft.existing ? 'Push' : 'Push and open PR'}
            </button>
            <button className="sm" onClick={() => setDraft(null)}>Cancel</button>
            {busy && <span className="muted">The agent is working; wait for it to finish.</span>}
          </div>
        </div>
      )}

      {panel && (
        <div className="pr-checks" aria-label="Checks">
          <div className="agent-worktree">
            <span className="mono">PR #{panel.pr.number} · {panel.state}{panel.draft ? ' · draft' : ''}</span>
            <button className="sm ghost" disabled={!!work} onClick={() => void loadChecks()}>Refresh</button>
          </div>
          {panel.blockers.length > 0 && (
            <ul className="pr-blockers">
              {panel.blockers.map((b) => (
                <li key={b} className="danger-text">{b}</li>
              ))}
            </ul>
          )}
          {panel.checks.length === 0 && <p className="muted">No checks on the head commit yet.</p>}
          <ul className="pr-list">
            {panel.checks.map((c) => (
              <li key={c.id} className={c.failed ? 'failed' : ''}>
                <span className="pr-mark">{checkMark(c)}</span>
                {c.url ? <a href={c.url} target="_blank" rel="noreferrer">{c.name}</a> : <span>{c.name}</span>}
                <span className="muted">{checkState(c)}</span>
                {c.failed && (
                  <button className="sm" disabled={!!work} onClick={() => fix(c.id)} title="Put a fix prompt with the end of the log in the composer">
                    Fix
                  </button>
                )}
              </li>
            ))}
          </ul>
          {panel.comments.length > 0 && (
            <>
              <span className="muted">Review comments waiting for an answer</span>
              <ul className="pr-list">
                {panel.comments.map((c) => (
                  <li key={c.id}>
                    <a href={c.url} target="_blank" rel="noreferrer" className="mono">
                      {c.path ? `${c.path}${c.line ? `:${c.line}` : ''}` : 'comment'}
                    </a>
                    <span className="pr-comment" title={c.body}>@{c.author}: {c.body}</span>
                    <button className="sm" onClick={() => onPrompt(answerPrompt(panel.pr.number, c))} title="Put an answer prompt in the composer">
                      Answer
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      )}
    </div>
  );
}
