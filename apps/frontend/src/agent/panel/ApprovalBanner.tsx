import type { AgentDecision, AgentThreadView } from '../../api/types.js';
import { alwaysLabel, describeApproval } from '../agentView.js';

interface Props {
  thread: AgentThreadView;
  busy: string;
  decide: (decision: AgentDecision) => void;
  open: (id: string) => Promise<void>;
}

/** A lead's `wait_threads` that a server restart interrupted (#657): nothing runs until Resume. */
export function InterruptedWaitBanner({ thread, busy, resume }: { thread: AgentThreadView; busy: string; resume: () => void }) {
  const wait = thread.interruptedWait;
  if (!wait || thread.running) return null;
  const left = wait.remainingSecs > 0 ? `${Math.ceil(wait.remainingSecs / 60)} min left` : 'its time is up';
  return (
    <div className="card approval-banner" role="status" aria-label="Interrupted wait">
      <h3>Interrupted wait — Resume?</h3>
      <p>
        A server restart stopped this lead while it waited on {wait.threads} thread{wait.threads === 1 ? '' : 's'} ({left}). Nothing runs until you resume; Resume waits again
        and then the lead goes on. A new message instead ends the wait.
      </p>
      <div className="row">
        <button className="primary" disabled={!!busy} onClick={resume}>
          Resume
        </button>
      </div>
    </div>
  );
}

/** The open thread's pending permission request: allow once, allow always, or deny. */
export function ApprovalBanner({ thread, busy, decide, open }: Props) {
  if (!thread.pending) return null;
  return (
    <div className="card approval-banner">
      <h3>Permission needed</h3>
      <p>{describeApproval(thread.pending)}</p>
      {thread.pendingChild && (
        <p className="muted">
          Asked by the delegated thread{' '}
          <button className="linkish" onClick={() => thread.pendingChild && void open(thread.pendingChild)}>
            {thread.pendingChild}
          </button>
          ; your decision continues it.
        </p>
      )}
      <div className="row">
        <button className="primary" disabled={!!busy && !thread.running} onClick={() => decide('allow_once')}>
          Allow once
        </button>
        <button disabled={!!busy && !thread.running} onClick={() => decide('allow_always')}>
          {alwaysLabel(thread.pending)}
        </button>
        <button className="danger" disabled={!!busy && !thread.running} onClick={() => decide('deny')}>
          Deny
        </button>
      </div>
    </div>
  );
}
