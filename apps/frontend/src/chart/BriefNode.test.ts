import { describe, expect, it } from 'vitest';

import { titleScale } from './BriefNode.js';

describe('titleScale', () => {
  it('auto shows full cards down to 60% zoom, then titles only', () => {
    expect(titleScale(1)).toBe(1);
    expect(titleScale(0.6)).toBe(1);
    expect(titleScale(0.5)).toBeGreaterThan(1);
    expect(titleScale(0.2)).toBe(2);
  });

  it('full and names ignore the zoom cutoff', () => {
    expect(titleScale(0.2, 'full')).toBe(1);
    expect(titleScale(1, 'names')).toBeGreaterThan(1);
  });
});
