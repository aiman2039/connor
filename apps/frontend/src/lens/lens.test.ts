import { describe, expect, it } from 'vitest';

import type { OverlayEdge } from '../chart/claims.js';
import { planMap } from '../threadmap/planMap.js';
import { LENSES, layerLens, lensForKey, lensLegend, lensView, readLens, type Lens } from './lens.js';

const check: OverlayEdge[] = [{ from: 'a', to: 'b', status: 'undeclared', pairs: ['a → b'], codes: ['C0004'] }];
const inputs = {
  check,
  flow: { edges: [{ verdict: 'proven' as const }] },
  compare: { edges: [{ change: 'added' as const }] },
  runtime: [{ from: 'a', to: 'b', count: 1, pairs: ['a → b'], examples: [], undeclared: [] }],
  thread: { edges: [{ kind: 'added' as const }] },
  plan: planMap({ scope: 'a', proposal: { title: 't', steps: [{ text: 's', files: ['a/x.ts'], kind: 'edit' }], verify: '' } }, ['a'], null),
};
const extras = { code: true, proposals: 0, upward: 0 };

describe('lensView', () => {
  it('draws exactly the overlay of the active lens', () => {
    const drawn = (lens: Lens) =>
      Object.entries(lensView(lens, inputs))
        .filter(([k, v]) => k !== 'shade' && k !== 'schematic' && v !== null)
        .map(([k]) => k);
    expect(drawn('schematic')).toEqual(['check']);
    expect(drawn('structure')).toEqual([]);
    expect(drawn('rules')).toEqual(['check']);
    expect(drawn('flow')).toEqual(['flow']);
    expect(drawn('change')).toEqual(['compare']);
    expect(drawn('runtime')).toEqual(['runtime']);
    expect(drawn('thread')).toEqual(['thread']);
    expect(drawn('plan')).toEqual(['plan']);
    expect(LENSES.filter((l) => lensView(l.id, inputs).shade).map((l) => l.id)).toEqual(['change']);
  });

  it('structure draws the same edges as today with every overlay off', () => {
    const off = { check: null, flow: null, compare: null, runtime: null, thread: null, plan: null };
    expect(lensView('structure', inputs)).toEqual({ ...off, shade: false, schematic: false });
    expect(lensView('rules', off)).toEqual({ ...off, shade: false, schematic: false });
    expect(LENSES.filter((l) => lensView(l.id, inputs).schematic).map((l) => l.id)).toEqual(['schematic']);
  });

  it('every lens returns one legend that matches its edges', () => {
    const titles: Record<Lens, string> = { schematic: 'Check', structure: 'Code', rules: 'Check', flow: 'Flow', change: 'Compare', runtime: 'Runtime', thread: 'Thread', plan: 'Plan' };
    for (const { id } of LENSES) {
      const legend = lensLegend(lensView(id, inputs), extras);
      expect(legend.length, id).toBeGreaterThan(0);
      expect(legend[0]!.title, id).toBe(titles[id]);
      const overlays = legend.filter((g) => g.title !== 'Code' && g.title !== 'Other');
      expect(overlays.length, id).toBe(id === 'structure' ? 0 : 1);
    }
    expect(lensLegend(lensView('rules', inputs), extras)[0]!.rows.map((r) => r.key)).toEqual(['undeclared']);
  });
});

describe('lens keys and storage', () => {
  it('maps 1–8 to the lenses in order and ignores other keys', () => {
    expect(['1', '2', '3', '4', '5', '6', '7', '8'].map(lensForKey)).toEqual(LENSES.map((l) => l.id));
    expect(lensForKey('9')).toBeNull();
    expect(lensForKey('12')).toBeNull();
    expect(lensForKey('')).toBeNull();
  });

  it('reads a stored lens and falls back to the schematic', () => {
    expect(readLens('change')).toBe('change');
    expect(readLens(null)).toBe('schematic');
    expect(readLens('violations')).toBe('schematic');
  });
});

describe('layer view', () => {
  it('offers By layer in the Schematic and Code lenses only', () => {
    expect(LENSES.filter((l) => layerLens(l.id)).map((l) => l.id)).toEqual(['schematic', 'structure']);
  });
  it('names the lenses in plain words, with the precise term first in the tooltip', () => {
    expect(LENSES.map((l) => l.label)).toEqual(['Design', 'Code links', 'Rule check', 'Flows', 'Changes', 'Live calls', 'Agent work', 'Plan']);
    expect(LENSES.map((l) => l.hint.split(':')[0])).toEqual(['Schematic', 'Code', 'Rules', 'Flow', 'Change', 'Runtime', 'Thread', 'Plan']);
  });

  it('gives every lens a short plain line and a tooltip for the dropdown', () => {
    for (const l of LENSES) {
      expect(l.short.length).toBeGreaterThan(0);
      expect(l.short.length).toBeLessThanOrEqual(24);
      expect(l.hint.length).toBeGreaterThan(l.short.length);
    }
  });
});
