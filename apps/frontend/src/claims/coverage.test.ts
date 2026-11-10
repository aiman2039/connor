import { describe, expect, it } from 'vitest';
import type { CheckCoverage } from '../api/types.js';
import { componentCoverage, coverageGaps, coverageText, gapText, hasNoBoundary } from './coverage.js';

const coverage: CheckCoverage = {
  rules: [
    {
      rule: 'flows for entries',
      required: true,
      covered: 1,
      total: 2,
      totals: { 'apps/api': 2 },
      gaps: [{ file: 'apps/api/src/routes.rs', line: 9, component: 'apps/api', target: 'Routes::health', label: 'GET /health -> health', baselined: true }],
    },
    {
      rule: 'boundary',
      required: false,
      covered: 1,
      total: 3,
      totals: { 'apps/api': 1, 'apps/api/inner': 1, 'apps/web': 1 },
      gaps: [
        { file: 'apps/api/.connor.md', line: null, component: 'apps/api', target: 'boundary', label: 'apps/api', baselined: false },
        { file: 'apps/api/inner/.connor.md', line: null, component: 'apps/api/inner', target: 'boundary', label: 'apps/api/inner', baselined: false },
      ],
    },
  ],
};

describe('coverage', () => {
  it('reads like the check -v line', () => {
    expect(coverageText(coverage)).toBe('entries 1/2 in flows · boundary 1/3');
    expect(coverageText(undefined)).toBe('');
  });

  it('lists the gaps of a card and of the components inside it', () => {
    expect(coverageGaps(coverage, 'apps/api').map((g) => gapText(g.rule.rule, g.gap))).toEqual([
      'GET /health -> health: in no flow',
      'apps/api: no `never` line',
      'apps/api/inner: no `never` line',
    ]);
    expect(coverageGaps(coverage, 'apps/web')).toEqual([]);
  });

  it('gives a card the coverage of its component and the components inside it', () => {
    // apps/api: 2 entries + its own boundary + the inner boundary = 4 items, 3 gaps.
    expect(componentCoverage(coverage, 'apps/api')).toMatchObject({ covered: 1, total: 4, percent: 25 });
    expect(componentCoverage(coverage, 'apps/api/inner')).toMatchObject({ covered: 0, total: 1, percent: 0 });
    expect(componentCoverage(coverage, 'apps/web')).toMatchObject({ covered: 1, total: 1, percent: 100, gaps: [] });
  });

  it('shows no coverage without a check or when no rule counts the component', () => {
    expect(componentCoverage(undefined, 'apps/api')).toBeNull();
    expect(componentCoverage(coverage, 'scripts')).toBeNull();
  });

  it('marks only the component itself as having no boundary', () => {
    expect(hasNoBoundary(coverage, 'apps/api')).toBe(true);
    expect(hasNoBoundary(coverage, 'apps')).toBe(false);
  });
});
