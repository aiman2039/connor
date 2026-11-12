import type { PlanLink, PlanProposal, PlanStep } from '../../api/types.js';

/** The title of a plan the user starts by hand. */
export const NEW_PLAN_TITLE = 'My plan';
/** The text of a step the user adds; they write over it. */
export const NEW_STEP_TEXT = 'New step';

/** The plan as the user edits it: a copy without the "not told yet" mark (the server sets it). */
function base(plan: PlanProposal | null | undefined): PlanProposal {
  const links = (plan?.links ?? []).map((l) => ({ ...l }));
  return {
    title: plan?.title || NEW_PLAN_TITLE,
    steps: plan ? plan.steps.map((s) => ({ ...s, files: [...s.files], ...(s.after ? { after: [...s.after] } : {}) })) : [],
    verify: plan?.verify ?? '',
    ...(links.length > 0 ? { links } : {}),
  };
}

/** The earlier steps step `number` (1-based) waits for: its `after`, else the step before. */
export function waitsFor(step: PlanStep, number: number): number[] {
  return step.after ?? (number > 1 ? [number - 1] : []);
}

/** True when step `number` waits for something other than the step before it. */
export function ownOrder(step: PlanStep, number: number): boolean {
  const waits = waitsFor(step, number);
  return step.after !== undefined && step.after !== null && !(number > 1 ? waits.length === 1 && waits[0] === number - 1 : waits.length === 0);
}

/** True when some steps do not wait on each other in one line: they may run in parallel. */
export function planParallel(plan: PlanProposal | null | undefined): boolean {
  return Boolean(plan?.steps.some((s, i) => ownOrder(s, i + 1)));
}

/** Renumbers what the steps wait for with `map` (old step → new step(s)); a step keeps only
 *  earlier steps, sorted and once each. Plain order (no `after`) is left as it is. */
function remapAfter(steps: PlanStep[], map: (n: number) => number[]): void {
  steps.forEach((step, i) => {
    if (!step.after) return;
    step.after = [...new Set(step.after.flatMap(map))].filter((n) => n >= 1 && n < i + 1).sort((a, b) => a - b);
  });
}

/** Sets what step `number` waits for: earlier steps, `[]` = starts at once, `null` = the
 *  step before it (plain order). */
export function setAfter(plan: PlanProposal, number: number, after: number[] | null): PlanProposal {
  const next = base(plan);
  const step = next.steps[number - 1];
  if (!step) return next;
  if (after === null) delete step.after;
  else step.after = [...new Set(after)].filter((n) => n >= 1 && n < number).sort((a, b) => a - b);
  return next;
}

/** Makes the later of steps `a` and `b` wait for the earlier one too. */
export function addWait(plan: PlanProposal, a: number, b: number): PlanProposal {
  const [from, to] = a < b ? [a, b] : [b, a];
  const step = plan.steps[to - 1];
  if (!step || from === to || from < 1) return base(plan);
  return setAfter(plan, to, [...waitsFor(step, to), from]);
}

/** Step `to` no longer waits for step `from`; with nothing left to wait for it starts at once. */
export function removeWait(plan: PlanProposal, from: number, to: number): PlanProposal {
  const step = plan.steps[to - 1];
  if (!step) return base(plan);
  return setAfter(plan, to, waitsFor(step, to).filter((n) => n !== from));
}

/** Step `number` runs alongside the step before it: it waits for what that step waits for. */
export function runAlongside(plan: PlanProposal, number: number): PlanProposal {
  const before = plan.steps[number - 2];
  if (!before) return base(plan);
  return setAfter(plan, number, waitsFor(before, number - 1));
}

/** Adds a step beside step `number`: it waits for what that step waits for, so the two run
 *  in parallel; the step that followed `number` in plain order then waits for both. The
 *  new step is `number + 1`. */
export function addParallelStep(plan: PlanProposal, number: number, text = NEW_STEP_TEXT): PlanProposal {
  const step = plan.steps[number - 1];
  if (!step) return addStep(plan, text);
  const follower = plan.steps[number];
  const followerWaits = follower ? waitsFor(follower, number + 1) : [];
  let next = setAfter(insertStep(plan, number + 1, text), number + 1, waitsFor(step, number));
  // The step that waited for `number` now waits for the new one too (the branches join).
  if (followerWaits.includes(number)) next = setAfter(next, number + 2, [...followerWaits, number + 1]);
  return next;
}

