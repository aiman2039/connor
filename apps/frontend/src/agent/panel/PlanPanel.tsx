import { useState } from 'react';

import type { PlanProposal } from '../../api/types.js';
import { planAskText, planHeader } from './panelLogic.js';
import { addStep, moveStep, removeStep, setStepText, setTitle, stepFilesText } from './planEdit.js';

interface Props {
  /** The thread's plan; `null` = none yet (the empty state offers "Add a step"). */
  proposal: PlanProposal | null;
  /** Plan mode is on: the plan waits for the user's approval. */
  waiting: boolean;
  /** A request or a run is in progress: Approve and the edits are off. */
  locked: boolean;
  /** The picked step (1-based); `null` = none. */
  step: number | null;
  /** Picks a step and shows it on the chart; `null` shows the whole plan. */
  onStep: (step: number | null) => void;
  onApprove: () => void;
  /** Puts a request for a change in the composer. */
  onAsk: (text: string) => void;
  /** Saves the plan the user changed; `null` clears it. */
  onSave: (next: PlanProposal | null) => Promise<void>;
}

/** The thread's plan above the composer: the agent's (`propose_plan`) or the user's. The
 * user adds, edits, moves and removes steps (Edit plan), also before the agent wrote one;
 * a card's menu on the chart adds it to a step. A click on a step shows it on the chart
 * (Plan lens). While plan mode is on, or after the user changed the plan: Approve and run. */
export function PlanPanel({ proposal, waiting, locked, step, onStep, onApprove, onAsk, onSave }: Props) {
  const [editing, setEditing] = useState(false);
  const [saving, setSaving] = useState(false);
  const off = locked || saving;
  const save = (next: PlanProposal | null) => {
    setSaving(true);
    void onSave(next).finally(() => setSaving(false));
  };

  if (!proposal) {
    return (
      <details className="agent-plan" open>
        <summary>Plan: none yet</summary>
        <div className="plan-empty">
          <p>No plan yet. Write the steps yourself, or ask the agent to plan and it proposes them here.</p>
          <button
            className="sm primary"
            disabled={off}
            onClick={() => {
              setEditing(true);
              save(addStep(null));
            }}
          >
            Add a step
          </button>
          <button className="sm" title="Show the plan canvas: the chart with the Plan lens" onClick={() => onStep(null)}>
            Show on chart
          </button>
        </div>
      </details>
    );
  }

  const mine = Boolean(proposal.edited_by_user);
  return (
    <details className="agent-plan" open>
      <summary>
        {planHeader(proposal, waiting)}
        {mine && <span className="plan-mine" title="You wrote or changed this plan; your next message to the agent carries it"> · your changes, not sent yet</span>}
      </summary>
      {editing ? (
        <div className="plan-edit">
          <label className="plan-title-edit">
            <span>Title</span>
            <input
              key={proposal.title}
              defaultValue={proposal.title}
              disabled={off}
              aria-label="Plan title"
              onBlur={(e) => e.target.value.trim() !== proposal.title && save(setTitle(proposal, e.target.value))}
              onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
            />
          </label>
          <ol>
            {proposal.steps.map((item, index) => {
              const number = index + 1;
              return (
                <li key={`${number}-${item.text}`} className="plan-edit-row">
                  <span className="plan-step">{number}</span>
                  <span className="plan-text">
                    <input
                      defaultValue={item.text}
                      disabled={off}
                      aria-label={`Step ${number}`}
                      autoFocus={number === proposal.steps.length && item.text === 'New step'}
                      onFocus={(e) => item.text === 'New step' && e.target.select()}
                      onBlur={(e) => e.target.value.trim() !== item.text && save(setStepText(proposal, number, e.target.value))}
                      onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
                    />
                    <span className={`plan-files${item.files.length ? '' : ' none'}`}>{stepFilesText(item)}</span>
                  </span>
                  <span className="plan-edit-tools">
                    <button className="icon ghost" disabled={off || number === 1} title="Move up" aria-label={`Move step ${number} up`} onClick={() => save(moveStep(proposal, number, -1))}>
                      ↑
                    </button>
                    <button className="icon ghost" disabled={off || number === proposal.steps.length} title="Move down" aria-label={`Move step ${number} down`} onClick={() => save(moveStep(proposal, number, 1))}>
                      ↓
                    </button>
                    <button
                      className="icon ghost"
                      disabled={off}
                      title="Remove the step"
                      aria-label={`Remove step ${number}`}
                      onClick={() => {
                        const next = removeStep(proposal, number);
                        save(next.steps.length ? next : null);
                      }}
                    >
                      ×
                    </button>
                  </span>
                </li>
              );
            })}
          </ol>
          <div className="row">
            <button className="sm" disabled={off} onClick={() => save(addStep(proposal))}>
              Add a step
            </button>
            <button className="sm primary" onClick={() => setEditing(false)}>
              Done
            </button>
          </div>
        </div>
      ) : (
        <ol>
          {proposal.steps.map((item, index) => {
            const number = index + 1;
            const picked = step === number;
            return (
              <li key={number}>
                <button
                  type="button"
                  className={`plan-row${picked ? ' on' : ''}`}
                  aria-pressed={picked}
                  title={picked ? 'Show the whole plan on the chart' : 'Show this step on the chart'}
                  onClick={() => onStep(picked ? null : number)}
                >
                  <span className="plan-step">{number}</span>
                  <span className="plan-text">
                    {item.text}
                    <span className={`plan-files${item.files.length ? '' : ' none'}`}>{stepFilesText(item)}</span>
                  </span>
                </button>
              </li>
            );
          })}
        </ol>
      )}
      {proposal.verify && <p className="plan-verify">Verify: {proposal.verify}</p>}
      {!editing && (
        <div className="row">
          {(waiting || mine) && (
            <button
              className="sm primary"
              disabled={off}
              title="Turn plan mode off, make the steps the todo list, and tell the agent to carry out the plan"
              onClick={onApprove}
            >
              Approve and run
            </button>
          )}
          {waiting && (
            <button className="sm" title="Write what to change; the agent proposes the plan again" onClick={() => onAsk(planAskText(step))}>
              Ask for changes
            </button>
          )}
          <button className="sm" disabled={off} title="Add, change, move or remove steps yourself" onClick={() => setEditing(true)}>
            Edit plan
          </button>
          <button className="sm" title="Show the plan on the chart" onClick={() => onStep(null)}>
            Show on chart
          </button>
        </div>
      )}
    </details>
  );
}
