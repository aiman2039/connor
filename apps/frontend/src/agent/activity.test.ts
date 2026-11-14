import { describe, expect, it } from 'vitest';

import type { TranscriptEntry } from '../api/types.js';
import { activitySummary, segments, toolLabel } from './activity.js';

const call = (id: string, name: string, input: unknown): TranscriptEntry => ({ kind: 'tool_call', id, name, input }) as TranscriptEntry;
const result = (id: string, is_error = false): TranscriptEntry => ({ kind: 'tool_result', id, content: 'ok', is_error }) as TranscriptEntry;

describe('activity in plain words', () => {
  it('names each tool call by what it did', () => {
    expect(toolLabel('read_file', { path: 'apps/frontend/src/files/FileEditor.tsx' })).toEqual({ label: 'Read FileEditor.tsx', kind: 'read' });
    expect(toolLabel('edit_file', { path: 'a/b.rs' })).toEqual({ label: 'Changed b.rs', kind: 'change' });
    expect(toolLabel('run_command', { argv: ['npx', 'vitest', 'run'] })).toEqual({ label: 'Ran npx vitest run', kind: 'command' });
    expect(toolLabel('grep', { pattern: 'lastFolder' })).toEqual({ label: 'Searched for "lastFolder"', kind: 'look' });
    expect(activitySummary([{ call: 0, result: 1, label: 'Looked in src', kind: 'look', failed: false }])).toBe('Looked in 1 place');
    expect(toolLabel('mcp__docs__search', {}).label).toBe('Used search (docs)');
    expect(toolLabel('something_new', null).label).toBe('something new');
  });

  it('folds a run of calls and results into one row, keeping messages and delegations as lines', () => {
    const t: TranscriptEntry[] = [
      { kind: 'user', text: 'go' } as TranscriptEntry,
      call('1', 'read_file', { path: 'a.ts' }),
      result('1'),
      call('2', 'edit_file', { path: 'a.ts' }),
      call('3', 'run_command', { argv: ['npm', 'test'] }),
      result('2'),
      result('3', true),
      { kind: 'assistant', text: 'done' } as TranscriptEntry,
      call('4', 'delegate', { task: 'x' }),
    ];
    const segs = segments(t, 0, (i) => i === 8);
    expect(segs.map((s) => (s.kind === 'entry' ? s.index : `activity@${s.first}`))).toEqual([0, 'activity@1', 7, 8]);
    const act = segs[1];
    if (act?.kind !== 'activity') throw new Error('no activity');
    expect(act.steps.map((s) => [s.call, s.result, s.failed])).toEqual([
      [1, 2, false],
      [3, 5, false],
      [4, 6, true],
    ]);
    expect(act.summary).toBe('Read 1 file · changed 1 file · ran 1 command · 1 failed');
  });

  it('starts after a cleared view and says Worked for an empty run', () => {
    const t = [call('1', 'read_file', { path: 'a' }), result('1'), { kind: 'user', text: 'x' } as TranscriptEntry];
    expect(segments(t, 2)).toEqual([{ kind: 'entry', index: 2 }]);
    expect(activitySummary([])).toBe('Worked');
  });
});
