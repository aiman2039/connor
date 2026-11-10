import type { AgentDecision, AgentThreadView } from '../../api/types.js';
import { alwaysLabel, describeApproval } from '../agentView.js';

interface Props {
  thread: AgentThreadView;
  busy: string;
  decide: (decision: AgentDecision) => void;
  open: (id: string) => Promise<void>;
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
