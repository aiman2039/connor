import { describe, expect, it } from 'vitest';

import { inspectorTab } from './workspace/Dock.js';

describe('dock focus', () => {
  it('shows the Inspector on a chart pick unless the Agent tab waits for an approval', () => {
    expect(inspectorTab('agent', false)).toBe('inspector');
    expect(inspectorTab('agent', true)).toBe('agent');
    expect(inspectorTab('queue', true)).toBe('inspector');
    expect(inspectorTab('claims', false)).toBe('inspector');
  });
});
