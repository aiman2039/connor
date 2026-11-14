import { Check } from 'lucide-react';
import { useState } from 'react';

import { Popover } from '../../ui/Popover.js';
import { describeError } from '../../ui/toasts.js';
import type { SetupStep } from '../setupSteps.js';

interface Props {
  steps: SetupStep[];
  /** Opens the page where the user connects an AI. */
  onConnect: () => void;
  /** Trusts the repo (POST /api/trust); resolves once it is recorded. */
  trust: () => Promise<void>;
}

/** Simple mode's "Finish setup · n of 4": what is still missing before the agent can work,
 *  each with the one button that fixes it. Hidden once every step is done. */
export function SetupChecklist({ steps, onConnect, trust: trustRepo }: Props) {
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const done = steps.filter((s) => s.done).length;
  if (done === steps.length) return null;

  const trust = async () => {
    setBusy(true);
    setError('');
    try {
      await trustRepo();
      setConfirming(false);
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Popover label={`Finish setup · ${done} of ${steps.length}`} className="setup-checklist" title="What Connor still needs before the agent can work" alignRight>
      <div className="setup-meter" aria-hidden="true">
        <i style={{ width: `${(done / steps.length) * 100}%` }} />
      </div>
      <ol className="setup-steps">
        {steps.map((s, i) => (
          <li key={s.id} className={s.done ? 'done' : ''}>
            <span className="setup-num">{s.done ? <Check size={12} aria-hidden="true" /> : i + 1}</span>
            <span className="setup-text">
              <b>{s.title}</b>
              <small>{s.detail}</small>
            </span>
            {s.action === 'connect' && (
              <button type="button" className="sm primary" onClick={onConnect}>
                Connect
              </button>
            )}
            {s.action === 'trust' && !confirming && (
              <button type="button" className="sm" onClick={() => setConfirming(true)}>
                Allow
              </button>
            )}
          </li>
        ))}
      </ol>
      {confirming && (
        <div className="setup-confirm" role="alertdialog" aria-label="Allow Connor to run this project's code">
          <p>Connor will run this project's tests, hooks and tools on this computer. Only allow it for a project you trust.</p>
          <div className="row">
            <button type="button" className="sm primary" disabled={busy} onClick={() => void trust()}>
              {busy ? 'Allowing…' : 'Yes, allow'}
            </button>
            <button type="button" className="sm" onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {error && <p className="setup-error">{error}</p>}
    </Popover>
  );
}
