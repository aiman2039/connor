import { describe, expect, it } from 'vitest';

import { runNotes } from './agentView.js';
import { compactedNote, parseContextArg, parseSummaryArg, prunedNote } from './historyCommands.js';

describe('history command arguments', () => {
  it('parses /summary', () => {
    expect(parseSummaryArg()).toEqual({ kind: 'view' });
    expect(parseSummaryArg('  ')).toEqual({ kind: 'view' });
    expect(parseSummaryArg('edit')).toEqual({ kind: 'edit' });
    expect(parseSummaryArg('drop').kind).toBe('error');
  });

  it('parses /context', () => {
    expect(parseContextArg()).toEqual({ kind: 'view' });
    expect(parseContextArg('add  the API is v2 ')).toEqual({ kind: 'add', text: 'the API is v2' });
    expect(parseContextArg('add').kind).toBe('error');
    expect(parseContextArg('clear')).toEqual({ kind: 'clear' });
    expect(parseContextArg('clear all').kind).toBe('error');
    expect(parseContextArg('addx').kind).toBe('error');
  });
});

describe('compacted note', () => {
  it('shows token sizes when present', () => {
    expect(compactedNote({ removed_messages: 4, tokens_before: 900, tokens_after: 120 })).toBe(
      'Compacted: ~900 → ~120 tokens (4 older message(s) into the summary)',
    );
    expect(compactedNote({ removed_messages: 2 })).toBe('Compacted 2 older message(s) into the summary');
    expect(compactedNote({ removed_messages: '2' })).toBeNull();
  });

  it('is used for run notes', () => {
    const notes = runNotes({ end: 'done', events: [{ type: 'compacted', summary: 's', removed_messages: 3, tokens_before: 50, tokens_after: 10 }] });
    expect(notes).toEqual(['Compacted: ~50 → ~10 tokens (3 older message(s) into the summary)']);
  });
});

describe('pruned note', () => {
  it('shows the results and sizes', () => {
    expect(prunedNote({ results: 3, chars_before: 9000, chars_after: 1200 })).toBe(
      'Pruned 3 old tool result(s) (9000 → 1200 chars)',
    );
    expect(prunedNote({ results: '3' })).toBeNull();
  });

  it('is used for run notes', () => {
    const notes = runNotes({ end: 'done', events: [{ type: 'pruned', results: 2, chars_before: 50, chars_after: 10 }] });
    expect(notes).toEqual(['Pruned 2 old tool result(s) (50 → 10 chars)']);
  });
});
