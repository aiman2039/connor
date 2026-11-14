import { describe, expect, it } from 'vitest';
import { cardFace, cardStatus, cardStatusText } from './cardStatus.js';

describe('card status', () => {
  it('says Approved only when the approval matches the code facts', () => {
    expect(cardStatus({ status: 'approved', freshness: { state: 'fresh' } }, true).key).toBe('approved');
    expect(cardStatus({ status: 'approved', freshness: { state: 'stale', reason: 'dependencies changed' } }, true)).toMatchObject({
      key: 'needs-ok',
      title: 'Approved before the code changed: dependencies changed',
    });
    expect(cardStatus({ status: 'approved', freshness: { state: 'unreviewed' } }, true).key).toBe('needs-ok');
    expect(cardStatus({ status: 'draft', freshness: { state: 'fresh' } }, true).key).toBe('needs-ok');
  });

  it('says No spec only when a check found no spec block', () => {
    expect(cardStatus({ status: 'approved', freshness: { state: 'fresh' } }, false).key).toBe('no-spec');
    // Before a check ran, nothing is known about the spec.
    expect(cardStatus({ status: 'approved', freshness: { state: 'fresh' } }, null).key).toBe('approved');
  });

  it('writes the status line with the coverage when there is one', () => {
    const status = cardStatus({ status: 'approved', freshness: { state: 'fresh' } }, true);
    expect(cardStatusText(status, 92)).toBe('● Approved · 92%');
    expect(cardStatusText(status, null)).toBe('● Approved');
    expect(cardFace(status, 92)).toEqual({ key: 'approved', text: '● Approved · 92%', title: 'Approved; the code facts match the approval · spec coverage 92%', plain: 'Reviewed' });
  });
});
