import { createContext, useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { SpecProposal } from '../api/types.js';
import { Select } from '../ui/Select.js';
import { findingLine, previewText, type SpecDraft, type SpecEdit } from './specEdit.js';

/** The class of one unified-diff line (the colors of the thread diff view). */
function lineClass(line: string): string {
  if (line.startsWith('+++') || line.startsWith('---')) return 'file';
  if (line.startsWith('@@')) return 'hunk';
  if (line.startsWith('+')) return 'add';
  return line.startsWith('-') ? 'del' : 'ctx';
}

/** Opens the rule-edit dialog; `null` outside the app (the buttons then hide). */
export const SpecEditContext = createContext<((draft: SpecDraft) => void) | null>(null);

interface Props {
  draft: SpecDraft;
  onClose: () => void;
  /** After the write: run the check again so the chart shows the new rule. */
  onApplied: (file: string) => void;
}

/** The reviewed diff of a rule edit: the `.connor.md` diff, what it tightens and weakens,
 *  and how the findings change. Nothing is written until Apply. */
export function SpecEditDialog({ draft, onClose, onApplied }: Props) {
  const [value, setValue] = useState('');
  const [edits, setEdits] = useState<SpecEdit[] | null>(draft.edits ?? null);
  const [proposal, setProposal] = useState<SpecProposal | null>(null);
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    if (!edits) return;
    let live = true;
    setBusy('Checking the edit…');
    setError('');
    api
      .proposeSpec(draft.component, edits)
      .then((p) => live && setProposal(p))
      .catch((e: unknown) => live && setError(e instanceof Error ? e.message : String(e)))
      .finally(() => live && setBusy(''));
    return () => {
      live = false;
    };
  }, [draft.component, edits]);

  async function apply() {
    if (!proposal || !edits) return;
    setBusy('Writing…');
    try {
      const done = await api.applySpec(draft.component, edits, proposal.base);
      onApplied(done.file);
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy('');
    }
  }

  const ask = draft.ask;
  // Closing without Apply undoes what started the draft (a dropped card snaps back).
  const cancel = () => {
    draft.onCancel?.();
    onClose();
  };
  return (
    <div className="agent-dialog-bg spec-dialog-bg" onClick={cancel}>
      <div className="agent-dialog spec-dialog" role="dialog" aria-label={draft.title} onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.key === 'Escape' && cancel()}>
        <h3>{draft.title}</h3>
        {ask && !edits && (
          <form
            className="field"
            onSubmit={(e) => {
              e.preventDefault();
              setEdits(ask.build(value));
            }}
          >
            <span>{ask.label}</span>
            {ask.choices ? (
              <Select value={value} aria-label={ask.label} options={[{ value: '', label: 'Pick…' }, ...ask.choices]} onChange={setValue} />
            ) : (
              <input autoFocus value={value} placeholder={ask.placeholder} onChange={(e) => setValue(e.target.value)} />
            )}
            <span>
              <button className="primary" type="submit" disabled={!ask.build(value)}>
                Preview
              </button>
            </span>
          </form>
        )}
        {busy && <p className="muted">{busy}</p>}
        {error && <p className="danger-text">{error}</p>}
        {proposal && (
          <>
            <div className="spec-rule-change">
              {proposal.tightens.length > 0 && <p className="spec-tightens">Tightens: {proposal.tightens.join('; ')}</p>}
              {proposal.weakens.length > 0 && <p className="spec-weakens">Weakens: {proposal.weakens.join('; ')}</p>}
              <p>{previewText(proposal.preview)}</p>
              <ul className="spec-preview-list">
                {proposal.preview.added.map((f, i) => (
                  <li key={`a${i}`} className="spec-added">+ {findingLine(f)}</li>
                ))}
                {proposal.preview.removed.map((f, i) => (
                  <li key={`r${i}`} className="spec-removed">− {findingLine(f)}</li>
                ))}
              </ul>
            </div>
            <div className="agent-diff-text" role="region" aria-label="Proposed diff">
              <pre>
                {proposal.diff.split('\n').map((line, j) => (
                  <span key={j} className={`diff-${lineClass(line)}`}>
                    {line}
                    {'\n'}
                  </span>
                ))}
              </pre>
            </div>
          </>
        )}
        <span>
          <button className="primary" disabled={!proposal || busy !== ''} onClick={() => void apply()}>
            Apply to {proposal?.file ?? '.connor.md'}
          </button>{' '}
          <button className="ghost" onClick={cancel}>
            Cancel
          </button>
        </span>
      </div>
    </div>
  );
}
