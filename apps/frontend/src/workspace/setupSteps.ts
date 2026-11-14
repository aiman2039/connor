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

/** The setup steps from the health reply and the graph source. */
export function setupSteps({ healthState, gateOff, source }: { healthState: HealthState; gateOff: string | null; source: string }): SetupStep[] {
  const reachable = healthState !== '' && healthState !== 'down' && healthState !== 'auth';
  return [
    { id: 'project', title: 'Project opened', detail: reachable ? 'Connor is reading this project' : 'Waiting for the Connor server', done: reachable, action: null },
    { id: 'map', title: 'Project map built', detail: source ? 'The parts of the project are on the map' : 'Scanning the project…', done: !!source, action: null },
    {
      id: 'ai',
      title: 'Connect an AI',
      detail: healthState === 'no-model' ? 'Use your Claude or ChatGPT subscription, or paste a key' : 'An AI is connected',
      done: reachable && healthState !== 'no-model',
      action: healthState === 'no-model' ? 'connect' : null,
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
