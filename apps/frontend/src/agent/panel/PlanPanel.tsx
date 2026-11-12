import type { PlanProposal } from '../../api/types.js';
import { planAskText, planHeader } from './panelLogic.js';

interface Props {
  proposal: PlanProposal;
  /** Plan mode is on: the plan waits for the user's approval. */
  waiting: boolean;
  /** A request or a run is in progress: Approve is off. */
  locked: boolean;
  /** The picked step (1-based); `null` = none. */
  step: number | null;
  /** Picks a step and shows it on the chart; `null` shows the whole plan. */
  onStep: (step: number | null) => void;
  onApprove: () => void;
  /** Puts a request for a change in the composer. */
  onAsk: (text: string) => void;
}

/** The agent's plan (`propose_plan`) above the composer: its steps with their files, and
 * while plan mode is on, Approve and Ask for changes. A click on a step shows it on the
 * chart (Plan lens). */
export function PlanPanel({ proposal, waiting, locked, step, onStep, onApprove, onAsk }: Props) {
  return (
    <details className="agent-plan" open>
      <summary>{planHeader(proposal, waiting)}</summary>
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
                  <span className="plan-files">
                    {item.kind}: {item.files.join(', ')}
                  </span>
                </span>
              </button>
            </li>
          );
        })}
      </ol>
      {proposal.verify && <p className="plan-verify">Verify: {proposal.verify}</p>}
      {waiting && (
        <div className="row">
          <button
            className="sm primary"
            disabled={locked}
            title="Turn plan mode off, make the steps the todo list, and tell the agent to carry out the plan"
            onClick={onApprove}
          >
            Approve and run
          </button>
          <button className="sm" title="Write what to change; the agent proposes the plan again" onClick={() => onAsk(planAskText(step))}>
            Ask for changes
          </button>
          <button className="sm" title="Show the plan on the chart" onClick={() => onStep(null)}>
            Show on chart
          </button>
        </div>
      )}
    </details>
  );
}
