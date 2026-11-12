import type { PlanProposal, PlanStep } from '../../api/types.js';

/** The title of a plan the user starts by hand. */
export const NEW_PLAN_TITLE = 'My plan';
/** The text of a step the user adds; they write over it. */
export const NEW_STEP_TEXT = 'New step';

/** The plan as the user edits it: a copy without the "not told yet" mark (the server sets it). */
function base(plan: PlanProposal | null | undefined): PlanProposal {
  return { title: plan?.title || NEW_PLAN_TITLE, steps: plan ? plan.steps.map((s) => ({ ...s, files: [...s.files] })) : [], verify: plan?.verify ?? '' };
}

/** Adds a step at the end; `files` may be empty (the user names them later). */
export function addStep(plan: PlanProposal | null | undefined, text = NEW_STEP_TEXT, files: string[] = []): PlanProposal {
  const next = base(plan);
  next.steps.push({ text, files, kind: 'edit' });
  return next;
}

/** Removes step `number` (1-based). */
export function removeStep(plan: PlanProposal, number: number): PlanProposal {
  const next = base(plan);
  next.steps.splice(number - 1, 1);
  return next;
}

/** Moves step `number` (1-based) up (`-1`) or down (`1`); out of range = unchanged. */
export function moveStep(plan: PlanProposal, number: number, by: -1 | 1): PlanProposal {
  const next = base(plan);
  const from = number - 1;
  const to = from + by;
  if (from < 0 || to < 0 || from >= next.steps.length || to >= next.steps.length) return next;
  const [step] = next.steps.splice(from, 1) as [PlanStep];
  next.steps.splice(to, 0, step);
  return next;
}

/** Sets the text of step `number`; blank text keeps the old text. */
export function setStepText(plan: PlanProposal, number: number, text: string): PlanProposal {
  const next = base(plan);
  const step = next.steps[number - 1];
  if (step && text.trim()) step.text = text.trim();
  return next;
}

/** Sets the title; a blank title keeps the old one. */
export function setTitle(plan: PlanProposal, title: string): PlanProposal {
  const next = base(plan);
  if (title.trim()) next.title = title.trim();
  return next;
}

/** True when `path` is `folder` or lies under it; the root folder (`.` or empty) holds every path. */
export function underFolder(path: string, folder: string): boolean {
  return !folder || folder === '.' || path === folder || path.startsWith(`${folder}/`);
}

/** Adds the component `folder` to step `step` (1-based), or to a new step "Change <folder>"
 *  when `step` is null or out of range. A step that names it already is unchanged. */
export function addFolder(plan: PlanProposal | null | undefined, folder: string, step: number | null): PlanProposal {
  const next = base(plan);
  const target = step !== null ? next.steps[step - 1] : undefined;
  if (!target) return addStep(next, `Change ${folder}`, [folder]);
  if (!target.files.includes(folder)) target.files.push(folder);
  return next;
}

/** Removes `folder` and every path under it from all steps. The other steps stay (the user
 *  may remove them); a step "Change <folder>" left with no path goes. */
export function removeFolder(plan: PlanProposal, folder: string): PlanProposal {
  const next = base(plan);
  for (const step of next.steps) step.files = step.files.filter((f) => !underFolder(f, folder));
  // A step that "Add to plan" made for this card alone goes with it.
  next.steps = next.steps.filter((s) => s.files.length > 0 || s.text !== `Change ${folder}`);
  return next;
}

/** True when a step names `folder` or a path under it. */
export function planNames(plan: PlanProposal | null | undefined, folder: string): boolean {
  return Boolean(plan?.steps.some((s) => s.files.some((f) => underFolder(f, folder))));
}

/** The step's files line: `edit: a.rs, b.rs`, or a hint when it names none yet. */
export function stepFilesText(step: PlanStep): string {
  return step.files.length ? `${step.kind}: ${step.files.join(', ')}` : 'No parts yet: right-click a card on the chart, then Add to plan.';
}

/** Sets how to verify the plan; blank clears it. */
export function setVerify(plan: PlanProposal, verify: string): PlanProposal {
  const next = base(plan);
  next.verify = verify.trim();
  return next;
}

/** Takes `path` out of step `number` (1-based) only; the step stays. */
export function removeStepPath(plan: PlanProposal, number: number, path: string): PlanProposal {
  const next = base(plan);
  const step = next.steps[number - 1];
  if (step) step.files = step.files.filter((f) => f !== path);
  return next;
}

/** A click on the card of `folder` while step `number` is picked: the step gets the folder,
 *  or loses it (and every path under it) when it names it already. */
export function toggleStepFolder(plan: PlanProposal, number: number, folder: string): { plan: PlanProposal; added: boolean } {
  const next = base(plan);
  const step = next.steps[number - 1];
  if (!step) return { plan: next, added: false };
  const named = step.files.some((f) => underFolder(f, folder));
  step.files = named ? step.files.filter((f) => !underFolder(f, folder)) : [...step.files, folder];
  return { plan: next, added: !named };
}

/** The plan board's count line: `3 steps · 4 parts`, or `No steps yet`. */
export function boardSummary(plan: PlanProposal | null | undefined): string {
  const steps = plan?.steps.length ?? 0;
  if (steps === 0) return 'No steps yet';
  const parts = new Set(plan?.steps.flatMap((s) => s.files)).size;
  return `${steps} step${steps === 1 ? '' : 's'} · ${parts} part${parts === 1 ? '' : 's'}`;
}

