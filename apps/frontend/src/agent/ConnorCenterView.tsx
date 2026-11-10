import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';

import { clip, requestOrigin } from './agentView.js';
import { connorApi, findingLocation, indexNote, requestHeadline, stepIndex, type ComponentCheck, type ConnorView, type ScopeGrant, type ScopeView } from '../commands/connorCommands.js';
import type { ReviewState } from '../commands/reviewCommands.js';
import { ReviewSection } from './ReviewCenterView.js';
import { describeError } from '../ui/toasts.js';
import type { AgentThreadView, ChangeRequest } from '../api/types.js';

interface Props {
  view: ConnorView;
  thread: AgentThreadView;
  /** Open change requests (the panel keeps the list). */
  requests: ChangeRequest[];
  busy: string;
  onAccept: (request: ChangeRequest) => void;
  onDismiss: (request: ChangeRequest) => void;
  /** Opens a file in the center editor at a line. */
  onOpenFile: (path: string, line: number) => void;
  /** A grant was revoked: the thread's scope may have changed. */
  onScopeChanged: () => void;
  onClose: () => void;
  /** `/review`: the running or finished review. */
  review?: ReviewState | null;
  /** `/review` "Send to agent". */
  onSendReview?: () => void;
}

const TITLES: Record<ConnorView['kind'], string> = {
  requests: 'Change requests',
  check: 'connor check',
  scope: 'Scope',
  review: 'Review',
};

/** `/requests`, `/check`, `/scope` and `/review` in the center pane. */
export function ConnorCenterView({ view, thread, requests, busy, onAccept, onDismiss, onOpenFile, onScopeChanged, onClose, review, onSendReview }: Props) {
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
    <div className="agent-center" data-connor-view={view.kind}>
      <div className="agent-center-bar">
        <button className="icon ghost" title="Back to the chart (Esc)" aria-label="Close" onClick={onClose}>
          ✕
        </button>
        <strong>{TITLES[view.kind]}</strong>
        <span className="muted agent-center-thread" title={thread.id}>
          {thread.goal || thread.id}
        </span>
      </div>
      <div className="agent-center-body">
        {view.kind === 'requests' && <RequestsView requests={requests} thread={thread} busy={busy} onAccept={onAccept} onDismiss={onDismiss} />}
        {view.kind === 'check' && <CheckView key={view.nonce} thread={thread} component={view.component} onOpenFile={onOpenFile} />}
        {view.kind === 'scope' && <ScopeSection key={view.nonce} thread={thread} onScopeChanged={onScopeChanged} />}
        {view.kind === 'review' && <ReviewSection review={review ?? null} thread={thread} busy={busy} onOpenFile={onOpenFile} onSend={() => onSendReview?.()} />}
      </div>
    </div>
  );
}

/** ↑↓ move, Enter acts, `d` dismisses; the list takes focus when it opens. */
function useListKeys(count: number, onEnter: (index: number) => void, onD?: (index: number) => void) {
  const [active, setActive] = useState(0);
  const ref = useRef<HTMLDivElement>(null);
  // Focus the list once it has rows (a check fills it after its run).
  const filled = count > 0;
  useEffect(() => {
    if (filled) ref.current?.focus();
  }, [filled]);
  const index = Math.min(active, Math.max(count - 1, 0));
  const onKeyDown = (e: ReactKeyboardEvent) => {
    if (count === 0) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setActive(stepIndex(index, e.key === 'ArrowDown' ? 1 : -1, count));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      onEnter(index);
    } else if (e.key === 'd' && onD) {
      e.preventDefault();
      onD(index);
    }
  };
  return { index, setActive, ref, onKeyDown };
}

