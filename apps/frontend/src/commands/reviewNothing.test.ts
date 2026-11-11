import { describe, expect, it } from 'vitest';

import { nothingToReview } from './reviewCommands.js';

describe('review with no changes', () => {
  it('turns the empty-diff refusal into a sentence and leaves other errors alone', () => {
    const raw = '/api/agent/threads/70f3/review failed (400): {"error":"invalid request: nothing to review: no changes against branch connor/70f3 vs its base 64fcf9f"}';
    expect(nothingToReview(raw)).toBe('No changes yet: nothing differs between branch connor/70f3 and its base 64fcf9f.');
    expect(nothingToReview('review failed (500): boom')).toBeNull();
  });
});
