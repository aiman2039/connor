import { describe, expect, it } from 'vitest';

import { fitView, zoomAt } from './PlanCanvas.js';

describe('plan canvas pan and zoom', () => {
  it('zooms around a point that stays put, within the bounds', () => {
    const v = zoomAt({ x: 0, y: 0, k: 1 }, 2, 100, 50);
    expect(v).toEqual({ x: -100, y: -50, k: 2 });
    expect(zoomAt(v, 99, 0, 0).k).toBe(2);
    expect(zoomAt(v, 0.01, 0, 0).k).toBe(0.3);
  });

  it('fits the plan in view, centered, never above 100%', () => {
    expect(fitView(400, 200, 1000, 800)).toEqual({ x: 300, y: 300, k: 1 });
    const small = fitView(2000, 400, 1032, 800);
    expect(small.k).toBeCloseTo(0.484, 3);
    expect(small.x).toBeCloseTo(32, 0);
  });
});
