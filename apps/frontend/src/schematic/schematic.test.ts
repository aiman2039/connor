import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckDiagnostic, CheckException, FlowEdge, FlowNode, SpecView } from '../api/types.js';
import { ADJACENT_BAND, OVERLAY_STYLE, claimsOverlay, placeClaims, placementSummary } from '../chart/claims.js';
import { DENSE_CARD } from '../chart/density.js';
import { layoutChart } from '../chart/layout.js';
import { layerModel } from '../layers/layers.js';
import { bandAt, droppedLayer, keepBand, overlayLook, pinSuffix, schematicView, shownEdges, usesRanks, type SchematicInput } from './schematic.js';

const named = (name: string) => ({ name, line: 1 });
const SPECS: SpecView[] = [
  { component: '.', flows: [], layers: ['app', 'service', 'domain', 'infra'].map(named) },
  { component: 'web', flows: [], layer: named('app') },
  { component: 'api', flows: [], layer: named('service') },
  { component: 'core', flows: [], layer: named('domain'), tags: [named('pure')] },
  { component: 'rules', flows: [], layer: named('domain') },
  { component: 'db', flows: [], layer: named('infra') },
];
const FOLDERS = ['web', 'api', 'core', 'rules', 'db'];
const NODES = FOLDERS.map((f) => ({ id: `n-${f}`, folder: f }));

let next = 0;
const uses = (from: string, to: string): CheckClaim => ({
  id: `uses-${from}-${to}-${next++}`,
  component: from,
  kind: 'uses',
  file: `${from}/.connor.md`,
  line: 1,
  from,
  to,
  label: `uses ${to}`,
  verdict: { state: 'proven' },
});
const never = (from: string, to: string): CheckClaim => ({ ...uses(from, to), id: `never-${from}-${to}`, kind: 'never', label: `never ${to}` });
const finding = (code: string, component: string, target: string): CheckDiagnostic => ({
  file: `${component}/x.ts`,
  line: 1,
  code,
  message: code,
  help: null,
  component,
  target,
});
// web → api → core → db (each one band down), api → db skips a band.
const CLAIMS = [uses('web', 'api'), uses('api', 'core'), uses('api', 'db'), uses('core', 'db'), uses('rules', 'db'), never('core', 'web')];
const CODE: FlowEdge[] = [
  { from: 'n-web', to: 'n-api', kind: 'data-flow' },
  { from: 'n-web', to: 'n-api', kind: 'data-flow' },
  { from: 'n-web', to: 'n-api', kind: 'dependency' },
  { from: 'n-api', to: 'n-core', kind: 'call-import' },
  { from: 'n-core', to: 'n-db', kind: 'data-flow' },
  { from: 'n-web', to: 'n-api', kind: 'contains' },
];

function input(diagnostics: CheckDiagnostic[] = [], exceptions: CheckException[] = [], specs = SPECS): SchematicInput {
  return {
    nodes: NODES,
    overlay: claimsOverlay(CLAIMS, exceptions, diagnostics, FOLDERS),
    claims: CLAIMS,
    specs,
    layers: layerModel(specs),
    code: CODE,
  };
}
const red = (view: ReturnType<typeof schematicView>) => view.edges.filter((e) => overlayLook(e).color === 'var(--danger)');

