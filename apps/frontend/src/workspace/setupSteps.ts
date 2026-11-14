import { mainThreadStart } from '../api/agentModels.js';
import type { AgentModels } from '../api/types.js';
import type { HealthState } from './useHealth.js';

/** One step of getting a project ready, as Simple mode's checklist shows it. */
export interface SetupStep {
  id: 'project' | 'map' | 'ai' | 'trust';
  title: string;
  detail: string;
  done: boolean;
  /** What the step's button does; none when it needs no action from the user. */
  action: 'connect' | 'trust' | null;
}

/** The gate is off because the repo is not trusted (not because the user turned it off). */
export function untrusted(gateOff: string | null): boolean {
  return !!gateOff && /not trusted/i.test(gateOff);
}

/** The signed-in CLI a new task starts on when no API model has a key (as the main
 *  thread picks it): the health reply's model is the API model only, so it says "no model". */
export function readyCli(models: AgentModels | null | undefined): string | null {
  if (!models) return null;
  const start = mainThreadStart(models);
  return start.kind === 'cli' ? start.name || start.choice.provider : null;
}

/** The setup steps from the health reply, the agent models and the graph source. */
export function setupSteps({ healthState, gateOff, source, models }: { healthState: HealthState; gateOff: string | null; source: string; models?: AgentModels | null }): SetupStep[] {
  const reachable = healthState !== '' && healthState !== 'down' && healthState !== 'auth';
  const cli = readyCli(models);
  const noAi = healthState === 'no-model' && !cli;
  return [
    { id: 'project', title: 'Project opened', detail: reachable ? 'Connor is reading this project' : 'Waiting for the Connor server', done: reachable, action: null },
    { id: 'map', title: 'Project map built', detail: source ? 'The parts of the project are on the map' : 'Scanning the project…', done: !!source, action: null },
    {
      id: 'ai',
      title: 'Connect an AI',
      detail: noAi ? 'Use your Claude or ChatGPT subscription, or paste a key' : cli && healthState === 'no-model' ? `Using ${cli}` : 'An AI is connected',
      done: reachable && !noAi,
      action: noAi ? 'connect' : null,
    },
    {
      id: 'trust',
      title: 'Let Connor run tests here',
      detail: untrusted(gateOff) ? "Needed to check the agent's work. You can turn it off later." : 'Connor may run this project’s tests and tools',
      done: reachable && !untrusted(gateOff),
      action: untrusted(gateOff) ? 'trust' : null,
    },
  ];
}

/** A notice that only says the repo is not trusted yet: the checklist says it instead. */
export function untrustedNotice(text: string): boolean {
  return /is not trusted|repo not trusted/i.test(text);
}
