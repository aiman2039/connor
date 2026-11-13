import { useEffect, useState } from 'react';

import type { PlanProposal } from '../../api/types.js';
import { Icon } from '../../ui/Icon.js';
import { addParallelStep, addStep, boardSummary, linkText, moveStep, ownOrder, removeLink, removeStep, removeStepPath, setStepText, setTitle, setVerify, waitsFor } from './planEdit.js';

interface Props {
  /** The open thread's plan; `null` = none yet. */
  proposal: PlanProposal | null;
  /** A thread is open: a plan needs one. */
  hasThread: boolean;
  /** The open thread's name: Approve and run sends there. */
  threadName?: string | null;
  /** The picked step (1-based); `null` = none. A click on a chart card adds it to this step. */
  step: number | null;
  onStep: (step: number | null) => void;
  /** Saves the changed plan on the thread. */
  onSave: (next: PlanProposal, done?: string) => void;
  /** Turns plan mode off and tells the agent to carry out the plan. */
  onApprove: () => void;
  /** Shows what approving passes to the agent. */
  onPreview: () => void;
  /** Puts a request to improve the plan in the composer. */
  onAsk: () => void;
  /** The plan names paths but none is on the level of the chart shown: go to the top. */
  onTopLevel: (() => void) | null;
  /** A run or a request is in progress: no edits, no approval. */
  locked: boolean;
  /** The plan is on its own canvas: a step's parts are added on the chart, which this opens. */
  onPickParts?: ((step: number) => void) | null;
}

/** The plan board beside the plan canvas (the Plan tab): write a plan from nothing. Type a
 * step, pick it, and click the cards it touches on the chart; then Approve and run, or ask
 * the agent to improve it. The agent's own plan (`propose_plan`) shows here too. */