describe('schematicView', () => {
  it('bands by layer and orders a band by tag, then folder', () => {
    const view = schematicView(input());
    expect(view.source).toBe('layers');
    expect(Object.fromEntries(view.bands)).toEqual({ 'n-api': 1, 'n-core': 2, 'n-db': 3, 'n-rules': 2, 'n-web': 0 });
    expect(view.order).toEqual(['n-web', 'n-api', 'n-core', 'n-rules', 'n-db']);
    expect(view.partitions).toBe(view.bands);
  });

  it('with no finding draws only the uses claims, and no red', () => {
    const view = schematicView(input());
    expect(view.edges.map((e) => `${e.from}→${e.to}`)).toEqual(['api→core', 'api→db', 'core→db', 'rules→db', 'web→api']);
    expect(red(view)).toEqual([]);
    expect(view.links).toHaveLength(5);
  });

  it('quiets the proven claims one band down; a skip stays full', () => {
    const view = schematicView(input());
    const adjacent = view.edges.filter((e) => e.adjacent).map((e) => `${e.from}→${e.to}`);
    expect(adjacent).toEqual(['api→core', 'core→db', 'rules→db', 'web→api']);
    const skip = view.edges.find((e) => e.from === 'api' && e.to === 'db')!;
    expect(overlayLook(skip).color).toBe(OVERLAY_STYLE.ok.color);
    expect(overlayLook(skip).className).toContain('overlay-quiet');
  });

  it('folds the code edges of a pair into the claim as evidence', () => {
    const view = schematicView(input());
    expect(view.edges.find((e) => e.from === 'web')!.evidence).toBe('2 data-flow · 1 dependency');
    expect(overlayLook(view.edges.find((e) => e.from === 'web')!).label).toBe('ok · 2 data-flow · 1 dependency');
    expect(view.edges.find((e) => e.from === 'rules')!.evidence).toBe('');
  });

  it('an undeclared call is exactly one red edge', () => {
    const view = schematicView(input([finding('C0004', 'web', 'core')]));
    expect(red(view).map((e) => [e.from, e.to, e.status, e.codes])).toEqual([['web', 'core', 'undeclared', ['C0004']]]);
  });

  it('an upward call is red against the band direction; an allowed one is not red', () => {
    const up = schematicView(input([finding('C0024', 'db', 'api')]));
    const [edge] = red(up);
    expect(edge).toMatchObject({ from: 'db', to: 'api', status: 'forbidden', adjacent: false });
    expect(up.bands.get('n-db')!).toBeGreaterThan(up.bands.get('n-api')!);
    const allowed: CheckException = { code: 'C0024', component: 'db', target: 'api', reason: 'moving', file: 'db/.connor.md', line: 3 };
    const quiet = schematicView(input([], [allowed]));
    expect(red(quiet)).toEqual([]);
    expect(quiet.edges.find((e) => e.from === 'db')!.status).toBe('excepted');
  });

  it('a reach into a symbol that is not exposed is red', () => {
    const view = schematicView(input([finding('C0019', 'web', 'db')]));
    expect(red(view).map((e) => e.status)).toEqual(['unexposed']);
  });

  it('gives each card its rules face', () => {
    const view = schematicView(input());
    expect(view.faces.get('core')).toBe('domain · pure · uses 1 · never 1');
    expect(view.faces.get('web')).toBe('app · uses 1');
  });

  it('gives the same output for the same graph and check, in any input order', () => {
    const a = schematicView(input([finding('C0004', 'web', 'core')]));
    const shuffled = input([finding('C0004', 'web', 'core')]);
    const b = schematicView({ ...shuffled, nodes: [...NODES].reverse(), overlay: [...shuffled.overlay].reverse(), code: [...CODE].reverse(), specs: [...SPECS].reverse() });
    const plain = (v: typeof a) => JSON.stringify({ ...v, bands: [...v.bands], partitions: v.partitions && [...v.partitions], faces: [...v.faces] });
    expect(plain(b)).toBe(plain(a));
  });

  it('keeps every claim drawn, rolled up or hidden by a named filter', () => {
    const view = schematicView(input());
    const all = shownEdges(view, true);
    const budget = shownEdges(view, false);
    expect([all.edges!.length, budget.edges!.length, budget.adjacent]).toEqual([5, 1, 4]);
    const placed = (quiet: Set<string>) => placeClaims(CLAIMS, { visible: FOLDERS, selectedFlow: '', hiddenFilter: 'drill level', quiet });
    expect(placed(all.quiet).size).toBe(CLAIMS.length);
    expect([...placed(all.quiet).values()].filter((p) => p.kind === 'drawn')).toHaveLength(all.edges!.length);
    expect([...placed(budget.quiet).values()].filter((p) => p.kind === 'drawn')).toHaveLength(budget.edges!.length);
    expect(placementSummary(placed(budget.quiet))).toBe(`drawn 1 · rolled 0 · hidden 5 (4 ${ADJACENT_BAND}, 1 never not reached)`);
  });

  it('never hides a finding behind the arrow budget', () => {
    const view = schematicView(input([finding('C0004', 'web', 'core')]));
    expect(shownEdges(view, false).edges!.map((e) => `${e.from}→${e.to}`)).toEqual(['api→db', 'web→core']);
    expect(shownEdges(null, false)).toEqual({ edges: null, quiet: new Set(), adjacent: 0 });
  });
});

