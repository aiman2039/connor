import { describe, expect, it } from 'vitest';

import { isUndeclared, runtimeEdgeLabel, runtimeEdgeStyle, runtimeOverlay, runtimeSummary } from './runtimeView.js';
import type { ComponentIntent, RuntimeEdge } from '../api/types.js';

const edges: RuntimeEdge[] = [
  { from: 'apps/cli', to: 'apps/backend/src/check', count: 3, examples: ['run', 'stage'] },
  { from: 'apps/cli', to: 'apps/backend/src/graph', count: 2, examples: ['build', 'run'] },
  { from: 'apps/backend/src/check', to: 'apps/backend/src/graph', count: 4, examples: ['load'] },
];
const intents: ComponentIntent[] = [
  { component: 'apps/cli', file: 'apps/cli/.connor.md', uses: ['apps/backend/src/check'], never: [] },
];

describe('runtime overlay', () => {
  it('rolls edges up to visible nodes, sums counts and drops inner edges', () => {
    expect(runtimeOverlay(edges, ['apps/cli', 'apps/backend'], null)).toEqual([
      {
        from: 'apps/cli',
        to: 'apps/backend',
        count: 5,
        examples: ['run', 'stage', 'build'],
        pairs: ['apps/cli → apps/backend/src/check', 'apps/cli → apps/backend/src/graph'],
        undeclared: [],
      },
    ]);
  });

  it('marks pairs the spec does not declare in compare mode', () => {
    const visible = ['apps/cli', 'apps/backend/src/check', 'apps/backend/src/graph'];
    const out = runtimeOverlay(edges, visible, intents);
    expect(out.map((e) => [e.from, e.to, e.undeclared.length])).toEqual([
      ['apps/backend/src/check', 'apps/backend/src/graph', 0],
      ['apps/cli', 'apps/backend/src/check', 0],
      ['apps/cli', 'apps/backend/src/graph', 1],
    ]);
    expect(isUndeclared({ from: 'nospec', to: 'x' }, intents)).toBe(false);
  });

  it('styles runtime edges thick, dashed and teal; undeclared ones red with a label', () => {
    const [declared, undeclared] = runtimeOverlay(edges.slice(0, 2), ['apps/cli', 'apps/backend/src/check', 'apps/backend/src/graph'], intents);
    expect(runtimeEdgeStyle(declared!)).toEqual({ color: 'var(--runtime)', width: 3.4, dash: '8 5' });
    expect(runtimeEdgeLabel(declared!)).toBe('×3');
    expect(runtimeEdgeStyle(undeclared!).color).toBe('var(--danger)');
    expect(runtimeEdgeLabel(undeclared!)).toBe('undeclared ×2');
    expect(runtimeEdgeStyle({ ...declared!, count: 1_000_000 }).width).toBe(6);
  });

  it('summarizes the import for a toast', () => {
    const report = { edges, unmapped: 2, records: 40, skipped: 0 };
    expect(runtimeSummary(report, null)).toBe('Runtime: 3 edge(s) from 40 record(s), 2 unmapped');
    const compare = runtimeOverlay(edges, ['apps/cli', 'apps/backend/src/graph', 'apps/backend/src/check'], intents);
    expect(runtimeSummary(report, compare)).toBe(
      'Runtime: 3 edge(s) from 40 record(s), 2 unmapped; 1 undeclared at runtime',
    );
  });
});
