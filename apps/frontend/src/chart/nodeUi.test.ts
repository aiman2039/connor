import { describe, expect, it } from 'vitest';

import { freshUi, syncedUi } from './nodeUi.js';

describe('syncedUi', () => {
  it('starts a new node from its saved status', () => {
    expect(syncedUi(undefined, { status: 'approved' })).toEqual({ status: 'approved', comments: [] });
  });

  it('takes the saved status on reload and keeps the comments', () => {
    const prev = { status: 'draft' as const, comments: ['why?'] };
    expect(syncedUi(prev, { status: 'approved' })).toEqual({ status: 'approved', comments: ['why?'] });
  });

  it('keeps a local lock', () => {
    const prev = { ...freshUi(), status: 'locked' as const };
    expect(syncedUi(prev, { status: 'approved' }).status).toBe('locked');
  });
});
