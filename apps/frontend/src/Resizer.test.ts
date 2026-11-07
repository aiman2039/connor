import { describe, expect, it } from 'vitest';

import { clampWidth } from './Resizer.js';

describe('clampWidth', () => {
  const limits = { min: 180, max: 560, minCanvas: 360 };
  it('keeps the panel within its limits', () => {
    expect(clampWidth(100, limits, 1600, 384)).toBe(180);
    expect(clampWidth(900, limits, 2400, 384)).toBe(560);
    expect(clampWidth(300.4, limits, 1600, 384)).toBe(300);
  });
  it('leaves the canvas at least minCanvas wide', () => {
    // 1280 - 384 (other panel) - 360 = 536 left for this one.
    expect(clampWidth(560, limits, 1280, 384)).toBe(536);
    // Never below the panel minimum, even when the window is tiny.
    expect(clampWidth(400, limits, 800, 384)).toBe(180);
  });
});
