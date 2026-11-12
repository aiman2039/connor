import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { TopBar } from './TopBar.js';
import { GRAPH_VIEWS, graphView, ViewSwitch } from './ViewSwitch.js';
import { paletteCommands, RESCAN_COMMAND } from '../usePreviews.js';
import { attentionCount } from './headerModel.js';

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
    // One labelled dropdown names the view: `View: Matrix`.
    expect(html).toContain('View: Matrix');
    expect(html).not.toContain('graph-seg');
  });

  it('names the settings tab Settings and makes the index badge a rescan button', () => {
    const html = renderToStaticMarkup(
      <TopBar
        activeTab="workspace"
        setActiveTab={noop}
        repo="connor / main"
        scope={null}
        onScope={noop}
        onSearch={noop}
        attention={0}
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

  it('shows the serif brand, repo / branch, the search field and the bell count; Settings is a page tab only (#666)', () => {
    const html = renderToStaticMarkup(
      <TopBar
        activeTab="workspace"
        setActiveTab={noop}
        repo="connor / main"
        scope="apps/frontend"
        onScope={noop}
        onSearch={noop}
        attention={2}
        onRefreshUsage={noop}
        health="ok"
        healthState="ok"
        modelAnswered
        gateOff={null}
        source="repo-static"
        graphCommit="1a2b3c4d5e"
        onRescan={noop}
        busy={false}
      />,
    );
    expect(html).toContain('<span class="brand-name">Connor</span>');
    expect(html).toContain('connor / main');
    expect(html).toContain('· apps/frontend');
    expect(html).toContain('Search or run a command…');
    expect(html).toContain('<kbd>⌘K</kbd>');
    expect(html).toContain('aria-label="Notifications: 2"');
    // One place for Settings: the page tab, no gear icon beside the bell.
    expect(html).not.toContain('aria-label="Settings"');
    expect(html.match(/>Settings</g)).toHaveLength(1);
    expect(html).toContain('Folder scan only');
    expect(attentionCount([{ status: 'blocked' }, { status: 'done' }, { status: 'working' }, { status: 'idle' }, { status: 'error' }])).toBe(3);
  });
});
