import { useEffect, useState } from 'react';

import type { CommandRule, PermissionsView, RuleAction } from '../api/generated.js';
import { connorApi, type ScopeGrant, type ScopeView } from '../commands/connorCommands.js';
import { Select } from '../ui/Select.js';
import { describeError } from '../ui/toasts.js';
import { ACTION_LABELS, modeSourceText, moveRule, permissionsApi, replaceRule, ruleProblem } from './permissions.js';

interface Props {
  /** The open thread, for its "allow always" grants; absent = no thread open. */
  threadId?: string | null;
  /** The permissions at first (tests); absent = loaded from the server. */
  initial?: PermissionsView;
  /** The open thread's grants at first (tests). */
  initialGrants?: ScopeView;
}

const ACTIONS: RuleAction[] = ['allow', 'ask', 'deny'];
const ACTION_OPTIONS = ACTIONS.map((value) => ({ value, label: ACTION_LABELS[value] }));

/** Settings > Permissions (#848): the default for commands, the user's rules, and the open
 * thread's "allow always" grants. Saved in `~/.connor/permissions.jsonc`, never in the repo. */
export function PermissionsSection({ threadId, initial, initialGrants }: Props) {
  const [view, setView] = useState<PermissionsView | null>(initial ?? null);
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  /** The rule being edited (`-1` = a new one), or `null` = no form. */
  const [editing, setEditing] = useState<number | null>(null);
  const [form, setForm] = useState<CommandRule>({ match: '', action: 'ask' });

  useEffect(() => {
    if (initial) return;
    permissionsApi
      .get()
      .then(setView)
      .catch((err) => setMessage({ text: describeError(err), bad: true }));
  }, []);

  const save = async (body: { mode?: string; rules?: CommandRule[] }, done: string) => {
    setBusy(true);
    try {
      setView(await permissionsApi.save(body));
      setMessage({ text: done, bad: false });
      return true;
    } catch (err) {
      setMessage({ text: describeError(err), bad: true });
      return false;
    } finally {
      setBusy(false);
    }
  };

  if (!view) {
    return (
      <div className="card permissions" data-testid="permissions">
        <h3>Permissions</h3>
        <p className={message?.bad ? 'schedule-error' : 'muted'}>{message?.text ?? 'Loading permissions…'}</p>
      </div>
    );
  }

  const rules = view.rules;
  const problem = editing === null ? null : ruleProblem(rules, form.match, editing < 0 ? null : editing);
  const saveForm = async () => {
    const rule = { match: form.match.trim(), action: form.action };
    const next = editing !== null && editing >= 0 ? replaceRule(rules, editing, rule) : [...rules, rule];
    if (await save({ rules: next }, editing !== null && editing >= 0 ? `Saved the rule for ${rule.match}` : `Added a rule for ${rule.match}`)) setEditing(null);
  };

  return (
    <div className="card permissions" data-testid="permissions">
      <h3>
        Permissions <span>What the agent may do without asking you</span>
      </h3>

      <div className="permissions-block">
        <b>When the agent wants to run a command</b>
        <div className="seg" role="radiogroup" aria-label="Default for commands">
          {(['auto', 'ask'] as const).map((mode) => (
            <button
              key={mode}
              type="button"
              role="radio"
              aria-checked={view.mode === mode}
              className={view.mode === mode ? 'on' : ''}
              disabled={busy || view.mode === mode}
              onClick={() => void save({ mode }, mode === 'auto' ? 'Commands now run without asking' : 'Commands now ask you first')}
            >
              {mode === 'auto' ? 'Run without asking' : 'Ask me first'}
            </button>
          ))}
        </div>
        <p className="muted">
          {modeSourceText(view)}
          {view.modeOverridden ? ` A change here is saved but does not apply now: ${view.modeOverridden}.` : ''}
        </p>
        <p className="muted">
          Commands run in a sandbox. Some things always ask, whatever you pick: plan mode, changes to the files that define the rules (such as{' '}
          <code>.connor.md</code>), a command that must leave the sandbox, and the check at the end of a turn.
        </p>
      </div>

      <div className="permissions-block">
        <b>Your rules</b>
        <p className="muted">The first rule that matches a command decides, before the default. A rule matches a command that starts with its words.</p>
        {view.error && <p className="schedule-error">{view.error}. Until it is fixed, every command asks.</p>}
        {view.builtinAsk.length > 0 && (
          <p className="muted" title={view.builtinAsk.join(', ')}>
            Built in: installing packages always asks first ({view.builtinAsk.slice(0, 3).join(', ')} and {view.builtinAsk.length - 3} more), because it downloads code. An “Allow” rule for the command
            turns that off.
          </p>
        )}
        {rules.length === 0 && <p className="muted">No rules yet. “Always allow” or “Always deny” on a permission prompt adds one.</p>}
        {rules.length > 0 && (
          <ol className="permission-rules" aria-label="Command rules">
            {rules.map((rule, i) => (
              <li key={`${i}-${rule.match}`} className="schedule-row" data-testid="permission-rule">
                <div>
                  <span className="mono">{rule.match}</span> <span className={`chip permission-${rule.action}`}>{ACTION_LABELS[rule.action]}</span>
                </div>
                <div className="schedule-actions">
                  <button type="button" className="sm" aria-label={`Move ${rule.match} up`} disabled={busy || i === 0} onClick={() => void save({ rules: moveRule(rules, i, -1) }, 'Moved')}>
                    ↑
                  </button>
                  <button
                    type="button"
                    className="sm"
                    aria-label={`Move ${rule.match} down`}
                    disabled={busy || i === rules.length - 1}
                    onClick={() => void save({ rules: moveRule(rules, i, 1) }, 'Moved')}
                  >
                    ↓
                  </button>
                  <button
                    type="button"
                    className="sm"
                    disabled={busy}
                    onClick={() => {
                      setEditing(i);
                      setForm(rule);
                    }}
                  >
                    Edit
                  </button>
                  <button type="button" className="danger sm" disabled={busy} onClick={() => void save({ rules: replaceRule(rules, i, null) }, `Removed the rule for ${rule.match}`)}>
                    Remove
                  </button>
                </div>
              </li>
            ))}
          </ol>
        )}
        {editing === null ? (
          <button
            type="button"
            className="sm"
            disabled={busy}
            onClick={() => {
              setEditing(-1);
              setForm({ match: '', action: 'ask' });
            }}
          >
            Add rule
          </button>
        ) : (
          <div className="schedule-form">
            <label className="schedule-field">
              <span>Command</span>
              <input value={form.match} placeholder="git push" onChange={(e) => setForm({ ...form, match: e.target.value })} />
            </label>
            <div className="schedule-field">
              <span>Then</span>
              <Select<RuleAction> aria-label="What the rule does" value={form.action} options={ACTION_OPTIONS} onChange={(action) => setForm({ ...form, action })} />
            </div>
            {problem && form.match && <p className="schedule-error">{problem}</p>}
            <div className="schedule-actions">
              <button type="button" className="sm" disabled={busy || problem !== null} onClick={() => void saveForm()}>
                {editing >= 0 ? 'Save' : 'Add'}
              </button>
              <button type="button" className="sm" disabled={busy} onClick={() => setEditing(null)}>
                Cancel
              </button>
            </div>
          </div>
        )}
      </div>

      <ThreadGrants threadId={threadId} initial={initialGrants} />

      {message && <p className={message.bad ? 'schedule-error' : 'muted'}>{message.text}</p>}
      <p className="muted">
        Saved for you on this computer in <code>{view.file}</code>, never in the repo.
      </p>
    </div>
  );
}

