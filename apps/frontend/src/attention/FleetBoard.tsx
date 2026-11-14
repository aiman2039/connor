import { Coffee } from 'lucide-react';
import { useEffect, useState } from 'react';

import { describeApproval, interruptedWait, threadTitle, timeAgo, lastActive } from '../agent/agentView.js';
import { WorktreeTerminalButtons } from '../agent/panel/WorktreeTerminal.js';
import { api } from '../api/api.js';
import type { AgentDecision, AgentThreadHeader, Approval, WorktreeDiff } from '../api/types.js';
import { describeError } from '../ui/toasts.js';
import { useUiMode } from '../ui/uiMode.js';
import { changedLine, fleetCards, offBoardLeads, workingChildren } from './fleet.js';
import { stalledText } from './groups.js';

/** What a card loads for itself: the pending request of a blocked thread, the worktree diff. */
export interface CardDetail {
  pending?: Approval | null;
  diff?: WorktreeDiff | null;
}

interface Props {
  /** Every listed thread (delegated ones too); the board picks the ones not idle. */
  threads: AgentThreadHeader[];
  activeId: string | null;
  nowMs: number;
  /** Makes the thread the active one and shows it in the Agent tab. */
  onOpen: (id: string) => void;
  onClose: () => void;
  /** Reads the thread list again after a decision. */
  onChanged: () => void;
  /** Loaded details by thread id (tests pass them; the board loads them otherwise). */
  details?: Record<string, CardDetail>;
  /** The lead whose "Stop children" confirm is open at first (tests). */
  confirmStop?: string;
  /** The lead whose "Stop lead and children" confirm is open at first (tests). */
  confirmStopAll?: string;
}

/** A lead's open stop confirm: its children only, or the lead too (#779). */
interface StopAsk {
  lead: string;
  all: boolean;
}

