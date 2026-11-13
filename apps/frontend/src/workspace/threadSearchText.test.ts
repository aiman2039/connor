import { describe, expect, it } from 'vitest';

import { highlightParts, matchKindLabel, searchTerms } from './threadSearchText.js';

describe('thread search', () => {
  it('splits the query like the server: lowercase terms', () => {
    expect(searchTerms('  Parser   CRASH ')).toEqual(['parser', 'crash']);
    expect(searchTerms('   ')).toEqual([]);
  });

  it('marks each term in a snippet, any case, longest term first', () => {
    expect(highlightParts('The Parser drops a token; parse again', ['parse', 'parser'])).toEqual([
      { text: 'The ', hit: false },
      { text: 'Parser', hit: true },
      { text: ' drops a token; ', hit: false },
      { text: 'parse', hit: true },
      { text: ' again', hit: false },
    ]);
    expect(highlightParts('a+b (c)', ['a+b'])).toEqual([
      { text: 'a+b', hit: true },
      { text: ' (c)', hit: false },
    ]);
    expect(highlightParts('plain', [])).toEqual([{ text: 'plain', hit: false }]);
  });

  it('names the speaker of a line', () => {
    expect(['user', 'assistant', 'tool_result', 'reasoning', 'notice'].map(matchKindLabel)).toEqual(['You', 'Agent', 'Tool', 'Thinking', 'Note']);
  });
});
