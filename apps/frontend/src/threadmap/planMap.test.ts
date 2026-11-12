import { describe, expect, it } from 'vitest';

import type { PlanProposal } from '../api/types.js';
import { pathOwner, planBarText, planDims, planKindsDrawn, planMap, planMark, planOffLevel, planStepOptions, planSummary } from './planMap.js';

const proposal: PlanProposal = {
  title: 'Rate-limit the agent API',
  steps: [
    { text: 'add the limiter', files: ['apps/backend/src/routes/ratelimit.rs'], kind: 'create' },
    { text: 'call it', files: ['apps/backend/src/routes/agent.rs', 'apps/backend/src/routes/mod.rs'], kind: 'edit' },
    { text: 'add the setting', files: ['apps/backend/src/config/settings.rs'], kind: 'edit' },
    { text: 'show the 429', files: ['apps/frontend/src/agent/panel/Composer.tsx'], kind: 'edit' },
    { text: 'note it', files: ['docs/agent.md'], kind: 'edit' },
  ],
  verify: 'cargo nextest run',
};
const visible = ['apps/backend/src/routes', 'apps/backend/src/config', 'apps/frontend/src/agent', 'apps/backend/src/llm'];
const data = { scope: 'apps/backend/src/routes', proposal };

describe('planMap', () => {
  it('puts each step on the card that owns its files', () => {
    const map = planMap(data, visible, null);
    expect(map.steps.get('apps/backend/src/routes')).toEqual([1, 2]);
    expect(map.steps.get('apps/backend/src/config')).toEqual([3]);
    expect(map.steps.get('apps/frontend/src/agent')).toEqual([4]);
    expect(map.steps.has('apps/backend/src/llm')).toBe(false);
    expect(map.hiddenFiles).toBe(1);
    expect(map.scope).toBe('apps/backend/src/routes');
  });

  it('puts a component folder of a user step on that card, or on the card above it', () => {
    expect(pathOwner('apps/backend/src/llm', visible)).toBe('apps/backend/src/llm');
    expect(pathOwner('apps/backend/src/llm/', visible)).toBe('apps/backend/src/llm');
    expect(pathOwner('apps/backend/src/routes/queue_api', visible)).toBe('apps/backend/src/routes');
    expect(pathOwner('apps/backend/src/llm/mod.rs', visible)).toBe('apps/backend/src/llm');
    expect(pathOwner('docs', visible)).toBeNull();
    const user = { scope: null, proposal: { title: 'Mine', steps: [{ text: 'look', files: ['apps/backend/src/llm'], kind: 'edit' as const }], verify: '' } };
    expect(planMap(user, visible, null).steps.get('apps/backend/src/llm')).toEqual([1]);
  });

  it('marks cards with a plan file outside the thread scope', () => {
    const map = planMap(data, visible, null);
    expect([...map.outside].sort()).toEqual(['apps/backend/src/config', 'apps/frontend/src/agent']);
    expect(planMark(map, 'apps/backend/src/routes')).toEqual({ steps: [1, 2], scope: true, outside: false });
    expect(planMark(map, 'apps/frontend/src/agent')).toEqual({ steps: [4], scope: false, outside: true });
    expect(planMark(map, 'apps/backend/src/llm')).toBeUndefined();
    expect(planKindsDrawn(map)).toEqual(['touched', 'outside', 'scope']);
    // The root scope holds every file.
    expect(planMap({ scope: null, proposal }, visible, null).outside.size).toBe(0);
  });

  it('dims the cards that are not part of the picked step', () => {
    const map = planMap(data, visible, 3);
    expect(planDims(map, 'apps/backend/src/config')).toBe(false);
    expect(planDims(map, 'apps/backend/src/routes')).toBe(true);
    expect(planDims(map, 'apps/backend/src/llm')).toBe(true);
    expect(planDims(planMap(data, visible, null), 'apps/backend/src/llm')).toBe(false);
    // A step number the plan does not have picks nothing.
    expect(planMap(data, visible, 9).selected).toBeNull();
  });

  it('summarizes the plan and lists its steps', () => {
    expect(planSummary(planMap(data, visible, null))).toBe('plan: 5 steps · 3 touched · 2 outside scope · 1 file(s) off this level');
    expect(planSummary(planMap(data, visible, 2))).toContain('step 2 shown');
    const options = planStepOptions(proposal);
    expect(options[0]).toEqual({ value: '', label: 'All 5 steps' });
    expect(options[1]).toEqual({ value: '1', label: '1. add the limiter', hint: 'add the limiter (create: apps/backend/src/routes/ratelimit.rs)' });
    const long = planStepOptions({ ...proposal, steps: [{ text: 'x'.repeat(60), files: ['a.rs'], kind: 'edit' }] })[1]!;
    expect(long.label).toBe(`1. ${'x'.repeat(35)}…`);
  });

  it('says what the plan canvas shows and what to do next', () => {
    expect(planBarText(null, false).summary).toBe('No thread is open.');
    const empty = planBarText(null, true);
    expect(empty.summary).toBe('No plan yet.');
    expect(empty.hint).toContain('Right-click a card and choose Add to plan');
    const here = planBarText(planMap(data, visible, null), true);
    expect(here.summary).toBe('Rate-limit the agent API: 5 steps · 3 cards here · 1 path on another level');
    const elsewhere = planMap(data, ['apps/cli'], null);
    expect(planBarText(elsewhere, true).summary).toContain('no card on this level');
    expect(planOffLevel(elsewhere)).toBe(true);
    expect(planOffLevel(planMap(data, visible, null))).toBe(false);
    expect(planOffLevel(null)).toBe(false);
  });
});
