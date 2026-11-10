import { describe, expect, it } from 'vitest';

import { cardDrafts, edgeDrafts, layerDraft, effectsList, exposeDraft, findingLine, overlayDrafts, previewText, statementDraft, statementText } from './specEdit.js';

describe('card actions', () => {
  const drafts = cardDrafts('apps/cli', ['apps/cli', 'apps/backend', 'apps/frontend'], ['app', 'service']);

  it('forbids a dependency on a picked card, never on itself or a listed one', () => {
    const listed = cardDrafts('apps/cli', ['apps/cli', 'apps/backend', 'apps/frontend'], [], ['apps/frontend'])[0]!.draft.ask!;
    expect(listed.choices!.map((c) => c.value)).toEqual(['apps/backend']);
    const forbid = drafts.find((d) => d.label === 'Forbid dependency on…')!.draft;
    expect(forbid.component).toBe('apps/cli');
    expect(forbid.ask!.choices!.map((c) => c.value)).toEqual(['apps/backend', 'apps/frontend']);
    expect(forbid.ask!.build('apps/backend')).toEqual([{ kind: 'add_never', target: 'apps/backend' }]);
    expect(forbid.ask!.build('')).toBeNull();
  });

  it('sets or clears the layer, and sets effects', () => {
    const layer = drafts.find((d) => d.label === 'Set layer…')!.draft.ask!;
    expect(layer.build('service')).toEqual([{ kind: 'set_layer', layer: 'service' }]);
    expect(layer.build('-')).toEqual([{ kind: 'set_layer', layer: null }]);
    const effects = drafts.find((d) => d.label === 'Set effects…')!.draft.ask!;
    expect(effects.build('none')).toEqual([{ kind: 'set_effects', effects: [] }]);
    expect(effects.build('fs, net')).toEqual([{ kind: 'set_effects', effects: ['fs', 'net'] }]);
    expect(effectsList(' ')).toEqual([]);
  });
});

describe('edge actions', () => {
  it('declares an undeclared dependency and allows a finding with a reason', () => {
    const drafts = edgeDrafts('a', 'b', ['C0004']);
    expect(drafts.map((d) => d.label)).toEqual(['Declare (uses)', 'Allow C0004 with reason…']);
    expect(drafts[0]!.draft).toMatchObject({ component: 'a', edits: [{ kind: 'add_uses', target: 'b' }] });
    expect(drafts[1]!.draft.ask!.build('  later ')).toEqual([{ kind: 'add_allow', code: 'C0004', target: 'b', reason: 'later' }]);
    expect(drafts[1]!.draft.ask!.build(' ')).toBeNull();
    expect(edgeDrafts('a', 'b', [])).toEqual([]);
    expect(edgeDrafts('a', 'b', ['C0015']).length).toBe(0);
  });

  it('edits the one component pair behind a rolled-up edge', () => {
    const overlay = [{ from: 'apps', to: 'crates', codes: ['C0004'], pairs: ['apps/cli → crates/x'] }];
    expect(overlayDrafts(overlay, 'apps', 'crates')[0]!.draft).toMatchObject({ component: 'apps/cli', edits: [{ kind: 'add_uses', target: 'crates/x' }] });
    expect(overlayDrafts(overlay, 'crates', 'apps')).toEqual([]);
  });

  it('exposes the symbol a C0019 names', () => {
    const help = 'use an exposed symbol of `b`, or add `Config` to `expose` in `b/.connor.md`';
    expect(exposeDraft({ target: 'b', help })).toMatchObject({ component: 'b', edits: [{ kind: 'add_expose', name: 'Config' }] });
    expect(exposeDraft({ target: 'b', help: null })).toBeNull();
  });
});

describe('a card dropped in another band', () => {
  it('proposes its layer and snaps back on cancel', () => {
    let back = 0;
    const draft = layerDraft('apps/cli', 'service', () => (back += 1));
    expect(draft).toMatchObject({ component: 'apps/cli', edits: [{ kind: 'set_layer', layer: 'service' }] });
    draft.onCancel!();
    expect(back).toBe(1);
  });
});

describe('statements', () => {
  it('turns holds into unverified and back', () => {
    expect(statementText('holds "a \\"b\\" c"')).toBe('a "b" c');
    expect(statementText('uses x')).toBeNull();
    const holds = statementDraft({ kind: 'holds', component: 'a', label: 'holds "works"' })!;
    expect(holds.label).toBe('Mark unverified…');
    expect(holds.draft.ask!.build('flaky')).toEqual([{ kind: 'to_unverified', text: 'works', reason: 'flaky' }]);
    const unverified = statementDraft({ kind: 'unverified', component: 'a', label: 'unverified "fast"' })!;
    expect(unverified.draft.ask!.build('a.tests::fast')).toEqual([{ kind: 'to_holds', text: 'fast', by: ['a.tests::fast'] }]);
    expect(statementDraft({ kind: 'uses', component: 'a', label: 'uses b' })).toBeNull();
  });
});

describe('preview text', () => {
  it('says how many findings the edit adds and removes', () => {
    const f = { code: 'C0010', component: 'a', target: 'b', message: 'a calls b' };
    expect(previewText({ added: [f, f], removed: [f] })).toBe('This edit adds 2 findings · removes 1 finding.');
    expect(previewText({ added: [], removed: [] })).toBe('This edit adds and removes no finding.');
    expect(findingLine(f)).toBe('C0010 a → b: a calls b');
    expect(findingLine({ ...f, component: null, target: null })).toBe('C0010: a calls b');
  });
});
