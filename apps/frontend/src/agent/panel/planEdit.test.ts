import { describe, expect, it } from 'vitest';

import type { PlanProposal } from '../../api/types.js';
import { addFolder, addStep, moveStep, NEW_PLAN_TITLE, planNames, removeFolder, removeStep, setStepText, setTitle, stepFilesText } from './planEdit.js';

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
    expect(stepFilesText(plan.steps[1]!)).toBe('create: apps/frontend');
    expect(stepFilesText({ text: 'x', files: [], kind: 'edit' })).toMatch(/Add to plan/);
  });
});
