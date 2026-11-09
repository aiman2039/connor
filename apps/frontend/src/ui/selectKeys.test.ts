import { describe, expect, it } from 'vitest';

import { edgeEnabled, stepEnabled, typeAhead } from './selectKeys.js';

const options = [
  { label: 'Role: all' },
  { label: 'backend', disabled: true },
  { label: 'binary' },
  { label: 'cli' },
  { label: 'core' },
];

describe('select keys', () => {
  it('steps over disabled options and stops at the ends', () => {
    expect(stepEnabled(options, 0, 1)).toBe(2);
    expect(stepEnabled(options, 2, -1)).toBe(0);
    expect(stepEnabled(options, 4, 1)).toBe(4);
    expect(stepEnabled(options, 0, -1)).toBe(0);
  });

  it('finds the first and last enabled option', () => {
    expect(edgeEnabled(options, false)).toBe(0);
    expect(edgeEnabled(options, true)).toBe(4);
    expect(edgeEnabled([{ label: 'x', disabled: true }], false)).toBe(-1);
  });

  it('matches typed prefixes and cycles on a repeated letter', () => {
    expect(typeAhead(options, 'b', 0)).toBe(2);
    expect(typeAhead(options, 'c', 0)).toBe(3);
    expect(typeAhead(options, 'cc', 3)).toBe(4);
    expect(typeAhead(options, 'co', 3)).toBe(4);
    expect(typeAhead(options, 'cl', 3)).toBe(3);
    expect(typeAhead(options, 'z', 0)).toBe(-1);
    expect(typeAhead(options, '', 0)).toBe(-1);
  });
});
