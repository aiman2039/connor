import { describe, expect, it } from 'vitest';

import type { ApplyPreview } from '../api/types.js';
import { applyBody, applyMethodLabel, canConfirmApply } from './worktreeApply.js';

const preview = (over: Partial<ApplyPreview> = {}): ApplyPreview => ({
  branch: 'connor/t1',
  tip: 'b'.repeat(40),
  targetBranch: 'main',
  target: 'a'.repeat(40),
  method: 'fast-forward',
  methods: ['fast-forward', 'merge', 'cherry-pick'],
  commits: [{ id: 'b'.repeat(40), summary: 'work' }],
  files: ['a/f.txt'],
  conflicts: [],
  conflictsKnown: true,
  uncommitted: 0,
  blockers: [],
  summary: 'Fast-forward `main`: 1 commit(s), 1 file(s).',
  ...over,
});

describe('apply to main checkout', () => {
  it('confirms only a preview with no blockers and a possible method', () => {
    expect(canConfirmApply(preview())).toBe(true);
    expect(canConfirmApply(preview({ blockers: ['the main checkout has uncommitted changes'] }))).toBe(false);
    expect(canConfirmApply(preview({ method: 'fast-forward', methods: ['merge'] }))).toBe(false);
  });

  it('repeats the previewed tip and target in the confirm', () => {
    expect(applyBody(preview({ method: 'merge' }), true)).toEqual({ method: 'merge', tip: 'b'.repeat(40), target: 'a'.repeat(40), removeWorktree: true });
    expect(applyMethodLabel('cherry-pick')).toBe('Cherry-pick');
  });
});
