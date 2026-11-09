import { useEffect, useState } from 'react';

import { api } from '../api/api.js';
import { statusRows } from '../commands/modelCommands.js';
import { describeError } from '../ui/toasts.js';
import type { AgentThreadView, ThreadStatus } from '../api/types.js';

/** `/status` (`/usage`, `/cost`): the thread's model, effort, tokens, sandbox and MCP servers. */
export function AgentStatusView({ thread }: { thread: AgentThreadView }) {
  const [status, setStatus] = useState<ThreadStatus | null>(null);
  const [error, setError] = useState('');

  // A new thread view (after a run, a model or effort change) reloads the status.
  useEffect(() => {
    let live = true;
    api
      .agentStatus(thread.id)
      .then((s) => {
        if (!live) return;
        setStatus(s);
        setError('');
      })
      .catch((e) => live && setError(describeError(e)));
    return () => {
      live = false;
    };
  }, [thread]);

  if (error) return <div className="muted">Could not load the status: {error}</div>;
  if (!status || status.threadId !== thread.id) return <div className="muted">Loading…</div>;
  return (
    <section className="agent-center-section agent-status">
      <h2>Status</h2>
      <p className="muted">
        Token totals sum every model call of this thread. Change the model with <code>/model</code> and the effort with <code>/effort</code>.
      </p>
      <table className="agent-center-table">
        <tbody>
          {statusRows(status).map(([label, value]) => (
            <tr key={label}>
              <td>{label}</td>
              <td className="mono">{value}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {status.notes.map((n) => (
        <p key={n} className="muted">
          {n}
        </p>
      ))}
    </section>
  );
}
