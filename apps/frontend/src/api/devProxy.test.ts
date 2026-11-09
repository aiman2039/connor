import { describe, expect, it } from 'vitest';

import { proxyAddsToken } from './devProxy.js';

describe('proxyAddsToken', () => {
  it('adds the token only for same-origin browser requests', () => {
    expect(proxyAddsToken({ 'sec-fetch-site': 'same-origin' })).toBe(true);
    expect(proxyAddsToken({ 'sec-fetch-site': 'cross-site' })).toBe(false);
    expect(proxyAddsToken({ 'sec-fetch-site': 'same-site' })).toBe(false);
    expect(proxyAddsToken({ 'sec-fetch-site': 'none' })).toBe(false);
    expect(proxyAddsToken({})).toBe(false);
  });
});
