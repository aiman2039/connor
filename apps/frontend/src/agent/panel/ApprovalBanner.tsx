import { useState } from 'react';

import type { AgentDecision, AgentThreadView, Approval } from '../../api/types.js';
import type { QuestionAnswer, RuleAction } from '../../api/generated.js';
import { addRule, ruleMatchFor } from '../../permissions/permissions.js';
import { describeError } from '../../ui/toasts.js';
import { alwaysLabel, describeApproval, describeApprovalPlain } from '../agentView.js';
import { useUiMode } from '../../ui/uiMode.js';

interface Props {
  thread: AgentThreadView;
  busy: string;
  decide: (decision: AgentDecision, answer?: QuestionAnswer) => void;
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

/** The open thread's pending permission request: allow once, allow always (this thread), or
 * deny. A command also gets "Always allow" / "Always deny", which save a rule for every
 * thread (#848, Settings > Permissions) and answer this request. */
export function ApprovalBanner({ thread, busy, decide, open }: Props) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const { mode } = useUiMode();
  if (!thread.pending) return null;
  if (thread.pending.kind === 'question') return <QuestionCard question={thread.pending} busy={(!!busy && !thread.running) || saving} decide={decide} />;
  if (mode === 'simple') {
    const plain = describeApprovalPlain(thread.pending);
    const off = !!busy && !thread.running;
    return (
      <div className="card approval-banner plain" role="alertdialog" aria-label={plain.title}>
        <h3>{plain.title}</h3>
        {plain.subject && <code className="approval-subject">{plain.subject}</code>}
        <p className="muted">{plain.effect}</p>
        <div className="row">
          <button className="primary" disabled={off} onClick={() => decide('allow_once')}>
            {plain.allow}
          </button>
          {plain.always && (
            <button disabled={off} onClick={() => decide('allow_always')}>
              {plain.always}
            </button>
          )}
          <button className="ghost" disabled={off} onClick={() => decide('deny')}>
            {plain.deny}
          </button>
        </div>
      </div>
    );
  }
  const match = ruleMatchFor(thread.pending);
  const disabled = (!!busy && !thread.running) || saving;
  const always = async (action: RuleAction) => {
    if (!match) return;
    setSaving(true);
    setError('');
    try {
      await addRule({ match, action });
      decide(action === 'allow' ? 'allow_once' : 'deny');
    } catch (err) {
      setError(describeError(err));
    } finally {
      setSaving(false);
    }
  };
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
        <button className="primary" disabled={disabled} onClick={() => decide('allow_once')}>
          Allow once
        </button>
        <button disabled={disabled} onClick={() => decide('allow_always')}>
          {alwaysLabel(thread.pending)}
        </button>
        {match && (
          <button disabled={disabled} title={`Save a rule: run \`${match}\` without asking, in every thread`} onClick={() => void always('allow')}>
            Always allow
          </button>
        )}
        <button className="danger" disabled={disabled} onClick={() => decide('deny')}>
          Deny
        </button>
        {match && (
          <button className="danger" disabled={disabled} title={`Save a rule: never run \`${match}\`, in every thread`} onClick={() => void always('deny')}>
            Always deny
          </button>
        )}
      </div>
      {match && <p className="muted">Always allow and Always deny save a rule for every thread; change it in Settings → Permissions.</p>}
      {error && <p className="schedule-error">{error}</p>}
    </div>
  );
}

/** The agent's `ask_user` question: pick a choice (and add a note when it allows one), or
 *  let the agent decide. The turn waits until one of the two. */
function QuestionCard({ question, busy, decide }: { question: Extract<Approval, { kind: 'question' }>; busy: boolean; decide: Props['decide'] }) {
  const [choice, setChoice] = useState<number | null>(null);
  const [note, setNote] = useState('');
  return (
    <div className="card approval-banner question-card" role="alertdialog" aria-label={question.question}>
      <h3>{question.question}</h3>
      <div className="question-choices" role="radiogroup" aria-label="Choices">
        {question.choices.map((c, i) => (
          <button key={i} type="button" role="radio" aria-checked={choice === i} className={`choice${choice === i ? ' on' : ''}`} onClick={() => setChoice(i)}>
            <strong>{c.label}</strong>
            {c.detail && <small>{c.detail}</small>}
          </button>
        ))}
      </div>
      {question.allow_note && (
        <textarea className="question-note" rows={2} value={note} placeholder="Add a note (optional)" aria-label="Note" onChange={(e) => setNote(e.target.value)} />
      )}
      <div className="row">
        <button className="primary" disabled={busy || choice === null} onClick={() => choice !== null && decide('allow_once', { choice, ...(note.trim() ? { note: note.trim() } : {}) })}>
          Send answer
        </button>
        <button className="ghost" disabled={busy} title="The agent picks and says what it chose" onClick={() => decide('deny')}>
          Let the agent decide
        </button>
      </div>
    </div>
  );
}
