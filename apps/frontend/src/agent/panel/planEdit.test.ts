import { describe, expect, it } from 'vitest';

import type { PlanProposal } from '../../api/types.js';
import { addFolder, addLink, addParallelStep, addStep, addWait, boardSummary, insertStep, linkText, moveLink, moveStep, NEW_PLAN_TITLE, planNames, planParallel, removeFolder, removeLink, removeStep, removeStepPath, removeWait, runAlongside, setAfter, setStepText, setTitle, setVerify, stepFilesText, toggleStepFolder } from './planEdit.js';

const plan: PlanProposal = {
  title: 'Fix',
  steps: [
    { text: 'one', files: ['apps/backend/src/a.rs'], kind: 'edit' },
    { text: 'two', files: ['apps/frontend'], kind: 'create' },
  ],
  verify: 'tests',
  edited_by_user: true,
};

describe('plan editing by the user', () => {
  it('starts a plan with one step and a default title', () => {
    const next = addStep(null);
    expect(next.title).toBe(NEW_PLAN_TITLE);
    expect(next.steps).toEqual([{ text: 'New step', files: [], kind: 'edit' }]);
    expect(next).not.toHaveProperty('edited_by_user');
  });

  it('adds, edits, moves and removes steps without changing the input', () => {
    expect(addStep(plan).steps).toHaveLength(3);
    expect(moveStep(plan, 2, -1).steps.map((s) => s.text)).toEqual(['two', 'one']);
    expect(moveStep(plan, 1, -1).steps.map((s) => s.text)).toEqual(['one', 'two']);
    expect(removeStep(plan, 1).steps.map((s) => s.text)).toEqual(['two']);
    expect(setStepText(plan, 1, ' first ').steps[0]!.text).toBe('first');
    expect(setStepText(plan, 1, '  ').steps[0]!.text).toBe('one');
    expect(setTitle(plan, '').title).toBe('Fix');
    expect(setTitle(plan, 'New').title).toBe('New');
    expect(plan.steps.map((s) => s.text)).toEqual(['one', 'two']);
  });

  it('adds a component to the picked step or to a new step, and removes it with the paths under it', () => {
    expect(addFolder(plan, 'apps/cli', 1).steps[0]!.files).toEqual(['apps/backend/src/a.rs', 'apps/cli']);
    expect(addFolder(plan, 'apps/cli', null).steps[2]).toEqual({ text: 'Change apps/cli', files: ['apps/cli'], kind: 'edit' });
    expect(addFolder(null, 'apps/cli', 3).steps).toHaveLength(1);
    expect(addFolder(plan, 'apps/frontend', 2).steps[1]!.files).toEqual(['apps/frontend']);
    const removed = removeFolder(plan, 'apps/backend');
    expect(removed.steps[0]!.files).toEqual([]);
    expect(removed.steps).toHaveLength(2);
    const own = addFolder(plan, 'apps/cli', null);
    expect(removeFolder(own, 'apps/cli').steps).toHaveLength(2);
    expect(planNames(plan, 'apps/backend')).toBe(true);
    expect(planNames(plan, 'apps/backendx')).toBe(false);
    expect(planNames(null, 'apps')).toBe(false);
  });

  it('says how to add files to a step that names none', () => {
    expect(stepFilesText(plan.steps[1]!)).toBe('apps/frontend');
    expect(stepFilesText({ text: 'x', files: [], kind: 'edit' })).toMatch(/Add to plan/);
  });

  it('puts a clicked card into the picked step, or takes it out', () => {
    const plan: PlanProposal = { title: 'T', steps: [{ text: 'a', files: [], kind: 'edit' }, { text: 'b', files: ['apps/cli/src/x.rs'], kind: 'edit' }], verify: '' };
    const added = toggleStepFolder(plan, 1, 'apps/backend');
    expect(added.added).toBe(true);
    expect(added.plan.steps[0]!.files).toEqual(['apps/backend']);
    // A second click takes it out; a path under the folder goes too.
    expect(toggleStepFolder(added.plan, 1, 'apps/backend')).toEqual({ plan, added: false });
    expect(toggleStepFolder(plan, 2, 'apps/cli').plan.steps[1]!.files).toEqual([]);
    // No such step: nothing changes.
    expect(toggleStepFolder(plan, 9, 'apps/cli')).toEqual({ plan, added: false });
    expect(plan.steps[0]!.files).toEqual([]);
  });

  it('removes one path of one step, sets the check, and counts steps and parts', () => {
    const plan: PlanProposal = { title: 'T', steps: [{ text: 'a', files: ['x', 'y'], kind: 'edit' }, { text: 'b', files: ['x'], kind: 'edit' }], verify: '' };
    expect(removeStepPath(plan, 1, 'x').steps.map((s) => s.files)).toEqual([['y'], ['x']]);
    expect(setVerify(plan, ' run the tests ').verify).toBe('run the tests');
    expect(boardSummary(plan)).toBe('2 steps · 2 parts');
    expect(boardSummary(null)).toBe('No steps yet');
    expect(boardSummary({ title: 'T', steps: [{ text: 'a', files: [], kind: 'edit' }], verify: '' })).toBe('1 step · 0 parts');
  });
});

