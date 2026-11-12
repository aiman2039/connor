import type { PlanProposal } from '../api/types.js';
import { visibleOwner } from '../chart/chartView.js';
import { folderOf } from './threadMap.js';

/** What the chart needs to know about one thread's plan (`propose_plan`). */
export interface PlanMapData {
  /** The thread's scope folder; `null` = the repo root. */
  scope: string | null;
  proposal: PlanProposal;
}

/** The plan overlay at the current level. Step numbers start at 1. */
export interface PlanMap {
  title: string;
  stepCount: number;
  /** The visible node that holds the thread's scope; `null` = not on this level. */
  scope: string | null;
  /** Visible node → the steps that touch a file under it, in order. */
  steps: Map<string, number[]>;
  /** Visible nodes with a plan file outside the thread's scope. */
  outside: Set<string>;
  /** Plan files with no visible node (outside the level). */
  hiddenFiles: number;
  /** The step picked in the step list; `null` = all steps. */
  selected: number | null;
}

/** How the overlay marks one node. */
export interface PlanMark {
  steps: number[];
  scope: boolean;
  outside: boolean;
}

export type PlanKind = 'touched' | 'outside' | 'scope';

/** Legend rows of the plan overlay. */
export const PLAN_STYLE: Record<PlanKind, { color: string; dash?: string; label: string }> = {
  touched: { color: 'var(--info)', label: 'plan step (number = step)' },
  outside: { color: 'var(--notspec)', dash: '4 3', label: 'outside thread scope' },
  scope: { color: 'var(--accent-line)', label: 'thread scope' },
};

/** `true` when `file` is in the scope folder; the root scope holds every file. */
function inScope(file: string, scope: string | null): boolean {
  return !scope || scope === '.' || file.startsWith(`${scope}/`);
}

/** The visible card of a plan path: a file's folder, or a path that is itself a card (a
 *  component folder in a step the user wrote), or the card above it. */
export function pathOwner(path: string, visible: readonly string[]): string | null {
  const clean = path.replace(/\/+$/, '');
  return visible.includes(clean) ? clean : visibleOwner(folderOf(clean), visible);
}

/** The plan overlay for the visible nodes: the scope card, and for each card the steps
 *  that touch a path under it. The plan names files (the user's steps also folders); no
 *  rule is read. */
export function planMap(data: PlanMapData, visible: readonly string[], selected: number | null): PlanMap {
  const steps = new Map<string, number[]>();
  const outside = new Set<string>();
  let hiddenFiles = 0;
  data.proposal.steps.forEach((step, index) => {
    for (const file of step.files) {
      const owner = pathOwner(file, visible);
      if (!owner) {
        hiddenFiles += 1;
        continue;
      }
      const numbers = steps.get(owner) ?? [];
      if (!numbers.includes(index + 1)) numbers.push(index + 1);
      steps.set(owner, numbers);
      if (!inScope(file, data.scope)) outside.add(owner);
    }
  });
  const stepCount = data.proposal.steps.length;
  return {
    title: data.proposal.title,
    stepCount,
    scope: visibleOwner(data.scope ?? '.', visible),
    steps,
    outside,
    hiddenFiles,
    selected: selected !== null && selected >= 1 && selected <= stepCount ? selected : null,
  };
}

/** How the overlay marks the node of `folder`; `undefined` = not marked. */
export function planMark(map: PlanMap, folder: string): PlanMark | undefined {
  const steps = map.steps.get(folder);
  const scope = map.scope === folder;
  if (!steps && !scope) return undefined;
  return { steps: steps ?? [], scope, outside: map.outside.has(folder) };
}

/** `true` when a step is picked and the node of `folder` is not part of it. */
export function planDims(map: PlanMap, folder: string): boolean {
  return map.selected !== null && !(map.steps.get(folder)?.includes(map.selected) ?? false);
}

/** The mark kinds on screen, in legend order. */
export function planKindsDrawn(map: PlanMap): PlanKind[] {
  const kinds: PlanKind[] = [];
  if (map.steps.size > map.outside.size) kinds.push('touched');
  if (map.outside.size > 0) kinds.push('outside');
  if (map.scope) kinds.push('scope');
  return kinds;
}

/** Footer text: `plan: 5 steps · 4 touched · 1 outside scope`. */
export function planSummary(map: PlanMap): string {
  const parts = [`${map.stepCount} step${map.stepCount === 1 ? '' : 's'}`, `${map.steps.size} touched`];
  if (map.outside.size > 0) parts.push(`${map.outside.size} outside scope`);
  if (map.hiddenFiles > 0) parts.push(`${map.hiddenFiles} file(s) off this level`);
  if (map.selected !== null) parts.push(`step ${map.selected} shown`);
  return `plan: ${parts.join(' · ')}`;
}

/** Longest step text in the step list; the full text is the option's hint. */
const STEP_LABEL_CHARS = 36;

/** Options of the step list: all steps, then `2. call the limiter` (long texts cut). */
export function planStepOptions(proposal: PlanProposal): { value: string; label: string; hint?: string }[] {
  return [
    { value: '', label: `All ${proposal.steps.length} steps` },
    ...proposal.steps.map((step, index) => ({
      value: String(index + 1),
      label: `${index + 1}. ${step.text.length > STEP_LABEL_CHARS ? `${step.text.slice(0, STEP_LABEL_CHARS - 1)}…` : step.text}`,
      hint: `${step.text} (${step.kind}: ${step.files.join(', ')})`,
    })),
  ];
}

/** The texts of the bar over the plan canvas: what the plan holds here, and what to do. */
export function planBarText(map: PlanMap | null, hasThread: boolean): { summary: string; hint: string } {
  if (!hasThread) return { summary: 'No thread is open.', hint: 'Open or start an agent thread to make a plan.' };
  const add = 'Right-click a card and choose Add to plan.';
  if (!map || map.stepCount === 0) return { summary: 'No plan yet.', hint: `${add} Or use Add a step in the Agent panel.` };
  const steps = `${map.stepCount} step${map.stepCount === 1 ? '' : 's'}`;
  const cards = map.steps.size === 0 ? (map.hiddenFiles > 0 ? 'no card on this level' : 'no card yet') : `${map.steps.size} card${map.steps.size === 1 ? '' : 's'} here`;
  const off = map.hiddenFiles > 0 ? ` · ${map.hiddenFiles} path${map.hiddenFiles === 1 ? '' : 's'} on another level` : '';
  return { summary: `${map.title}: ${steps} · ${cards}${off}`, hint: `Numbers on the cards are the steps. ${add}` };
}

/** `true` when the plan has steps with paths but none of them is on this level. */
export function planOffLevel(map: PlanMap | null): boolean {
  return !!map && map.stepCount > 0 && map.steps.size === 0 && map.hiddenFiles > 0;
}

