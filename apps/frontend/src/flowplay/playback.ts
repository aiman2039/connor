import type { CheckClaim, SpecEndpoint, SpecFlow, SpecView, WitnessHop } from '../api/types.js';
import type { StepVerdict } from '../chart/chartView.js';

/** One step of a declared flow, ready to play back on the chart. */
export interface PlaybackStep {
  /** 0-based position in the flow. */
  index: number;
  /** The step as written: `apps/cli.execute -> apps/backend/src/check.run`. */
  text: string;
  verdict: StepVerdict;
  /** Why the step is not proven (claim detail), if the check said so. */
  detail?: string;
  /** The references that prove the step, in call order; empty when not proven. */
  witness: WitnessHop[];
}

const ARROW = { call: '->', type_use: '=>', reach: '~>' } as const;

/** An endpoint as the spec writes it (same rule as the backend's `Endpoint::text`). */
export function endpointText(e: SpecEndpoint): string {
  if (!e.symbol) return e.folder;
  return e.folder === '.' ? `.${e.symbol}` : `${e.folder}.${e.symbol}`;
}

/** A step as the spec writes it (same rule as the backend's `FlowStep::text`). */
export function stepText(step: SpecFlow['steps'][number]): string {
  const within = step.within ? ` within ${step.within}` : '';
  return `${endpointText(step.from)} ${ARROW[step.kind]} ${endpointText(step.to)}${within}`;
}

/** The flow's steps with the verdict, detail and witness of each step's claim.
 *  No claim (no check ran) reads as unchecked. */
export function playbackSteps(
  spec: Pick<SpecView, 'component'>,
  flow: SpecFlow,
  claims: readonly Pick<CheckClaim, 'id' | 'verdict' | 'detail' | 'witness'>[],
): PlaybackStep[] {
  const byId = new Map(claims.map((c) => [c.id, c]));
  return flow.steps.map((step, index) => {
    const claim = byId.get(`${spec.component}|flow|${flow.name}|${index}`);
    const verdict = claim?.verdict.state ?? 'unchecked';
    return {
      index,
      text: stepText(step),
      verdict,
      detail: claim?.detail,
      witness: verdict === 'proven' ? (claim?.witness ?? []) : [],
    };
  });
}

/** The step after (`dir` 1) or before (-1) `current`, clamped to the flow.
 *  From "all steps" (`null`), forward starts at the first step and back at the last. */
export function moveStep(current: number | null, count: number, dir: 1 | -1): number | null {
  if (count === 0) return null;
  if (current === null) return dir === 1 ? 0 : count - 1;
  return Math.min(count - 1, Math.max(0, current + dir));
}

/** How a step edge is drawn while a step is picked: the picked step stands out,
 *  steps before it stay solid, steps after it fade. `null` = no step picked, draw all. */
export function stepEmphasis(step: number, current: number | null): 'all' | 'current' | 'done' | 'ahead' {
  if (current === null) return 'all';
  if (step === current) return 'current';
  return step < current ? 'done' : 'ahead';
}

/** `run → hello`; a reference outside a function names its file. */
export function hopText(hop: WitnessHop): string {
  return `${hop.fromName ?? hop.file} → ${hop.toName}`;
}

/** `a/src/lib.rs:5`, shortened to the last two path segments for the panel. */
export function hopPlace(hop: Pick<WitnessHop, 'file' | 'line'>): string {
  const parts = hop.file.split('/');
  const tail = parts.length > 2 ? `…/${parts.slice(-2).join('/')}` : hop.file;
  return `${tail}:${hop.line}`;
}

/** What the panel says for a step that has no witness. */
export function noWitnessText(step: Pick<PlaybackStep, 'verdict' | 'detail'>): string {
  switch (step.verdict) {
    case 'open':
      return step.detail ?? 'no code backs this step (C0011)';
    case 'violated':
      return step.detail ?? 'the code does not match this step';
    case 'excepted':
      return step.detail ?? 'excepted by an allow';
    case 'unchecked':
      return step.detail ?? 'not checked; run the check';
    default:
      return 'no witness recorded';
  }
}