describe('bands without layers', () => {
  it('ranks by the longest declared path; a cycle shares one band', () => {
    const claims = [uses('a', 'b'), uses('b', 'c'), uses('a', 'c'), uses('c', 'd'), uses('d', 'c'), uses('d', 'e')];
    expect(Object.fromEntries(usesRanks(['a', 'b', 'c', 'd', 'e', 'lone'], claims))).toEqual({ a: 0, b: 1, c: 2, d: 2, e: 3, lone: 0 });
  });

  it('rolls nested uses up to the visible cards', () => {
    expect(Object.fromEntries(usesRanks(['x', 'y'], [uses('x/inner', 'y/deep'), uses('x', 'x/inner')]))).toEqual({ x: 0, y: 1 });
  });

  it('uses the rank when the root has no layers', () => {
    const view = schematicView(input([], [], [{ component: 'core', flows: [], tags: [named('pure')] }]));
    expect(view.source).toBe('uses');
    expect(Object.fromEntries(view.bands)).toEqual({ 'n-api': 1, 'n-core': 2, 'n-db': 3, 'n-rules': 0, 'n-web': 0 });
    expect(view.faces.get('core')).toBe('pure · uses 1 · never 1');
  });
});

describe('schematic layout', () => {
  const card = { ...DENSE_CARD, columns: 4, titlePx: 15 };
  const flowNodes = NODES.map((n) => ({ id: n.id, slug: n.id, folder: n.folder, title: n.folder, kind: 'folder' }) as FlowNode);

  it('puts each band below the one before and lays out the same twice', async () => {
    const view = schematicView(input([finding('C0024', 'db', 'api')]));
    const run = () => layoutChart(flowNodes, view.links, { card, columns: 4, partitions: view.partitions!, order: view.order });
    const a = await run();
    const b = await run();
    expect([...a.positions]).toEqual([...b.positions]);
    const y = (id: string) => a.positions.get(id)!.y;
    expect(y('n-web')).toBeLessThan(y('n-api'));
    expect(y('n-api')).toBeLessThan(y('n-core'));
    expect(y('n-core')).toBe(y('n-rules'));
    expect(y('n-core')).toBeLessThan(y('n-db'));
    expect(a.positions.get('n-core')!.x).toBeLessThan(a.positions.get('n-rules')!.x);
  });
});

describe('dropping a card in another band', () => {
  // Bands at y 0 (web), 100 (api), 200 (core, rules), 300 (db).
  const positions = new Map([
    ['n-web', { x: 0, y: 0 }],
    ['n-api', { x: 0, y: 100 }],
    ['n-core', { x: 0, y: 200 }],
    ['n-rules', { x: 200, y: 200 }],
    ['n-db', { x: 0, y: 300 }],
  ]);
  const view = schematicView(input());
  const drop = (id: string, y: number) => ({ id, at: { x: 0, y }, positions, direction: 'DOWN' as const });

  it('finds the nearest band along the band axis, leaving the dragged card out', () => {
    expect(bandAt('n-rules', { x: 900, y: 290 }, positions, view.bands, 'DOWN')).toBe(3);
    expect(bandAt('n-web', { x: 0, y: 40 }, positions, view.bands, 'DOWN')).toBe(1);
    expect(bandAt('n-web', { x: 0, y: 0 }, new Map(), view.bands, 'DOWN')).toBeNull();
    const across = new Map([...positions].map(([id, p]) => [id, { x: p.y, y: p.x }]));
    expect(bandAt('n-rules', { x: 10, y: 0 }, across, view.bands, 'RIGHT')).toBe(0);
  });

  it('proposes the layer of the new band, and nothing within the band', () => {
    expect(droppedLayer(view, ['app', 'service', 'domain', 'infra'], drop('n-rules', 310))).toBe('infra');
    expect(droppedLayer(view, ['app', 'service', 'domain', 'infra'], drop('n-rules', 215))).toBeNull();
    const byUses = schematicView(input([], [], [{ component: 'core', flows: [] }]));
    expect(droppedLayer(byUses, [], drop('n-rules', 310))).toBeNull();
    expect(droppedLayer(null, ['app'], drop('n-rules', 310))).toBeNull();
  });
});

describe('dragging in the schematic', () => {
  it('keeps the band axis', () => {
    expect(keepBand({ x: 50, y: 300 }, { x: 0, y: 100 }, 'DOWN', true)).toEqual({ x: 50, y: 100 });
    expect(keepBand({ x: 50, y: 300 }, { x: 0, y: 100 }, 'RIGHT', true)).toEqual({ x: 0, y: 300 });
    expect(keepBand({ x: 50, y: 300 }, { x: 0, y: 100 }, 'DOWN', false)).toEqual({ x: 50, y: 300 });
    expect(keepBand({ x: 50, y: 300 }, undefined, 'DOWN', true)).toEqual({ x: 50, y: 300 });
  });

  it('keeps its own pins', () => {
    expect([pinSuffix(true, true), pinSuffix(false, true), pinSuffix(false, false)]).toEqual([':schematic', ':layers', '']);
  });
});
