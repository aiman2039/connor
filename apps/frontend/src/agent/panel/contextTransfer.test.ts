import { describe, expect, it } from 'vitest';

import { carriesPin, PIN_MIME, pinPathFor, startPinDrag } from '../../api/pinDrag.js';
import { countRows, lessonsMessage, MAX_PINS, withPin } from './contextTransfer.js';

describe('context transfer (#728)', () => {
  it('a dragged file pins itself and a dragged component pins its .connor.md', () => {
    expect(pinPathFor('apps/web/src/main.ts', 'file')).toBe('apps/web/src/main.ts');
    expect(pinPathFor('apps/web/', 'component')).toBe('apps/web/.connor.md');
    expect(pinPathFor('.', 'component')).toBe('.connor.md');
    const data = new Map<string, string>();
    const dt = { setData: (k: string, v: string) => data.set(k, v), effectAllowed: 'all' } as unknown as DataTransfer;
    startPinDrag(dt, 'a/b.rs');
    expect(data.get(PIN_MIME)).toBe('a/b.rs');
    expect(carriesPin([...data.keys()])).toBe(true);
    expect(carriesPin(['Files'])).toBe(false);
  });

  it('a drop adds a pin once and stops at the limit', () => {
    expect(withPin(['a'], 'b')).toEqual(['a', 'b']);
    expect(withPin(['a'], 'a')).toBeNull();
    expect(withPin(Array.from({ length: MAX_PINS }, (_, i) => `f${i}`), 'x')).toBeNull();
  });

  it('save lessons asks for prose in .connor.md and leaves the connor block alone', () => {
    const text = lessonsMessage('apps/web');
    expect(text).toContain('`apps/web`');
    expect(text).toContain('## Lessons');
    expect(text).toContain('Do not change the ```connor block');
  });

  it('context use lists the most used first', () => {
    expect(countRows({ read_file: 2, scip_query: 5, list_dir: 2 })).toEqual([
      ['scip_query', 5],
      ['list_dir', 2],
      ['read_file', 2],
    ]);
    expect(countRows(undefined)).toEqual([]);
  });
});
