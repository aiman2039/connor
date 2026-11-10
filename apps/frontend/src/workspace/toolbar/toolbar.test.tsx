import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { TopBar } from './TopBar.js';
import { GRAPH_VIEWS, graphView, ViewSwitch } from './ViewSwitch.js';
import { paletteCommands, RESCAN_COMMAND } from '../usePreviews.js';

const noop = () => {};

describe('canvas toolbar (#656)', () => {
  it('puts the matrix in the graph view switch, on only in the components mode', () => {
    expect(GRAPH_VIEWS).toEqual(['components', 'matrix', 'files', 'functions']);
    expect(graphView('components', true)).toBe('matrix');
    expect(graphView('components', false)).toBe('components');
    expect(graphView('files', true)).toBe('files');
  });

  it('names the edge kinds popover Edges, not Layers', () => {
    const html = renderToStaticMarkup(
      <ViewSwitch view="matrix" onView={noop} deps data={false} tree={false} toggleDeps={noop} toggleData={noop} toggleTree={noop} />,
    );
    expect(html).toContain('Edges');
    expect(html).not.toContain('Layers');
    expect(html).toMatch(/aria-pressed="true"[^>]*>Matrix</);
  });

  it('names the settings tab Settings and makes the index badge a rescan button', () => {
    const html = renderToStaticMarkup(
      <TopBar
        activeTab="workspace"
        setActiveTab={noop}
        scope="repo"
        onScope={noop}
        onRefreshUsage={noop}
        health="ok"
        healthState="ok"
        modelAnswered
        gateOff={null}
        source="repo-static+scip"
        graphCommit=""
        onRescan={noop}
        busy={false}
      />,
    );
    expect(html).toContain('>Settings<');
    expect(html).not.toContain('>Rules<');
    expect(html).toMatch(/<button class="badge index-badge"[^>]*>.*Code index ready/);
  });

  it('adds rescan to the palette once', () => {
    const other = { ...RESCAN_COMMAND, name: 'claims', aliases: [] };
    expect(paletteCommands([other]).map((c) => c.name)).toEqual(['claims', 'rescan']);
    expect(paletteCommands([RESCAN_COMMAND]).map((c) => c.name)).toEqual(['rescan']);
  });
});
