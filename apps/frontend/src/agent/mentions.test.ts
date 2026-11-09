import { fuzzyScore } from '../ui/fuzzyScore.js';
import { describe, expect, it } from 'vitest';

import { activeMention, copyText, exportFileName, finishedReplies, firstLine, insertMention, parseMentions, rankFiles, replyToCopy } from './mentions.js';
import type { TranscriptEntry } from '../api/types.js';

describe('mentions', () => {
  it('parses mentions and escapes like the server', () => {
    const got = parseMentions('see @src/a.rs, and @README.md. mail a@b.com @@not and @src/a.rs again @ alone');
    expect(got.paths).toEqual(['src/a.rs', 'README.md']);
    expect(got.message).toBe('see @src/a.rs, and @README.md. mail a@b.com @not and @src/a.rs again @ alone');
    expect(parseMentions('@x.md\n(@y)').paths).toEqual(['x.md']);
    expect(parseMentions('@@@z').message).toBe('@@z');
    expect(parseMentions('no mentions').paths).toEqual([]);
  });

  it('finds the mention at the caret and inserts a pick', () => {
    const text = 'fix @src/ma and more';
    expect(activeMention(text, 11)).toEqual({ start: 4, query: 'src/ma' });
    expect(activeMention(text, 5)).toEqual({ start: 4, query: '' });
    expect(activeMention(text, 3)).toBeNull();
    expect(activeMention('@@x', 3)).toBeNull();
    expect(activeMention('a@b', 3)).toBeNull();
    expect(activeMention('line\n@x', 7)).toEqual({ start: 5, query: 'x' });
    expect(insertMention(text, 4, 11, 'src/main.rs')).toEqual({ text: 'fix @src/main.rs  and more', caret: 17 });
  });

  it('ranks scope files first, then by fuzzy score', () => {
    const files = ['apps/backend/src/agent/mod.rs', 'apps/cli/src/main.rs', 'docs/mainframe-notes.md', 'src/m_a_i_n.txt'];
    const ranked = rankFiles(files, 'main', '.');
    expect(ranked[0]).toBe('apps/cli/src/main.rs');
    expect(ranked).toContain('src/m_a_i_n.txt');
    expect(ranked).not.toContain('apps/backend/src/agent/mod.rs');
    expect(rankFiles(['a/readme.md', 'b/x/readme.md', 'readme.md'], 'readme', 'b/x')).toEqual(['b/x/readme.md', 'readme.md', 'a/readme.md']);
    expect(rankFiles(Array.from({ length: 80 }, (_, i) => `f${String(i).padStart(2, '0')}.rs`), '', '.')).toHaveLength(50);
    expect(fuzzyScore('abc', 'zz')).toBeNull();
  });
});

describe('replies, copy and export', () => {
  const transcript: TranscriptEntry[] = [
    { kind: 'user', text: 'q1' },
    { kind: 'assistant', text: 'thinking' },
    { kind: 'tool_call', id: '1', name: 'read_file', input: {} },
    { kind: 'tool_result', id: '1', content: 'x', is_error: false },
    { kind: 'assistant', text: '\nfirst answer\nmore', fork_at: 4 },
    { kind: 'user', text: 'q2' },
    { kind: 'assistant', text: 'second answer', fork_at: 6 },
  ];

  it('lists finished replies and picks the Nth latest', () => {
    expect(finishedReplies(transcript).map((r) => r.keep)).toEqual([4, 6]);
    expect(firstLine('\nfirst answer\nmore')).toBe('first answer');
    expect(replyToCopy(transcript)).toEqual({ text: 'second answer', n: 1 });
    expect(replyToCopy(transcript, '2')).toEqual({ text: '\nfirst answer\nmore', n: 2 });
    expect(replyToCopy(transcript, '3')).toEqual({ error: 'There are only 2 finished replies.' });
    expect(replyToCopy(transcript, 'x')).toHaveProperty('error');
    expect(replyToCopy([], undefined)).toEqual({ error: 'No finished reply to copy yet.' });
    expect(exportFileName('abc')).toBe('connor-thread-abc.md');
  });

  it('copies with the clipboard, else with a selection', async () => {
    const written: string[] = [];
    const ok = { writeText: async (t: string) => void written.push(t) };
    expect(await copyText('a', { clipboard: ok, selectCopy: () => false })).toBe('clipboard');
    expect(written).toEqual(['a']);
    const denied = { writeText: async () => Promise.reject(new Error('denied')) };
    expect(await copyText('b', { clipboard: denied, selectCopy: () => true })).toBe('selection');
    await expect(copyText('c', { clipboard: null, selectCopy: () => false })).rejects.toThrow('did not allow');
  });
});