describe('plan arrows', () => {
  const three: PlanProposal = {
    title: 't',
    verify: '',
    steps: [
      { text: 'a', files: [], kind: 'edit' },
      { text: 'b', files: [], kind: 'edit' },
      { text: 'c', files: [], kind: 'edit' },
    ],
  };

  it('adds an arrow, replaces the note of the same arrow, and refuses a self-arrow', () => {
    const one = addLink(three, 3, 1, ' until green ');
    expect(one.links).toEqual([{ from: 3, to: 1, note: 'until green' }]);
    expect(addLink(one, 3, 1, 'twice').links).toEqual([{ from: 3, to: 1, note: 'twice' }]);
    expect(addLink(three, 2, 2, 'x').links).toBeUndefined();
    expect(addLink(three, 1, 4, 'x').links).toBeUndefined();
    expect(linkText({ from: 3, to: 1, note: 'until green' })).toBe('3 ↩ 1: until green');
    expect(removeLink(one, 0).links).toEqual([]);
  });

  it('keeps the arrows on their steps when steps move or go', () => {
    const plan = addLink(three, 3, 1, 'loop');
    expect(moveStep(plan, 1, 1).links).toEqual([{ from: 3, to: 2, note: 'loop' }]);
    expect(removeStep(plan, 2).links).toEqual([{ from: 2, to: 1, note: 'loop' }]);
    expect(removeStep(plan, 1).links).toEqual([]);
  });

  it('inserts a step where asked and keeps the arrows on their steps', () => {
    const plan = addLink(three, 3, 1, 'loop');
    const next = insertStep(plan, 2);
    expect(next.steps.map((s) => s.text)).toEqual(['a', 'New step', 'b', 'c']);
    expect(next.links).toEqual([{ from: 4, to: 1, note: 'loop' }]);
    expect(insertStep(three, 99).steps.at(-1)?.text).toBe('New step');
  });

  it('lets steps wait for earlier steps, run alongside, and keeps that through edits', () => {
    expect(planParallel(three)).toBe(false);
    const fork = runAlongside(three, 3);
    expect(fork.steps[2]!.after).toEqual([1]);
    expect(planParallel(fork)).toBe(true);
    // Drawn either way, the later step waits for the earlier one.
    expect(addWait(fork, 3, 2).steps[2]!.after).toEqual([1, 2]);
    expect(removeWait(fork, 1, 3).steps[2]!.after).toEqual([]);
    expect(setAfter(fork, 3, null).steps[2]!.after).toBeUndefined();
    expect(setAfter(three, 2, [2, 5]).steps[1]!.after).toEqual([]);
    // Removing a step: what waited for it waits for what it waited for.
    const chain = setAfter(setAfter(three, 3, [2]), 2, [1]);
    expect(removeStep(chain, 2).steps[1]!.after).toEqual([1]);
    // Inserting before shifts the numbers.
    expect(insertStep(fork, 1).steps[3]!.after).toEqual([2]);
  });

  it('adds a parallel step beside another, and the next step waits for both', () => {
    const next = addParallelStep(three, 2);
    expect(next.steps.map((s) => s.text)).toEqual(['a', 'b', 'New step', 'c']);
    expect(next.steps[2]!.after).toEqual([1]);
    expect(next.steps[3]!.after).toEqual([2, 3]);
    expect(planParallel(next)).toBe(true);
    // An arrow moves to new ends with its note.
    const moved = moveLink(addLink(three, 3, 1, 'loop'), 0, 2, 1);
    expect(moved.links).toEqual([{ from: 2, to: 1, note: 'loop' }]);
  });
});
