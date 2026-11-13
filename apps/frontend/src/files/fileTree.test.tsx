import { describe, expect, it } from 'vitest';

import { levelMarks } from './FileTree.js';

describe('file tree marks', () => {
  it('marks tool-owned entries read-only and .env files secret', () => {
    expect(levelMarks({ readOnly: ['.git', '.connor-state'], secrets: ['.env'] })).toEqual({ '.git': 'read-only', '.connor-state': 'read-only', '.env': 'secret' });
    expect(levelMarks({})).toEqual({});
  });
});
