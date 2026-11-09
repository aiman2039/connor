import { fuzzyScore } from '../ui/fuzzyScore.js';
import { describe, expect, it } from 'vitest';

import { flatResults, levelMatches, searchResults, searchTarget, type SearchResult } from './searchRank.js';
import type { FlowNode } from '../api/types.js';

const slug = (folder: string) => (folder === '.' ? 'root' : folder.replaceAll('/', '__'));

function node(folder: string, title = folder.split('/').pop()!, kind = 'folder'): FlowNode {
  return {
    id: slug(folder),
    slug: slug(folder),
    folder,
    parent: null,
    title,
    oneLiner: '',
    paragraph: '',
    spec: [],
    hasAgentsMd: false,
    hasConnorFile: true,
    status: 'draft',
    freshness: { state: 'unreviewed' },
    x: 0,
    y: 0,
    kind,
  };
}

// apps/backend holds src/{agent,llm,llm/wire}; apps/frontend has no child components.
const components = [
  node('.', 'repo'),
  node('apps/backend', 'connor-backend'),
  node('apps/backend/src/agent'),
  node('apps/backend/src/llm'),
  node('apps/backend/src/llm/wire'),
  node('apps/frontend', 'connor-frontend'),
];

const result = (kind: SearchResult['kind'], path: string, extra: Partial<SearchResult> = {}): SearchResult => ({
  kind,
  key: `${kind}:${path}`,
  label: path.split('/').pop()!,
  detail: path,
  path,
  ...extra,
});

describe('fuzzyScore', () => {
  it('needs every char in order and ranks whole names first', () => {
    expect(fuzzyScore('apps/backend/src/llm', 'xyz')).toBeNull();
    const whole = fuzzyScore('apps/backend/src/llm', 'llm')!;
    const scattered = fuzzyScore('apps/lib/local/main.rs', 'llm')!;
    expect(whole).toBeGreaterThan(scattered);
    expect(fuzzyScore('anything', '')).toBe(0);
  });
});

describe('searchResults', () => {
  it('groups level nodes, components, folders, files and symbols without repeats', () => {
    const groups = searchResults({
      query: 'llm',
      levelNodes: [components[1]!],
      components,
      remote: {
        folders: ['apps/backend/src/llm', 'docs/llm'],
        files: ['apps/backend/src/llm/mod.rs'],
        symbols: [{ name: 'llm_client', kind: 'Function', file: 'apps/backend/src/llm/mod.rs', line: 4 }],
      },
    });
    expect(groups.map((g) => g.kind)).toEqual(['component', 'folder', 'file', 'symbol']);
    const comps = groups[0]!.results.map((r) => r.path);
    expect(comps[0]).toBe('apps/backend/src/llm');
    // The component folder is not repeated under Folders.
    expect(groups[1]!.results.map((r) => r.path)).toEqual(['docs/llm']);
    expect(groups[3]!.results[0]).toMatchObject({ label: 'llm_client', detail: 'apps/backend/src/llm/mod.rs:4', line: 4 });
    expect(flatResults(groups).length).toBe(comps.length + 3);
  });

  it('lists matching level nodes first and drops them from components', () => {
    const groups = searchResults({ query: 'backend', levelNodes: [components[1]!], components, remote: null });
    expect(groups[0]).toMatchObject({ kind: 'level' });
    expect(groups[0]!.results[0]!.id).toBe('apps__backend');
    expect(groups.find((g) => g.kind === 'component')?.results.some((r) => r.id === 'apps__backend') ?? false).toBe(false);
  });

  it('is empty for a blank query', () => {
    expect(searchResults({ query: '  ', levelNodes: components, components, remote: null })).toEqual([]);
  });
});

describe('levelMatches', () => {
  it('matches by title or folder; blank = no filter', () => {
    expect(levelMatches(components, '')).toBeNull();
    const hits = levelMatches(components, 'frontend')!;
    expect([...hits]).toEqual(['apps__frontend']);
  });
});

describe('searchTarget', () => {
  it('a nested component goes to its outer component level', () => {
    const t = searchTarget(result('component', 'apps/backend/src/llm', { id: 'apps__backend__src__llm' }), components, 'components');
    expect(t).toEqual({
      kind: 'level',
      crumbs: [{ path: 'apps/backend', label: 'connor-backend', kind: 'folder' }],
      select: { id: 'apps__backend__src__llm' },
    });
    const deeper = searchTarget(result('component', 'apps/backend/src/llm/wire', { id: 'w' }), components, 'components');
    expect(deeper.kind === 'level' && deeper.crumbs.map((c) => c.path)).toEqual(['apps/backend', 'apps/backend/src/llm']);
  });

  it('a top-level component stays on the root level', () => {
    const t = searchTarget(result('component', 'apps/backend', { id: 'apps__backend' }), components, 'components');
    expect(t).toEqual({ kind: 'level', crumbs: [], select: { id: 'apps__backend' } });
  });

  it('a file of a component with child components is in its own-files view', () => {
    const t = searchTarget(result('file', 'apps/backend/src/lib.rs'), components, 'components');
    expect(t).toEqual({
      kind: 'level',
      crumbs: [
        { path: 'apps/backend', label: 'connor-backend', kind: 'folder' },
        { path: 'apps/backend', label: 'own files', kind: 'folder', view: 'own' },
      ],
      select: { folder: 'apps/backend/src/lib.rs' },
    });
  });

  it('a file deep in a leaf component goes through plain folders', () => {
    const t = searchTarget(result('file', 'apps/frontend/src/ui/App.tsx'), components, 'components');
    expect(t.kind === 'level' && t.crumbs.map((c) => `${c.path}${c.view ? '#own' : ''}`)).toEqual([
      'apps/frontend',
      'apps/frontend/src',
      'apps/frontend/src/ui',
    ]);
  });

  it('a folder that holds components opens its own level', () => {
    const t = searchTarget(result('folder', 'apps/backend/src'), components, 'components');
    expect(t).toEqual({
      kind: 'level',
      crumbs: [
        { path: 'apps/backend', label: 'connor-backend', kind: 'folder' },
        { path: 'apps/backend/src', label: 'src', kind: 'folder' },
      ],
      select: null,
    });
  });

  it('files mode uses plain folders; symbols open the file; level nodes just select', () => {
    const t = searchTarget(result('file', 'apps/backend/src/lib.rs'), components, 'files');
    expect(t.kind === 'level' && t.crumbs.map((c) => c.path)).toEqual(['apps', 'apps/backend', 'apps/backend/src']);
    expect(searchTarget(result('symbol', 'a.rs', { line: 7 }), components, 'components')).toEqual({ kind: 'open', path: 'a.rs', line: 7 });
    expect(searchTarget(result('level', 'x', { id: 'n1' }), components, 'components')).toEqual({ kind: 'select', id: 'n1' });
  });
});