function RequestsView({
  requests,
  thread,
  busy,
  onAccept,
  onDismiss,
}: {
  requests: ChangeRequest[];
  thread: AgentThreadView;
  busy: string;
  onAccept: (r: ChangeRequest) => void;
  onDismiss: (r: ChangeRequest) => void;
}) {
  const list = useListKeys(
    requests.length,
    (i) => !busy && requests[i] && onAccept(requests[i]),
    (i) => !busy && requests[i] && onDismiss(requests[i]),
  );
  return (
    <section className="agent-center-section">
      <h2>Change requests</h2>
      <p className="muted">
        Agents ask for changes in other components instead of editing across the boundary. Enter (or “Open as thread”) starts a new thread scoped to the component; <kbd>d</kbd> dismisses.
      </p>
      {requests.length === 0 ? (
        <p className="muted">No open change requests.</p>
      ) : (
        <div className="agent-requests connor-list" role="listbox" aria-label="Open change requests" tabIndex={0} ref={list.ref} onKeyDown={list.onKeyDown}>
          {requests.map((r, i) => (
            <div key={r.id} role="option" aria-selected={i === list.index} className={`agent-request${i === list.index ? ' active' : ''}`} onMouseEnter={() => list.setActive(i)}>
              <div className="agent-request-head">
                <span className="chip mono">{r.component}</span>
                <strong>{requestHeadline(r)}</strong>
                {r.from_thread === thread.id && <span className="muted">(from this thread)</span>}
              </div>
              {r.details && <div className="agent-request-details">{clip(r.details, 400)}</div>}
              <div className="row">
                <span className="muted">
                  {requestOrigin(r)} · id <span className="mono">{r.id}</span>
                </span>
                <button className="sm primary" disabled={!!busy} onClick={() => onAccept(r)}>
                  Open as thread
                </button>
                <button className="sm" disabled={!!busy} onClick={() => onDismiss(r)}>
                  Dismiss
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </section>
  );
}

function CheckView({ thread, component, onOpenFile }: { thread: AgentThreadView; component?: string; onOpenFile: (path: string, line: number) => void }) {
  const [result, setResult] = useState<ComponentCheck | null>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    connorApi
      .check(thread.scope, component, thread.id)
      .then((r) => live && setResult(r))
      .catch((e) => live && setError(describeError(e)));
    return () => {
      live = false;
    };
  }, [thread.scope, thread.id, component]);
  const findings = result?.diagnostics ?? [];
  const open = (i: number) => {
    const d = findings[i];
    if (d) onOpenFile(d.file, d.line ?? 1);
  };
  const list = useListKeys(findings.length, open);
  const stale = indexNote(result?.index);

  return (
    <section className="agent-center-section">
      <h2>connor check{result ? ` · ${result.component === '.' ? 'repo root' : result.component}` : ''}</h2>
      {error ? (
        <p className="agent-error">{error}</p>
      ) : !result ? (
        <p className="muted" role="status">
          Running connor check (all stages) for {component ? <code>{component}</code> : <>the component that holds <code>{thread.scope}</code></>}… The first run builds the code index and can take a while.
        </p>
      ) : (
        <>
          {stale && <p className="connor-stale">{stale}</p>}
          <p className="muted">
            {findings.length === 0 ? 'No findings.' : `${findings.length} finding(s) in this component and the components inside it. Enter opens the file at the line.`}
          </p>
          {findings.length > 0 && (
            <div className="connor-list connor-findings" role="listbox" aria-label="Findings" tabIndex={0} ref={list.ref} onKeyDown={list.onKeyDown}>
              {findings.map((d, i) => (
                <button
                  key={`${d.code}-${d.file}-${d.line}-${i}`}
                  role="option"
                  aria-selected={i === list.index}
                  tabIndex={-1}
                  className={`connor-finding${i === list.index ? ' active' : ''}`}
                  onMouseEnter={() => list.setActive(i)}
                  onClick={() => open(i)}
                >
                  <span className="connor-finding-head">
                    <span className="chip mono">{d.code}</span>
                    <span className="mono">{findingLocation(d)}</span>
                  </span>
                  <span>{d.message}</span>
                  {d.help && <span className="muted">help: {d.help}</span>}
                </button>
              ))}
            </div>
          )}
        </>
      )}
    </section>
  );
}

function ScopeSection({ thread, onScopeChanged }: { thread: AgentThreadView; onScopeChanged: () => void }) {
  const [view, setView] = useState<ScopeView | null>(null);
  const [error, setError] = useState('');
  const [revoking, setRevoking] = useState('');
  useEffect(() => {
    connorApi
      .grants(thread.id)
      .then(setView)
      .catch((e) => setError(describeError(e)));
  }, [thread.id]);

  async function revoke(grant: ScopeGrant) {
    setRevoking(grant.value);
    setError('');
    try {
      setView(await connorApi.revokeGrant(thread.id, grant));
      onScopeChanged();
    } catch (e) {
      setError(describeError(e));
    } finally {
      setRevoking('');
    }
  }

  if (error && !view) return <p className="agent-error">{error}</p>;
  if (!view) return <p className="muted">Loading…</p>;
  return (
    <section className="agent-center-section connor-scope">
      <h2>
        Scope <code>{view.scope === '.' ? 'repo root' : view.scope}</code>
      </h2>
      {view.baseScope && (
        <p className="muted">
          Started as <code>{view.baseScope}</code>; “allow always” on writes widened it. Revoke a folder below to narrow it back.
        </p>
      )}
      <h3>Components, root → scope</h3>
      <ul className="connor-chain">
        {view.chain.map((link) => (
          <li key={link.folder}>
            <span className="mono">{link.folder === '.' ? 'repo root' : link.folder}</span>
            {(link.oneLiner || link.title) && <span className="muted"> — {link.oneLiner || link.title}</span>}
          </li>
        ))}
      </ul>
      <h3>Writes without asking</h3>
      <ul>
        {view.writable.map((w) => (
          <li key={w}>{w}</li>
        ))}
      </ul>
      <h3>Allowed always</h3>
      {error && <p className="agent-error">{error}</p>}
      {view.grants.length === 0 ? (
        <p className="muted">Nothing yet. “Allow always” on a permission prompt adds an entry here.</p>
      ) : (
        <ol className="connor-grants" aria-label="Allowed always">
          {view.grants.map((g) => (
            <li key={`${g.kind}-${g.value}`}>
              <span className="chip">{g.kind}</span>
              <span className="mono">{g.label}</span>
              <button className="sm" disabled={revoking !== ''} onClick={() => void revoke(g)}>
                {revoking === g.value ? 'Revoking…' : 'Revoke'}
              </button>
            </li>
          ))}
        </ol>
      )}
      <p className="muted">
        The scope widens only when you choose “allow always” on a write. <code>/scope revoke &lt;number&gt;</code> also forgets one.
      </p>
    </section>
  );
}
