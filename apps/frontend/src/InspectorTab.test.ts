import { describe, expect, it } from 'vitest';

import type { FlowNode } from './api/types.js';
import { openLabel } from './InspectorTab.js';

const node = (kind: string, folder: string) => ({ id: folder, slug: folder, folder, title: folder, kind }) as FlowNode;

describe('inspector open button', () => {
  it('says what opening the card does: drill in, open symbols, or open the file', () => {
    expect(openLabel(node('folder', 'apps/cli'))).toBe('Drill in');
    expect(openLabel(node('own-files', 'apps/cli'))).toBe('Drill in');
    // A source file opens its list of symbols; the explorer has none for other files.
    expect(openLabel(node('file', 'apps/cli/src/main.rs'))).toBe('Open symbols');
    expect(openLabel(node('file', 'apps/frontend/src/App.tsx'))).toBe('Open symbols');
    expect(openLabel(node('file', 'README.md'))).toBe('Open file');
    expect(openLabel(node('file', 'Cargo.toml'))).toBe('Open file');
  });
});
