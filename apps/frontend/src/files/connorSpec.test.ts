import { describe, expect, it } from 'vitest';
import { StringStream } from '@codemirror/language';
import { connorSpec, isConnorFence } from './connorSpec.js';

/** (text, style) for each styled token of one line. */
function tokens(line: string): [string, string][] {
  const stream = new StringStream(line, 2, 2);
  const out: [string, string][] = [];
  while (!stream.eol()) {
    const style = connorSpec.token(stream, null);
    if (style) out.push([stream.current(), style]);
    stream.start = stream.pos;
  }
  return out;
}

describe('connor spec highlighting', () => {
  it('matches only the connor info string', () => {
    expect(isConnorFence('connor')).toBe(true);
    expect(isConnorFence(' connor extra')).toBe(true);
    expect(isConnorFence('connorx')).toBe(false);
    expect(isConnorFence('rust')).toBe(false);
  });

  it('styles keywords, strings, codes, arrows and comments', () => {
    expect(tokens('allow C0004 a/b reason "say \\"hi\\" # x" # why')).toEqual([
      ['allow', 'keyword'],
      ['C0004', 'number'],
      ['reason', 'keyword'],
      ['"say \\"hi\\" # x"', 'string'],
      ['# why', 'comment'],
    ]);
    expect(tokens('  a.run -> b.hello')).toEqual([['->', 'operator']]);
  });
});
