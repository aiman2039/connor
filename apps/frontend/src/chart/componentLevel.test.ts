import { describe, expect, it } from 'vitest';

import {
  EXTERNAL_KIND,
  OWN_FILES_KIND,
  canDrill,
  childComponents,
  componentLevel,
  edgesWithin,
  ownerComponent,
  splitOwnEntries,
  withoutIdleRoot,
  expandParts,
} from './componentLevel.js';
import type { ExploredLevel, FlowEdge, FlowNode } from '../api/types.js';

const slug = (folder: string) => (folder === '.' ? 'root' : folder.replaceAll('/', '__'));

function node(folder: string, kind = 'folder', title = folder.split('/').pop()!): FlowNode {
  return {
    id: slug(folder),
    slug: slug(folder),
    folder,
    parent: null,
    title,
    oneLiner: `${title} one-liner`,
    paragraph: '',
    spec: [],
    hasAgentsMd: false,
    hasConnorFile: kind === 'folder',
    status: 'draft',
    freshness: { state: 'unreviewed' },
    x: 0,
    y: 0,
    kind,
  };
}

const edge = (from: string, to: string, kind = 'data-flow', label: string | null = null): FlowEdge => ({
  from: slug(from),
  to: slug(to),
  kind,
  label,
});

// apps/backend (crate) holds src/{agent,llm,llm/wire}; apps/cli is outside.
const components = [
  node('.', 'folder', 'repo'),
  node('apps/backend', 'folder', 'connor-backend'),
  node('apps/backend/src/agent'),
  node('apps/backend/src/llm'),
  node('apps/backend/src/llm/wire'),
  node('apps/cli', 'folder', 'connor-cli'),
];

describe('childComponents', () => {
  it('skips plain folders and keeps only the nearest components', () => {
    const folders = (path: string) => childComponents(components, path).map((c) => c.folder);
    expect(folders('apps/backend/src')).toEqual(['apps/backend/src/agent', 'apps/backend/src/llm']);
    expect(folders('apps/backend')).toEqual(['apps/backend/src/agent', 'apps/backend/src/llm']);
    expect(folders('apps/backend/src/agent')).toEqual([]);
    expect(folders('.')).toEqual(['apps/backend', 'apps/cli']);
  });

  it('finds the deepest component that holds a folder', () => {
    expect(ownerComponent(components, 'apps/backend/src')?.folder).toBe('apps/backend');
    expect(ownerComponent(components, 'apps/backend')?.folder).toBe('apps/backend');
    expect(ownerComponent(components, 'docs')?.folder).toBe('.');
  });
});

describe('splitOwnEntries', () => {
  it('drops child components and descends into folders that hold them', () => {
    const level = {
      nodes: [
        node('apps/backend/src/agent'),
        node('apps/backend/src/llm'),
        node('apps/backend/src/lib.rs', 'file'),
        node('apps/backend/src/util', 'folder'),
      ],
    };
    const split = splitOwnEntries(level, ['apps/backend/src/agent', 'apps/backend/src/llm']);
    expect(split.own.map((n) => n.folder)).toEqual(['apps/backend/src/lib.rs', 'apps/backend/src/util']);
    expect(split.descend).toEqual([]);
    const up = splitOwnEntries({ nodes: [node('apps/backend/src'), node('apps/backend/Cargo.toml', 'file')] }, [
      'apps/backend/src/agent',
    ]);
    expect(up.descend).toEqual(['apps/backend/src']);
    expect(up.own.map((n) => n.folder)).toEqual(['apps/backend/Cargo.toml']);
  });

  it('keeps explorer edges between own entries only', () => {
    const own = [node('a/x.rs', 'file'), node('a/y.rs', 'file')];
    const edges = edgesWithin([{ edges: [edge('a/x.rs', 'a/y.rs', 'import'), edge('a/x.rs', 'a/llm', 'import')] }], own);
    expect(edges.map((e) => `${e.from}>${e.to}`)).toEqual(['a__x.rs>a__y.rs']);
  });
});

