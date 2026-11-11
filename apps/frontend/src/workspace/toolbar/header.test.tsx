import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { EdgeMark } from '../../api/types.js';
import { ChartHeader, MarkToggles, ZoomControls } from './ChartHeader.js';
import { ALL_MARKS, chartSummary, markedPairs, toggleMark, zoomPercent } from './headerModel.js';

const set = (...marks: EdgeMark[]) => new Set<EdgeMark>(marks);
const noop = () => {};

describe('chart header (#663)', () => {
  it('counts components, layers, marked edges and the pairs not in spec', () => {
    const counts = markedPairs(
      new Set(['a', 'b', 'c', 'p']),
      [
        { from: 'a', to: 'b', kind: 'data-flow', marks: ['declared', 'code'] },
        { from: 'a', to: 'b', kind: 'uses', marks: ['declared'] },
        { from: 'b', to: 'c', kind: 'data-flow', marks: ['code'] },
        { from: 'p', to: 'a', kind: 'contains' },
        { from: 'a', to: 'c', kind: 'proposed', marks: ['code'] },
        { from: 'a', to: 'hidden', kind: 'data-flow', marks: ['code'] },
        { from: 'b', to: 'a', kind: 'serves' },
      ],
      [{ from: 'c', to: 'a' }],
      [{ from: 'c', to: 'b' }],
    );
    expect(counts).toEqual({ edges: 5, notInSpec: 2 });
    expect(chartSummary({ components: 4, layers: 3, ...counts })).toBe('4 components · 3 layers · 5 edges · 2 not in spec');
    expect(chartSummary({ components: 1, layers: 0, edges: 1, notInSpec: 0 })).toBe('1 component · 1 edge · 0 not in spec');
  });

  it('switches one mark of Show edges', () => {
    const noCode = toggleMark(ALL_MARKS, 'code');
    expect([...noCode]).toEqual(['declared', 'runtime']);
    expect(toggleMark(noCode, 'code')).toEqual(ALL_MARKS);
  });

  it('renders only the title, summary and search; marks and zoom render on their own', () => {
    const html = renderToStaticMarkup(<ChartHeader title="Architecture" summary="4 components · 4 edges · 2 not in spec" search={null} />);
    expect(html).toContain('<h1>Architecture</h1>');
    expect(html).toContain('2 not in spec');
    expect(html).not.toContain('Threads');
    expect(html).not.toContain('mark-toggle');
    const marks = renderToStaticMarkup(<MarkToggles shown={set('declared', 'runtime')} enabled onToggle={noop} />);
    expect(marks).toMatch(/mark-toggle-code"[^>]*aria-pressed="false"/);
    const zoom = renderToStaticMarkup(<ZoomControls value={0.8} onFit={noop} onIn={noop} onOut={noop} onReset={noop} />);
    expect(zoom).toContain('80%');
    expect(zoomPercent(1.155)).toBe('116%');
  });
});