export function PlanBoard({ proposal, hasThread, threadName = null, step, onStep, onSave, onApprove, onPreview, onAsk, onTopLevel, locked, onPickParts = null }: Props) {
  const [draft, setDraft] = useState('');
  const [title, setTitleDraft] = useState(proposal?.title ?? '');
  const [verify, setVerifyDraft] = useState(proposal?.verify ?? '');
  useEffect(() => setTitleDraft(proposal?.title ?? ''), [proposal?.title]);
  useEffect(() => setVerifyDraft(proposal?.verify ?? ''), [proposal?.verify]);

  if (!hasThread) {
    return (
      <aside className="plan-board" aria-label="Plan">
        <div className="plan-board-top">
          <h3>Plan</h3>
          <p className="plan-board-empty">Open or start an agent thread first. A plan belongs to a thread.</p>
        </div>
      </aside>
    );
  }

  const steps = proposal?.steps ?? [];
  const add = () => {
    const text = draft.trim();
    if (!text) return;
    onSave(addStep(proposal, text), `Added step ${steps.length + 1}`);
    onStep(steps.length + 1);
    setDraft('');
  };

  return (
    <aside className="plan-board" aria-label="Plan">
      <div className="plan-board-top">
      <div className="plan-board-head">
        <h3>Plan</h3>
        <span className="plan-board-count">{boardSummary(proposal)}</span>
      </div>
      {proposal && (
        <input
          className="plan-board-title"
          value={title}
          aria-label="Plan name"
          placeholder="Name this plan"
          disabled={locked}
          onChange={(e) => setTitleDraft(e.target.value)}
          onBlur={() => title.trim() && title.trim() !== proposal.title && onSave(setTitle(proposal, title))}
          onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
        />
      )}
      </div>

      {/* The steps scroll; the add field and the actions stay at the bottom, like the chat composer. */}
      <div className="plan-board-scroll">
      {steps.length === 0 && (
        <p className="plan-board-empty">
          Start here: write the first step below, for example <i>“Add a login page”</i>. Then click the cards it changes on the chart. You can also ask the agent to write the plan in the chat.
        </p>
      )}

      <ol className="plan-board-steps">
        {steps.map((item, index) => {
          const number = index + 1;
          const picked = step === number;
          return (
            <li key={number} className={picked ? 'on' : ''}>
              <button type="button" className="plan-step" aria-pressed={picked} title={picked ? 'Show the whole plan' : 'Pick this step: a click on a card adds it here'} onClick={() => onStep(picked ? null : number)}>
                {number}
              </button>
              <div className="plan-board-body">
                <StepText text={item.text} disabled={locked} label={`Step ${number}`} onSave={(text) => onSave(setStepText(proposal as PlanProposal, number, text))} />
                {ownOrder(item, number) && (
                  <span className="plan-board-order">{waitsFor(item, number).length ? `after ${waitsFor(item, number).join(', ')}` : 'starts at once'}</span>
                )}
                <div className="plan-board-paths">
                  {item.files.map((path) => (
                    <span key={path} className="plan-path" title={path}>
                      {path}
                      <button type="button" aria-label={`Remove ${path} from step ${number}`} disabled={locked} onClick={() => onSave(removeStepPath(proposal as PlanProposal, number, path))}>
                        ×
                      </button>
                    </span>
                  ))}
                  {item.files.length === 0 &&
                    (onPickParts ? (
                      <button type="button" className="linkish plan-board-hint" onClick={() => onPickParts(number)}>
                        No parts yet: add them on the chart
                      </button>
                    ) : (
                      <span className="plan-board-hint">{picked ? 'Now click the cards this step changes.' : 'No parts yet: pick this step, then click cards.'}</span>
                    ))}
                </div>
              </div>
              <span className="plan-board-row-actions">
                <button
                  type="button"
                  className="ghost"
                  aria-label={`Add a step parallel with step ${number}`}
                  title="Add a parallel step: runs beside this one"
                  disabled={locked}
                  onClick={() => {
                    onSave(addParallelStep(proposal as PlanProposal, number), `Added step ${number + 1}, parallel with step ${number}`);
                    onStep(number + 1);
                  }}
                >
                  <Icon name="fork" />
                </button>
                <button type="button" className="ghost" aria-label={`Move step ${number} up`} title="Move up" disabled={locked || number === 1} onClick={() => onSave(moveStep(proposal as PlanProposal, number, -1))}>
                  ↑
                </button>
                <button type="button" className="ghost" aria-label={`Move step ${number} down`} title="Move down" disabled={locked || number === steps.length} onClick={() => onSave(moveStep(proposal as PlanProposal, number, 1))}>
                  ↓
                </button>
                <button
                  type="button"
                  className="ghost"
                  aria-label={`Remove step ${number}`}
                  title="Remove this step"
                  disabled={locked}
                  onClick={() => {
                    onSave(removeStep(proposal as PlanProposal, number), `Removed step ${number}`);
                    onStep(null);
                  }}
                >
                  ✕
                </button>
              </span>
            </li>
          );
        })}
      </ol>

      {proposal && (proposal.links ?? []).length > 0 && (
        <ul className="plan-board-links" aria-label="Arrows">
          {(proposal.links ?? []).map((link, i) => (
            <li key={i} className={link.to < link.from ? 'back' : ''}>
              <span>{linkText(link)}</span>
              <button type="button" className="ghost" aria-label={`Remove arrow ${link.from} to ${link.to}`} disabled={locked} onClick={() => onSave(removeLink(proposal, i), 'Arrow removed')}>
                ✕
              </button>
            </li>
          ))}
        </ul>
      )}

      {step !== null && steps[step - 1] && !onPickParts && <p className="plan-board-hint">Step {step} is picked. Click a card on the chart to add it to this step, or to take it out.</p>}
      {onTopLevel && (
        <button type="button" className="sm" onClick={onTopLevel} title="The plan has no card on this level of the chart">
          Show the plan’s cards (top level)
        </button>
      )}
      </div>

      <div className="plan-board-foot">
      <form
        className="plan-board-add"
        onSubmit={(e) => {
          e.preventDefault();
          add();
        }}
      >
        <input value={draft} aria-label="New step" placeholder={steps.length === 0 ? 'Write the first step…' : 'Add a step…'} disabled={locked} onChange={(e) => setDraft(e.target.value)} />
        <button type="submit" className="plan-add-button" disabled={locked || !draft.trim()} title="Add the step (Enter)" aria-label="Add step">
          +
        </button>
      </form>

      {proposal && steps.length > 0 && (
        <>
          <label className="plan-board-verify">
            <span>Check</span>
            <input
              value={verify}
              placeholder="How to check it worked, e.g. run the tests (optional)"
              disabled={locked}
              onChange={(e) => setVerifyDraft(e.target.value)}
              onBlur={() => verify.trim() !== proposal.verify && onSave(setVerify(proposal, verify))}
              onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
            />
          </label>
          {threadName && (
            <p className="plan-board-thread">
              Runs in thread <b>{threadName}</b>
            </p>
          )}
          <div className="plan-board-actions">
            <button type="button" className="plan-action primary" disabled={locked} title="Tell the agent to carry out this plan" onClick={onApprove}>
              <span aria-hidden="true">▶</span> Approve and run
            </button>
            <button type="button" className="plan-action" title="See exactly what the agent gets when you approve" onClick={onPreview}>
              Preview
            </button>
            <button type="button" className="plan-action" disabled={locked} title="Ask the agent to check and improve this plan before it runs" onClick={onAsk}>
              <span aria-hidden="true">✦</span> Improve with agent
            </button>
          </div>
        </>
      )}
      {step !== null && (
        <button type="button" className="linkish plan-board-all" onClick={() => onStep(null)}>
          Show all steps
        </button>
      )}
      </div>
    </aside>
  );
}

/** One step's text: edited in place, saved when the field loses focus or on Enter. */
function StepText({ text, disabled, label, onSave }: { text: string; disabled: boolean; label: string; onSave: (text: string) => void }) {
  const [value, setValue] = useState(text);
  useEffect(() => setValue(text), [text]);
  return (
    <input
      className="plan-board-text"
      value={value}
      aria-label={label}
      disabled={disabled}
      onChange={(e) => setValue(e.target.value)}
      onBlur={() => (value.trim() && value.trim() !== text ? onSave(value) : setValue(text))}
      onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
    />
  );
}
