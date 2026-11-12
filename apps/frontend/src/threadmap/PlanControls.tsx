import { useEffect, useState } from 'react';
import { api } from '../api/api.js';
import type { AgentThreadHeader, PlanProposal } from '../api/types.js';
import { Select } from '../ui/Select.js';
import { planStepOptions, type PlanMapData } from './planMap.js';

interface Props {
  /** The active thread's plan; `null` = no thread, or the thread has no plan. */
  proposal: PlanProposal | null;
  /** The picked step (1-based); `null` = all steps. */
  step: number | null;
  onStep: (step: number | null) => void;
}

/** Plan row of the overlay panel: the plan's title and its step list. */
export function PlanControls({ proposal, step, onStep }: Props) {
  if (!proposal) {
    return (
      <>
        <span className="overlay-label">Plan</span>
        <span className="overlay-note">No plan on the open thread. Turn plan mode on (`/plan`) and ask the agent for a plan.</span>
      </>
    );
  }
  return (
    <>
      <span className="overlay-label">Plan</span>
      <span className="overlay-note" title={proposal.verify ? `${proposal.title}. Verify: ${proposal.verify}` : proposal.title}>
        {proposal.title}
      </span>
      <span className="overlay-label">Step</span>
      <Select
        value={step === null ? '' : String(step)}
        title="Show one step of the plan on the chart: the cards it touches stay, the others fade"
        aria-label="Plan step"
        options={planStepOptions(proposal)}
        onChange={(value) => onStep(value ? Number(value) : null)}
      />
    </>
  );
}

/** Loads the plan of thread `id`; `null` while none is picked or the thread has no plan.
 *  A new save of the thread (`last_ms`) reloads it. */
export function usePlanMapData(id: string, threads: readonly AgentThreadHeader[], nonce = 0): PlanMapData | null {
  const [loaded, setLoaded] = useState<{ id: string; data: PlanMapData | null } | null>(null);
  const lastMs = threads.find((t) => t.id === id)?.last_ms;
  useEffect(() => {
    if (!id) {
      setLoaded(null);
      return;
    }
    let live = true;
    void api
      .agentThread(id)
      .then((thread) => {
        if (live) setLoaded({ id, data: thread.proposal ? { scope: thread.scope ?? null, proposal: thread.proposal } : null });
      })
      .catch(() => {
        if (live) setLoaded({ id, data: null });
      });
    return () => {
      live = false;
    };
  }, [id, lastMs, nonce]);
  return loaded && loaded.id === id ? loaded.data : null;
}
