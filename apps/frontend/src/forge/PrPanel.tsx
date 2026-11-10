import { useCallback, useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { PrDraft, PrPanel as PrPanelView, ThreadForge } from '../api/types.js';
import { describeError } from '../ui/toasts.js';
import { answerPrompt, checkMark, checkState, checksPending } from './prChecks.js';

const POLL_MS = 15000;

interface Props {
  threadId: string;
  /** The agent is working: creating waits. */
  busy: boolean;
  /** Puts a prompt in the composer (fix a check, answer a comment). */
  onPrompt: (text: string) => void;
}

/**
 * The thread's GitHub row: its issue and pull request, "Draft PR" (edit, then confirm: only
 * then is the branch pushed and the pull request opened), and the checks panel with
 * one-click prompts. Connor never merges.
 */
export function PrPanel({ threadId, busy, onPrompt }: Props) {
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
    api.threadForge(threadId).then(setForge, () => setForge({}));
  }, [threadId]);

  const run = useCallback(async (label: string, job: () => Promise<void>) => {
    setError('');
    setWork(label);
    try {
      await job();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setWork('');
    }
  }, []);

  const loadChecks = useCallback(() => run('Reading checks…', async () => setPanel(await api.prChecks(threadId))), [run, threadId]);

  useEffect(() => {
    if (!panel || !checksPending(panel.checks)) return;
    const timer = window.setTimeout(() => void api.prChecks(threadId).then(setPanel, () => {}), POLL_MS);
    return () => window.clearTimeout(timer);
  }, [panel, threadId]);

  const openDraft = () =>
    run('Drafting…', async () => {
      const d = await api.draftPr(threadId);
      setDraft({ ...d, commit: d.uncommitted > 0 });
    });

  const confirm = () =>
    draft &&
    run(draft.existing ? 'Pushing…' : 'Pushing and opening the pull request…', async () => {
      const { title, body, branch, base, commit } = draft;
      setForge(await api.createPr(threadId, { title, body, branch, base, commit }));
      setDraft(null);
    });

  const fix = (checkId: number) => run('Reading the log…', async () => onPrompt((await api.prCheckPrompt(threadId, checkId)).text));

  return (
    <div className="pr-panel" aria-label="GitHub">
      <div className="agent-worktree">
        <span className="muted">GitHub</span>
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
        <button className={`sm ghost${draft ? ' on' : ''}`} disabled={!!work} onClick={() => (draft ? setDraft(null) : void openDraft())}>
          {forge.pr ? 'Push…' : 'Draft PR…'}
        </button>
        {forge.pr && (
          <button className={`sm ghost${panel ? ' on' : ''}`} disabled={!!work} onClick={() => (panel ? setPanel(null) : void loadChecks())}>
            Checks
          </button>
        )}
        {work && <span className="muted">{work}</span>}
        {error && <span className="danger-text">{error}</span>}
      </div>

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
            <button className="sm primary" disabled={!!work || busy || !draft.title.trim()} onClick={() => void confirm()}>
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
                  <button className="sm" disabled={!!work} onClick={() => void fix(c.id)} title="Put a fix prompt with the end of the log in the composer">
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
