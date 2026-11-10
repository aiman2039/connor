import { describe, expect, it } from 'vitest';
import { laneBoxes, laneLabel } from './lanes.js';

const card = { width: 100, height: 40 };
const order = ['app', 'service', 'infra'];

describe('layer lanes', () => {
  it('draws one lane per band that holds a card, with its name, level and count', () => {
    const bands = new Map([
      ['a', 0],
      ['b', 0],
      ['c', 2],
      ['d', 3],
    ]);
    const positions = new Map([
      ['a', { x: 0, y: 0 }],
      ['b', { x: 200, y: 0 }],
      ['c', { x: 0, y: 140 }],
      ['d', { x: 0, y: 300 }],
    ]);
    const lanes = laneBoxes(bands, positions, card, order, 'DOWN');
    expect(lanes.map((l) => [l.name, l.index, l.count, l.first])).toEqual([
      ['app', 0, 2, true],
      ['infra', 2, 1, false],
      ['', 3, 1, false],
    ]);
    expect(lanes.map(laneLabel)).toEqual([
      { name: 'APP', detail: 'L1 · 2' },
      { name: 'INFRA', detail: 'L3 · 1' },
      { name: 'NO LAYER', detail: '1' },
    ]);
    // A lane starts in the middle of the gap above it: between y 40 and y 140.
    expect(lanes[1]!.y).toBe(90);
    expect(lanes[0]!.y + lanes[0]!.height).toBe(90);
    // Every lane has the same width, with room for the label left of the cards.
    expect(new Set(lanes.map((l) => l.width)).size).toBe(1);
    expect(lanes[0]!.x).toBeLessThan(-100);
  });

  it('runs the lanes as columns when the chart runs right', () => {
    const bands = new Map([
      ['a', 0],
      ['b', 1],
    ]);
    const positions = new Map([
      ['a', { x: 0, y: 0 }],
      ['b', { x: 300, y: 0 }],
    ]);
    const lanes = laneBoxes(bands, positions, card, order, 'RIGHT');
    expect(lanes[1]!.x).toBe(200);
    expect(lanes[0]!.height).toBe(lanes[1]!.height);
  });

  it('draws no lanes when the cards of two bands overlap', () => {
    const bands = new Map([
      ['a', 0],
      ['b', 1],
    ]);
    const positions = new Map([
      ['a', { x: 0, y: 0 }],
      ['b', { x: 200, y: 20 }],
    ]);
    expect(laneBoxes(bands, positions, card, order, 'DOWN')).toEqual([]);
  });
});