/** The open thread's "allow always" grants, each with Revoke. */
function ThreadGrants({ threadId, initial }: { threadId?: string | null; initial?: ScopeView }) {
  const [view, setView] = useState<ScopeView | null>(initial ?? null);
  const [error, setError] = useState('');
  const [revoking, setRevoking] = useState('');

  useEffect(() => {
    if (initial || !threadId) return;
    setView(null);
    connorApi
      .grants(threadId)
      .then(setView)
      .catch((e) => setError(describeError(e)));
  }, [threadId]);

  const revoke = async (grant: ScopeGrant) => {
    if (!threadId) return;
    setRevoking(grant.value);
    setError('');
    try {
      setView(await connorApi.revokeGrant(threadId, grant));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setRevoking('');
    }
  };

  return (
    <div className="permissions-block">
      <b>Allowed in the open thread</b>
      {!threadId && !initial ? (
        <p className="muted">Open a thread to see what “allow always” remembered for it.</p>
      ) : !view ? (
        <p className={error ? 'schedule-error' : 'muted'}>{error || 'Loading…'}</p>
      ) : view.grants.length === 0 ? (
        <p className="muted">Nothing yet for this thread.</p>
      ) : (
        <ol className="connor-grants" aria-label="Allowed in the open thread">
          {view.grants.map((g) => (
            <li key={`${g.kind}-${g.value}`}>
              <span className="chip">{g.kind}</span>
              <span className="mono">{g.label}</span>
              <button type="button" className="sm" disabled={revoking !== ''} onClick={() => void revoke(g)}>
                {revoking === g.value ? 'Revoking…' : 'Revoke'}
              </button>
            </li>
          ))}
        </ol>
      )}
      {view && error && <p className="schedule-error">{error}</p>}
    </div>
  );
}