/** Loads each card's details again when its thread is saved anew (`last_ms`). */
function useDetails(threads: AgentThreadHeader[], given: Record<string, CardDetail> | undefined) {
  const [loaded, setLoaded] = useState<Record<string, CardDetail>>({});
  const key = threads.map((t) => `${t.id}:${t.status}:${lastActive(t)}`).join(',');
  useEffect(() => {
    if (given) return;
    let live = true;
    for (const t of threads) {
      const pending = t.status === 'blocked' ? api.agentThread(t.id).then((v) => v.pending ?? null) : Promise.resolve(null);
      const diff = t.worktree ? api.agentDiff(t.id).catch(() => null) : Promise.resolve(null);
      void Promise.all([pending.catch(() => null), diff]).then(([p, d]) => {
        if (live) setLoaded((prev) => ({ ...prev, [t.id]: { pending: p, diff: d } }));
      });
    }
    return () => {
      live = false;
    };
    // `key` names every input that matters.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, given]);
  return given ?? loaded;
}

/** Fleet / Needs-You: every thread that needs the user or works, as cards with the
 * pending request, the changes, and Approve once / Deny / Diff / Open. Live through the
 * thread list, which follows `thread.attention_changed`. */
export function FleetBoard({ threads, activeId, nowMs, onOpen, onClose, onChanged, details, confirmStop, confirmStopAll }: Props) {
  const { mode } = useUiMode();
  const cards = fleetCards(threads);
  const orphans = offBoardLeads(threads, cards);
  const shown = cards.flatMap((c) => [c.thread, ...c.children]);
  const loaded = useDetails(shown, details);
  const [diffOpen, setDiffOpen] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState('');
  /** The last Copy cd / Open in terminal result, under its card. */
  const [note, setNote] = useState<{ id: string; text: string } | null>(null);
  /** The lead whose "Stop children" or "Stop lead and children" waits for the user's confirm. */
  const [stopping, setStopping] = useState<StopAsk | null>(
    confirmStopAll ? { lead: confirmStopAll, all: true } : confirmStop ? { lead: confirmStop, all: false } : null,
  );

  /** Cancels the lead's working children; with `all`, the lead first (#779), else the lead runs on. */
  async function stopChildren(lead: string, all: boolean) {
    setStopping(null);
    setBusy(lead);
    setError('');
    try {
      if (all) await api.cancelAgentTree(lead);
      else await Promise.all(workingChildren(threads, lead).map((c) => api.cancelAgent(c.id)));
      onChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  }

  /** Resumes a lead's interrupted wait (#657): the run waits again, then the model goes on. */
  async function resume(id: string) {
    setBusy(id);
    setError('');
    try {
      await api.startAgent(id, { resume_wait: {} });
      onChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  }

  /** Wake on child done of a lead (#780), set only by the user. */
  async function setWake(id: string, on: boolean) {
    setBusy(id);
    setError('');
    try {
      await api.setAgentWake(id, on);
      onChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  }

  /** The wake on child done toggle of a lead. */
  const wakeButton = (id: string, on: boolean) => (
    <button
      className={`sm${on ? ' on' : ''}`}
      aria-pressed={on}
      title="Start a lead run when one of its threads ends (done, error or stopped)"
      disabled={busy === id}
      onClick={() => void setWake(id, !on)}
    >
      Wake on child done: {on ? 'on' : 'off'}
    </button>
  );

  async function decide(id: string, decision: AgentDecision) {
    setBusy(id);
    setError('');
    try {
      await api.startAgent(id, { decision: { decision } });
      onChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(null);
    }
  }

  /** The "Stop children" confirm of `lead`, which has `kids` working children. */
  const stopConfirm = (lead: string, kids: number) => {
    if (stopping?.lead !== lead) return null;
    const { all } = stopping;
    const threadsText = `${kids} working thread${kids === 1 ? '' : 's'} this lead started`;
    return (
      <div className="row fleet-confirm" role="alertdialog" aria-label={all ? 'Stop lead and children' : 'Stop children'}>
        <span>{all ? `Stop the lead and the ${threadsText}?` : `Stop ${threadsText}? The lead runs on.`}</span>
        <button className="danger sm" onClick={() => void stopChildren(lead, all)}>
          {all ? 'Stop all' : `Stop ${kids}`}
        </button>
        <button className="sm" onClick={() => setStopping(null)}>
          Cancel
        </button>
      </div>
    );
  };

  /** The "Stop children" button of `lead`, and "Stop lead and children" while the lead
   * works (#779), until a confirm opens. */
  const stopButton = (lead: string, kids: number, leadWorks = false) =>
    stopping?.lead !== lead && (
      <>
        {kids > 0 && (
          <button className="danger sm" disabled={busy === lead} onClick={() => setStopping({ lead, all: false })}>
            Stop children
          </button>
        )}
        {leadWorks && (
          <button className="danger sm" disabled={busy === lead} onClick={() => setStopping({ lead, all: true })}>
            Stop lead and children
          </button>
        )}
      </>
    );

  const card = (t: AgentThreadHeader, child: boolean) => {
    const d = loaded[t.id];
    const status = t.status ?? 'idle';
    const kids = t.orchestrate ? workingChildren(threads, t.id).length : 0;
    return (
      <article key={t.id} className={`fleet-card state-${status}${child ? ' child' : ''}${t.id === activeId ? ' active' : ''}`} data-testid="fleet-card">
        <header className="fleet-card-head">
          <span className={`thread-state state-${status}`}>{status}</span>
          {t.stalled_secs ? <span className="thread-state state-error">{stalledText(t.stalled_secs)}</span> : null}
          {interruptedWait(t) ? <span className="thread-state state-blocked">interrupted wait</span> : null}
          {t.scheduled ? <span className="thread-state" title={`Started by the schedule ${t.scheduled}`}>scheduled</span> : null}
          <span className="fleet-title" title={t.goal}>
            {child ? '└ ' : ''}
            {threadTitle(t)}
          </span>
          <span className="fleet-age">{timeAgo(nowMs, lastActive(t))}</span>
        </header>
        <div className="fleet-meta mono">
          {t.scope ?? '.'} · {t.provider} {t.model} · {changedLine(t, d?.diff ? d.diff.files.length : d ? null : undefined)}
          {t.rate_limit ? ' · rate limit' : ''}
        </div>
        {status === 'blocked' && (
          <p className="fleet-pending">{d?.pending ? describeApproval(d.pending) : d ? 'Waits for a delegated thread’s request' : 'Loading the request…'}</p>
        )}
        {interruptedWait(t) && <p className="fleet-pending">Interrupted wait: a server restart stopped its wait_threads. Resume?</p>}
        <div className="row fleet-actions">
          {interruptedWait(t) && (
            <button className="primary sm" disabled={busy === t.id} onClick={() => void resume(t.id)}>
              Resume
            </button>
          )}
          {status === 'blocked' && (
            <>
              <button className="primary sm" disabled={busy === t.id} onClick={() => void decide(t.id, 'allow_once')}>
                Approve once
              </button>
              <button className="danger sm" disabled={busy === t.id} onClick={() => void decide(t.id, 'deny')}>
                Deny
              </button>
            </>
          )}
          <button className={`sm${diffOpen === t.id ? ' on' : ''}`} disabled={!d?.diff} onClick={() => setDiffOpen((o) => (o === t.id ? null : t.id))}>
            Diff
          </button>
          <button className="sm" onClick={() => onOpen(t.id)}>
            Open
          </button>
          {t.worktree && <WorktreeTerminalButtons threadId={t.id} className="sm" onNote={(text) => setNote({ id: t.id, text })} />}
          {stopButton(t.id, kids, Boolean(t.orchestrate) && status === 'working')}
          {t.orchestrate && !child && wakeButton(t.id, !!t.wake_on_child_done)}
        </div>
        {stopConfirm(t.id, kids)}
        {note?.id === t.id && <p className="note mono">{note.text}</p>}
        {diffOpen === t.id && d?.diff && (
          <div className="fleet-diff">
            <div className="note mono">
              {d.diff.branch} · {d.diff.files.length} files{d.diff.uncommitted ? ` · ${d.diff.uncommitted} uncommitted` : ''}
            </div>
            <pre>{d.diff.diff || 'No changes yet.'}</pre>
          </div>
        )}
      </article>
    );
  };

  return (
    <section className="fleet" aria-label="Fleet">
      <header className="fleet-head">
        <h2>{mode === 'simple' ? 'All tasks' : 'Fleet · Needs you'}</h2>
        {cards.length > 0 && <span className="note">{`${shown.length} thread${shown.length === 1 ? '' : 's'}`}</span>}
        <button className="icon ghost" aria-label="Close the Fleet board" onClick={onClose}>
          ×
        </button>
      </header>
      {error && <div className="agent-error">{error}</div>}
      {orphans.map((o) => (
        <div key={o.id} className="fleet-lead" data-testid="fleet-lead">
          <div className="row fleet-actions">
            <span className="note">
              Lead {o.lead ? threadTitle(o.lead) : o.id} ({o.lead?.status ?? 'not listed'}) · {o.working} working thread{o.working === 1 ? '' : 's'}
            </span>
            {stopButton(o.id, o.working)}
            {o.lead?.orchestrate && wakeButton(o.id, !!o.lead.wake_on_child_done)}
          </div>
          {stopConfirm(o.id, o.working)}
        </div>
      ))}
      {cards.length === 0 && orphans.length === 0 && !error && (
        <div className="fleet-empty">
          <span className="fleet-empty-mark" aria-hidden="true">
            <Coffee size={28} />
          </span>
          <b>All quiet</b>
          <span>No thread needs you or works now.</span>
          <span>Start one with + in the agent panel, or from a card on the chart.</span>
        </div>
      )}
      <div className="fleet-grid">
        {cards.map((c) => (
          <div key={c.thread.id} className="fleet-stack">
            {card(c.thread, false)}
            {c.children.map((ch) => card(ch, true))}
          </div>
        ))}
      </div>
    </section>
  );
}
