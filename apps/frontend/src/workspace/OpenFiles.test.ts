import { describe, expect, it } from 'vitest';

import { afterClose, withOpenFile } from './OpenFiles.js';

describe('open files', () => {
  it('adds a file once, at the end', () => {
    expect(withOpenFile(['a.ts'], 'b.ts')).toEqual(['a.ts', 'b.ts']);
    expect(withOpenFile(['a.ts', 'b.ts'], 'a.ts')).toEqual(['a.ts', 'b.ts']);
  });

  it('shows the next file after a close, else the one before, else the chart', () => {
    expect(afterClose(['a', 'b', 'c'], 'b')).toBe('c');
    expect(afterClose(['a', 'b', 'c'], 'c')).toBe('b');
    expect(afterClose(['a'], 'a')).toBeNull();
    expect(afterClose(['a'], 'x')).toBeNull();
  });
});
