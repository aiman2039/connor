import { describe, expect, it } from 'vitest';

import { readyCli, setupSteps, untrusted, untrustedNotice } from './setupSteps.js';

describe('setup checklist', () => {
  it('asks to connect an AI and to allow running tests on a fresh project', () => {
    const steps = setupSteps({ healthState: 'no-model', gateOff: 'repo not trusted', source: 'repo-static+scip' });
    expect(steps.map((s) => [s.id, s.done, s.action])).toEqual([
      ['project', true, null],
      ['map', true, null],
      ['ai', false, 'connect'],
      ['trust', false, 'trust'],
    ]);
  });

  it('is done when a model answers and the repo is trusted; a gate the user turned off still counts as trusted', () => {
    expect(setupSteps({ healthState: 'ok', gateOff: null, source: 'x' }).every((s) => s.done)).toBe(true);
    expect(setupSteps({ healthState: 'ok', gateOff: 'turned off in settings', source: 'x' }).every((s) => s.done)).toBe(true);
    expect(untrusted('repo not trusted')).toBe(true);
  });

  it('counts a signed-in CLI as a connected AI', () => {
    const instance = { id: 'claude', driver: 'claude', displayName: 'Claude CLI', available: true, configDir: '~/.claude' };
    const models = { default: null, defaultProvider: 'cli:claude', available: [], providers: [], instances: [instance] };
    const ai = setupSteps({ healthState: 'no-model', gateOff: null, source: 'x', models }).find((s) => s.id === 'ai');
    expect(ai).toMatchObject({ done: true, action: null, detail: 'Using Claude CLI' });
    expect(readyCli({ ...models, instances: [{ ...instance, available: false }] })).toBeNull();
    expect(readyCli({ ...models, defaultProvider: 'anthropic' })).toBe('Claude CLI');
    expect(readyCli(null)).toBeNull();
  });

  it('waits while the server is down or the map is not built', () => {
    const down = setupSteps({ healthState: 'down', gateOff: null, source: '' });
    expect(down.filter((s) => s.done)).toEqual([]);
  });

  it('knows the notices the checklist replaces', () => {
    expect(untrustedNotice('repo `/x` is not trusted, so Connor runs no code from it')).toBe(true);
    expect(untrustedNotice('/api/check failed (500): {"error":"code index unavailable: repo `/x` is not trusted"}')).toBe(true);
    expect(untrustedNotice('Saved')).toBe(false);
  });
});
