import { describe, expect, it } from 'vitest';
import type { CheckCoverage } from '../api/types.js';
import { coverageGaps, coverageText, gapText, hasNoBoundary } from './coverage.js';

const coverage: CheckCoverage = {
  rules: [
    {
      rule: 'flows for entries',
      required: true,
      covered: 1,
      total: 2,
      gaps: [{ file: 'apps/api/src/routes.rs', line: 9, component: 'apps/api', target: 'Routes::health', label: 'GET /health -> health', baselined: true }],
    },
    {
      rule: 'boundary',
      required: false,
      covered: 1,
      total: 3,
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

  it('marks only the component itself as having no boundary', () => {
    expect(hasNoBoundary(coverage, 'apps/api')).toBe(true);
    expect(hasNoBoundary(coverage, 'apps')).toBe(false);
  });
});
