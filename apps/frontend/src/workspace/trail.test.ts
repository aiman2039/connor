import { describe, expect, it } from 'vitest';
import { chartFootText, pathCrumbs } from './trail.js';

describe('pathCrumbs', () => {
  it('gives one crumb per path segment, the leaf kind from the callback', () => {
    expect(pathCrumbs('apps/backend/src/main.rs', (leaf) => (leaf ? 'file' : 'folder'))).toEqual([
      { path: 'apps', label: 'apps', kind: 'folder' },
      { path: 'apps/backend', label: 'backend', kind: 'folder' },
      { path: 'apps/backend/src', label: 'src', kind: 'folder' },
      { path: 'apps/backend/src/main.rs', label: 'main.rs', kind: 'file' },
    ]);
  });
});

describe('chartFootText', () => {
  const base = { overview: true, graphMode: 'components' as const, level: { kind: 'root', path: '' }, shown: 22, total: 37, links: 10, capped: false, canShowMore: false };

  it('counts components at the root and parts below it', () => {
    expect(chartFootText(base)).toBe('22 components · 10 links');
    expect(chartFootText({ ...base, level: { kind: 'folder', path: 'apps/backend' } })).toBe('22 parts · 10 links · apps/backend');
  });

  it('says how many are hidden and when only search finds the rest', () => {
    expect(chartFootText({ ...base, capped: true, canShowMore: true })).toBe('22 of 37 components · 10 links');
    expect(chartFootText({ ...base, capped: true })).toBe('22 of 37 components · 10 links · search finds the rest');
  });

  it('shows only the path for an open file', () => {
    expect(chartFootText({ ...base, overview: false, level: { kind: 'file', path: 'a/b.ts' } })).toBe('a/b.ts');
  });
});
