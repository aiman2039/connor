import { describe, expect, it } from 'vitest';

import type { PlanProposal } from '../../api/types.js';
import { PLAN_APPROVED_MESSAGE, PLAN_PARALLEL_NOTE } from './panelLogic.js';
import { sentText } from './PlanPreviewDialog.js';

const plan: PlanProposal = { title: 't', verify: '', steps: [{ text: 'a', files: [], kind: 'edit' }, { text: 'b', files: [], kind: 'edit', after: [] }] };

describe('plan preview', () => {
  it('shows the message approving sends: the plan note first when there is one', () => {
    expect(sentText({ plan: [], note: null }, null)).toBe(PLAN_APPROVED_MESSAGE);
    expect(sentText({ plan: [], note: '[plan] x' }, plan)).toBe(`[plan] x\n\n${PLAN_APPROVED_MESSAGE}${PLAN_PARALLEL_NOTE}`);
  });
});
