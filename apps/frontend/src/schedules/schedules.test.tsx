import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { Schedule } from '../api/generated.js';
import { SchedulesSection } from './SchedulesSection.js';
import { cleanInput, emptyInput, inputOf, lastText, nextText } from './schedules.js';

const schedule = (more: Partial<Schedule> = {}): Schedule => ({
  id: 'ab12cd34',
  name: 'nightly',
  scope: 'apps/a',
  prompt: 'check the build',
  timer: 'daily 02:00',
  paused: false,
  created_ms: 0,
  next_ms: new Date(2026, 10, 12, 2, 0).getTime(),
  runs: [],
  missed: 0,
  ...more,
});

describe('schedules', () => {
  it('drops empty provider and model fields so the server default holds', () => {
    const input = cleanInput({ ...emptyInput(), name: 'n', provider: ' ', model: 'm ' });
    expect(input.provider).toBeUndefined();
    expect(input.model).toBe('m');
    expect(inputOf(schedule({ provider: 'openai' })).provider).toBe('openai');
  });

  it('says when it runs next and what the last due time did', () => {
    expect(nextText(schedule())).toBe('next 2026-11-12 02:00');
    expect(nextText(schedule({ paused: true }))).toBe('paused');
    expect(lastText(schedule())).toBe('');
    const at = new Date(2026, 10, 11, 2, 0).getTime();
    expect(lastText(schedule({ last: { at_ms: at, kind: 'skipped', detail: 'missed' } }))).toBe('last 2026-11-11 02:00: skipped (missed)');
    expect(lastText(schedule({ last: { at_ms: at, kind: 'started', detail: '', thread: 't1' } }))).toBe('last 2026-11-11 02:00: started a thread');
  });

  it('lists each schedule with its actions', () => {
    const html = renderToStaticMarkup(<SchedulesSection initial={[schedule(), schedule({ id: 'x', name: 'paused one', paused: true, missed: 2 })]} />);
    expect(html).toContain('nightly');
    expect(html).toContain('Resume');
    expect(html).toContain('missed 2');
    expect(html).toContain('New schedule');
  });
});
