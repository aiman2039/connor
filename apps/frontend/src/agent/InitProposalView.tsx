import { useEffect } from 'react';

import { diffLineClass } from './agentView.js';
import type { SpecProposal } from '../commands/setupCommands.js';

interface Props {
  proposal: SpecProposal;
  busy: boolean;
  onApply: () => void;
  onClose: () => void;
}

/** `/init` on an existing `.connor.md`: the model's proposal as a diff. Nothing is written before Apply. */
export function InitProposalView({ proposal, busy, onApply, onClose }: Props) {
  // Escape discards, unless the user is typing.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT')) return;
      onClose();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onClose]);

  const lines = proposal.diff.split('\n');
  if (lines[lines.length - 1] === '') lines.pop();
  return (
    <div className="agent-center" data-testid="init-proposal">
      <div className="agent-center-bar">
        <button className="icon ghost" title="Discard (Esc)" aria-label="Discard the proposal" onClick={onClose}>
          ✕
        </button>
        <strong>/init proposal</strong>
        <span className="chip mono">{proposal.file}</span>
        <span className="muted">
          The ```connor block stays as it is{proposal.addedUses.length ? `; missing real uses added: ${proposal.addedUses.join(', ')}` : ''}.
        </span>
        <span className="agent-center-thread">
          <button className="primary" disabled={busy} onClick={onApply}>
            Apply
          </button>{' '}
          <button className="ghost" disabled={busy} onClick={onClose}>
            Discard
          </button>
        </span>
      </div>
      <div className="agent-diff-text" role="region" aria-label="Proposed diff">
        <pre>
          {lines.map((line, j) => (
            <span key={j} className={`diff-${diffLineClass(line) || 'ctx'}`}>
              {line}
              {'\n'}
            </span>
          ))}
        </pre>
      </div>
    </div>
  );
}
