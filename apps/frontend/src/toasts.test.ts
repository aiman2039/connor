import { describe, expect, it } from 'vitest';

import { describeError, isExpired, nextExpiry, pushToast, type Toast } from './toasts.js';

describe('toasts', () => {
  it('collapses identical notices into one with a count', () => {
    let list: Toast[] = [];
    list = pushToast(list, 'Copied a', 'info', 1, 100);
    list = pushToast(list, 'boom', 'error', 2, 110);
    list = pushToast(list, 'Copied a', 'info', 3, 200);
    expect(list).toHaveLength(2);
    expect(list[1]).toMatchObject({ id: 1, text: 'Copied a', count: 2, at: 200 });
    // Same text at another level is a separate notice.
    list = pushToast(list, 'Copied a', 'error', 4, 300);
    expect(list).toHaveLength(3);
  });

  it('caps the stack and keeps errors over fading notices', () => {
    let list: Toast[] = [pushToast([], 'err', 'error', 0, 0)[0]!];
    for (let i = 1; i <= 6; i++) list = pushToast(list, `n${i}`, 'info', i, i);
    expect(list).toHaveLength(5);
    expect(list[0]!.text).toBe('err');
    expect(list.map((t) => t.text)).not.toContain('n1');
  });

  it('expires info and warnings, never errors', () => {
    const info: Toast = { id: 1, text: 'a', level: 'info', count: 1, at: 0 };
    const error: Toast = { ...info, id: 2, level: 'error' };
    expect(isExpired(info, 4999)).toBe(false);
    expect(isExpired(info, 5000)).toBe(true);
    expect(isExpired(error, 1e9)).toBe(false);
    expect(nextExpiry([error], 0)).toBeNull();
    expect(nextExpiry([error, info], 1000)).toBe(4000);
  });

  it('describes errors', () => {
    expect(describeError(new Error('/api/generate failed (502): '))).toBe('Backend unreachable or restarting (502)');
    expect(describeError('Error: /api/graph failed (504):')).toBe('Backend unreachable or restarting (504)');
    expect(describeError(new TypeError('Failed to fetch'))).toBe('Backend unreachable or restarting');
    expect(describeError(new Error('/api/check failed (400): bad scope'))).toBe('/api/check failed (400): bad scope');
    expect(describeError(new Error('/api/x failed (404): '))).toBe('/api/x failed (404):');
  });
});