/** Moves arrow `index` to new ends, keeping its note; a self-arrow or a missing step is refused. */
export function moveLink(plan: PlanProposal, index: number, from: number, to: number): PlanProposal {
  const link = plan.links?.[index];
  if (!link || from === to) return base(plan);
  return addLink(removeLink(plan, index), from, to, link.note);
}

/** Renumbers the arrows' ends with `map` (old step → new step, `null` = gone); an arrow
 *  that loses an end, or ends where it starts, goes. */
function renumber(links: PlanLink[] | undefined, map: (n: number) => number | null): PlanLink[] {
  return (links ?? []).flatMap((l) => {
    const from = map(l.from);
    const to = map(l.to);
    return from !== null && to !== null && from !== to ? [{ ...l, from, to }] : [];
  });
}

/** Adds a step at the end; `files` may be empty (the user names them later). */
export function addStep(plan: PlanProposal | null | undefined, text = NEW_STEP_TEXT, files: string[] = []): PlanProposal {
  const next = base(plan);
  next.steps.push({ text, files, kind: 'edit' });
  return next;
}

/** Inserts a new step so it becomes step `at` (1-based; past the end = last); the arrows
 *  keep their steps. */
export function insertStep(plan: PlanProposal | null | undefined, at: number, text = NEW_STEP_TEXT): PlanProposal {
  const next = base(plan);
  const index = Math.max(0, Math.min(at - 1, next.steps.length));
  next.steps.splice(index, 0, { text, files: [], kind: 'edit' });
  remapAfter(next.steps, (n) => [n >= index + 1 ? n + 1 : n]);
  if (next.links) next.links = renumber(next.links, (n) => (n >= index + 1 ? n + 1 : n));
  return next;
}

/** Removes step `number` (1-based). */
export function removeStep(plan: PlanProposal, number: number): PlanProposal {
  const next = base(plan);
  const gone = next.steps[number - 1];
  const inherited = gone ? waitsFor(gone, number) : [];
  next.steps.splice(number - 1, 1);
  // A step that waited for the removed one now waits for what that one waited for.
  remapAfter(next.steps, (n) => (n === number ? inherited : [n > number ? n - 1 : n]));
  if (next.links) next.links = renumber(next.links, (n) => (n === number ? null : n > number ? n - 1 : n));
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
  remapAfter(next.steps, (n) => [n === number ? number + by : n === number + by ? number : n]);
  // The arrows follow their steps: the two swapped numbers trade places.
  if (next.links) next.links = renumber(next.links, (n) => (n === number ? number + by : n === number + by ? number : n));
  return next;
}

/** Adds an arrow from step `from` to step `to` (1-based) with `note`; an arrow between the
 *  same two steps gets the new note instead. Refused (unchanged) for a self-arrow or a
 *  missing step. */
export function addLink(plan: PlanProposal, from: number, to: number, note: string): PlanProposal {
  const next = base(plan);
  const count = next.steps.length;
  if (from === to || from < 1 || to < 1 || from > count || to > count) return next;
  const links = next.links ?? [];
  const same = links.find((l) => l.from === from && l.to === to);
  if (same) same.note = note.trim();
  else links.push({ from, to, note: note.trim() });
  next.links = links;
  return next;
}

/** Removes the arrow `index` (in `plan.links`). */
export function removeLink(plan: PlanProposal, index: number): PlanProposal {
  const next = base(plan);
  next.links = (next.links ?? []).filter((_, i) => i !== index);
  return next;
}

/** One line for an arrow: `4 ↩ 2: repeat until the tests pass` (↩ back, → ahead). */
export function linkText(link: PlanLink): string {
  return `${link.from} ${link.to < link.from ? '↩' : '→'} ${link.to}${link.note ? `: ${link.note}` : ''}`;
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

/** The step's files line: `a.rs, b.rs`, or a hint when it names none yet. */
export function stepFilesText(step: PlanStep): string {
  return step.files.length ? step.files.join(', ') : 'No parts yet: right-click a card on the chart, then Add to plan.';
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

