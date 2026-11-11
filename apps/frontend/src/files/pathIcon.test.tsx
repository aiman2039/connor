import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { PathIcon } from './TreeIcon.js';

describe('PathIcon', () => {
  it('gives a folder the file tree icon and role colour by its last segment', () => {
    const src = renderToStaticMarkup(<PathIcon path="apps/frontend/src" folder />);
    expect(src).toContain('lucide-folder-code');
    expect(src).toContain('var(--tree-source)');
    const tests = renderToStaticMarkup(<PathIcon path="crates/x/tests" folder />);
    expect(tests).toContain('lucide-folder-check');
    expect(tests).toContain('var(--tree-test)');
  });

  it('keeps a plain folder in the current colour', () => {
    const html = renderToStaticMarkup(<PathIcon path="apps/backend/agent" folder />);
    expect(html).toContain('lucide-folder');
    expect(html).toContain('currentColor');
  });

  it('gives a file its type icon', () => {
    expect(renderToStaticMarkup(<PathIcon path="apps/cli/main.rs" folder={false} />)).toContain('<img');
    expect(renderToStaticMarkup(<PathIcon path="notes.unknownext" folder={false} />)).toContain('lucide-file');
  });
});
