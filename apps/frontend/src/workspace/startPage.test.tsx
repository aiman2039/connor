import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { START_EXAMPLES, StartPage, startAreas } from './StartPage.js';

const noop = () => undefined;

describe('start page', () => {
  it('lists the components as areas by name, without the root or files', () => {
    const areas = startAreas([
      { folder: 'apps/web', title: 'Web app', oneLiner: 'The screens', kind: 'folder' },
      { folder: '.', title: 'repo', oneLiner: '', kind: 'folder' },
      { folder: 'apps/api', title: 'API', oneLiner: null, kind: 'folder' },
      { folder: 'a.ts', title: 'a.ts', kind: 'file' },
    ]);
    expect(areas).toEqual([
      { folder: 'apps/api', title: 'API', purpose: '' },
      { folder: 'apps/web', title: 'Web app', purpose: 'The screens' },
    ]);
  });

  it('asks one question about the repo and offers examples, areas and the latest tasks', () => {
    const html = renderToStaticMarkup(
      <StartPage
        repo="connor / master"
        areas={[{ folder: 'apps/web', title: 'Web app', purpose: 'The screens' }]}
        hues={new Map([['apps/web', '#4fd1c5']])}
        recent={[{ id: 't1', goal: 'Fix login', provider: 'p', model: 'm', created_ms: 1, status: 'blocked', last_reply: 'Wants to run the tests' } as never]}
        onStart={noop}
        onOpenTask={noop}
        onOpenMap={noop}
      />,
    );
    expect(html).toContain('What would you like to change in <span class="start-repo">connor</span>?');
    for (const ex of START_EXAMPLES) expect(html).toContain(ex.replace(/: $/, '…'));
    expect(html).toContain('Web app');
    expect(html).toContain('Fix login');
    expect(html).toContain('Needs you');
    expect(html).toMatch(/<button[^>]*disabled=""[^>]*>.*Start<\/button>/);
  });
});
