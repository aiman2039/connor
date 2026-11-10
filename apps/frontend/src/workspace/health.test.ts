import { describe, expect, it } from 'vitest';
import { healthClass, healthText, repoLabel, serverReachable } from './health.js';

describe('health', () => {
  it('names each health state the way the top bar shows it', () => {
    expect(healthText('down', false)).toBe('Server down');
    expect(healthText('auth', false)).toBe('Not signed in');
    expect(healthText('no-model', false)).toBe('No model');
    expect(healthText('model-error', true)).toBe('Model error');
    expect(healthText('ok', false)).toBe('Model set');
    expect(healthText('ok', true)).toBe('Model ready');
    expect(healthText('', false)).toBe('Checking…');
  });

  it('marks failures bad, a missing model as a warning, and hides server badges when unreachable', () => {
    expect(healthClass('down')).toBe(' bad');
    expect(healthClass('auth')).toBe(' bad');
    expect(healthClass('model-error')).toBe(' bad');
    expect(healthClass('no-model')).toBe(' warn');
    expect(healthClass('ok')).toBe('');
    expect(serverReachable('auth')).toBe(false);
    expect(serverReachable('down')).toBe(false);
    expect(serverReachable('ok')).toBe(true);
  });

  it('names the repo by the last folder of the root, then the branch', () => {
    expect(repoLabel('/home/me/connor', 'main')).toBe('connor / main');
    expect(repoLabel('/home/me/connor/', undefined)).toBe('connor');
    expect(repoLabel('C:\\src\\connor', null)).toBe('connor');
  });
});
