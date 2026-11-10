import { describe, expect, it } from 'vitest';

import type { RunActionState, RunActionView } from '../api/types.js';
import { isLive, runStateLabel, shouldPoll } from './runActions.js';

const a = (state: RunActionState, exitCode: number | null = null): RunActionView => ({ name: 'dev', command: 'npm run dev', state, exitCode, output: '' });

describe('run actions', () => {
  it('labels states with the exit code', () => {
    expect(runStateLabel(a('failed', 2))).toBe('failed (exit 2)');
    expect(runStateLabel(a('failed'))).toBe('failed');
    expect(runStateLabel(a('exited', 0))).toBe('exited 0');
    expect(runStateLabel(a('running'))).toBe('running');
  });

  it('polls while one runs or the output is open', () => {
    expect(isLive(a('stopping'))).toBe(true);
    expect(shouldPoll([a('idle'), a('stopped')], null)).toBe(false);
    expect(shouldPoll([a('idle'), a('running')], null)).toBe(true);
    expect(shouldPoll([a('idle')], 'dev')).toBe(true);
  });
});