describe('componentLevel', () => {
  const ownEntries = [node('apps/backend/src/lib.rs', 'file'), node('apps/backend/src/main.rs', 'file')];
  const build = (edges: FlowEdge[], declared: FlowEdge[] = [], own = ownEntries) =>
    componentLevel({ path: 'apps/backend/src', components, edges, declared, ownEntries: own })!;

  it('is null for a folder without components (plain explorer level)', () => {
    expect(componentLevel({ path: 'apps/backend/src/agent', components, edges: [], declared: [], ownEntries: [] })).toBeNull();
  });

  it('shows child components, one own-files node and edges rolled up to them', () => {
    const level = build([
      edge('apps/backend/src/agent', 'apps/backend/src/llm', 'data-flow', 'complete()'),
      // A grandchild rolls up to its child component; labels merge.
      edge('apps/backend/src/agent', 'apps/backend/src/llm/wire', 'data-flow', 'encode()'),
      // The crate's own files (lib.rs, main.rs) call into llm.
      edge('apps/backend', 'apps/backend/src/llm', 'data-flow', 'load()'),
      edge('apps/backend', 'apps/backend/src/llm', 'contains', 'contains'),
      // Inside one child: dropped.
      edge('apps/backend/src/llm/wire', 'apps/backend/src/llm'),
    ]);
    expect(level.nodes.map((n) => n.id)).toEqual([
      'apps__backend__src__agent',
      'apps__backend__src__llm',
      'own:apps/backend/src',
    ]);
    const own = level.nodes.find((n) => n.kind === OWN_FILES_KIND)!;
    expect(own.title).toBe('connor-backend (own files)');
    expect(own.oneLiner).toBe('lib.rs, main.rs');
    expect(own.folder).toBe('apps/backend/src');
    expect(level.edges.map((e) => `${e.from}>${e.to}:${e.label}`)).toEqual([
      'apps__backend__src__agent>apps__backend__src__llm:complete(), encode()',
      'own:apps/backend/src>apps__backend__src__llm:load()',
    ]);
  });

  it('draws outside components as stubs, one per component', () => {
    const level = build([
      edge('apps/cli', 'apps/backend/src/llm', 'data-flow', 'ask()'),
      edge('apps/cli', 'apps/backend/src/agent', 'data-flow', 'run()'),
      // Does not touch a child component: no stub for it.
      edge('apps/cli', 'apps/backend'),
    ]);
    const stubs = level.nodes.filter((n) => n.kind === EXTERNAL_KIND);
    expect(stubs.map((n) => [n.id, n.title, n.folder])).toEqual([['ext:apps__cli', 'connor-cli', 'apps/cli']]);
    expect(level.edges.map((e) => `${e.from}>${e.to}`)).toEqual([
      'ext:apps__cli>apps__backend__src__agent',
      'ext:apps__cli>apps__backend__src__llm',
    ]);
  });

  it('keeps every declared uses, also where code links the pair (#717)', () => {
    const level = build(
      [edge('apps/backend/src/agent', 'apps/backend/src/llm', 'call-import', 'llm')],
      [
        edge('apps/backend/src/agent', 'apps/backend/src/llm', 'uses', 'uses (declared)'),
        edge('apps/backend/src/llm', 'apps/backend/src/agent', 'uses', 'uses (declared)'),
      ],
    );
    expect(level.edges.map((e) => `${e.from}>${e.to}:${e.kind}`)).toEqual([
      'apps__backend__src__agent>apps__backend__src__llm:call-import',
      'apps__backend__src__agent>apps__backend__src__llm:uses',
      'apps__backend__src__llm>apps__backend__src__agent:uses',
    ]);
  });

  it('keeps a declared uses to an outside component', () => {
    const level = build([], [edge('apps/backend/src/agent', 'apps/cli', 'uses', 'uses (declared)')]);
    expect(level.edges.map((e) => `${e.from}>${e.to}:${e.kind}`)).toEqual(['apps__backend__src__agent>ext:apps__cli:uses']);
    expect(level.nodes.some((n) => n.id === 'ext:apps__cli')).toBe(true);
  });

  it('has no own-files node when every file is in a child component', () => {
    const level = build([edge('apps/backend', 'apps/backend/src/llm')], [], []);
    expect(level.nodes.some((n) => n.kind === OWN_FILES_KIND)).toBe(false);
    expect(level.edges).toEqual([]);
  });
});

describe('canDrill', () => {
  it('drills folders, files, own-files groups and stubs, not symbols', () => {
    expect(['folder', 'file', OWN_FILES_KIND, EXTERNAL_KIND, 'fn'].map((kind) => canDrill({ kind }))).toEqual([
      true,
      true,
      true,
      true,
      false,
    ]);
  });
});

describe('withoutIdleRoot', () => {
  const nodes = [{ id: 'root', folder: '.' }, { id: 'a', folder: 'a' }];

  it('drops a root with only containment edges', () => {
    expect(withoutIdleRoot(nodes, [{ from: 'root', to: 'a', kind: 'contains' }]).map((n) => n.id)).toEqual(['a']);
  });

  it('keeps a root with a dependency', () => {
    expect(withoutIdleRoot(nodes, [{ from: 'a', to: 'root', kind: 'dependency' }])).toHaveLength(2);
  });
});

describe('expandParts', () => {
  const entry = (id: string, kind: string) => ({ id, folder: id, kind }) as FlowNode;
  const level = (nodes: FlowNode[], edges: FlowEdge[] = []) => ({ path: '', kind: 'folder', nodes, edges, truncated: false }) as ExploredLevel;

  it('opens folders and keeps the links between parts', async () => {
    const first = level([entry('c/src', 'folder'), entry('c/Cargo.toml', 'file')]);
    const src = level([entry('c/src/a.rs', 'file'), entry('c/src/b.rs', 'file')], [{ from: 'c/src/a.rs', to: 'c/src/b.rs' } as FlowEdge]);
    const out = await expandParts(first, async () => src);
    expect(out.nodes.map((n) => n.id)).toEqual(['c/Cargo.toml', 'c/src/a.rs', 'c/src/b.rs']);
    expect(out.edges).toHaveLength(1);
  });

  it('keeps a folder as one card when opening it passes the limit', async () => {
    const first = level([entry('c/lib', 'folder')]);
    const big = level(Array.from({ length: 5 }, (_, i) => entry(`c/lib/${i}`, 'file')));
    const out = await expandParts(first, async () => big, 4);
    expect(out.nodes.map((n) => n.id)).toEqual(['c/lib']);
  });

  it('leaves the component metadata files out', async () => {
    const first = level([entry('c/.connor.jsonc', 'file'), entry('c/.connor.md', 'file'), entry('c/a.ts', 'file')]);
    const out = await expandParts(first, async () => level([]));
    expect(out.nodes.map((n) => n.id)).toEqual(['c/a.ts']);
  });

  it('always opens src', async () => {
    const first = level([entry('c/package.json', 'file'), entry('c/src', 'folder')]);
    const big = level(Array.from({ length: 5 }, (_, i) => entry(`c/src/${i}.ts`, 'file')));
    const out = await expandParts(first, async () => big, 4);
    expect(out.nodes).toHaveLength(6);
  });
});
