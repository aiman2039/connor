// Scheduled runs (#784): calls and text helpers for the Schedules section.
import { del, get, post, put } from '../api/http.js';
import type { Schedule, ScheduleInput } from '../api/generated.js';

export const scheduleApi = {
  list: () => get<Schedule[]>('/api/schedules'),
  add: (input: ScheduleInput) => post<Schedule>('/api/schedules', input),
  edit: (id: string, input: ScheduleInput) => put<Schedule>(`/api/schedules/${encodeURIComponent(id)}`, input),
  pause: (id: string, paused: boolean) => post<Schedule>(`/api/schedules/${encodeURIComponent(id)}/pause`, { paused }),
  remove: (id: string) => del<Schedule>(`/api/schedules/${encodeURIComponent(id)}`),
};

/** The form of a new schedule. */
export function emptyInput(scope = '.'): ScheduleInput {
  return { name: '', scope, prompt: '', timer: 'daily 09:00' };
}

/** The form for editing `s`. */
export function inputOf(s: Schedule): ScheduleInput {
  return { name: s.name, scope: s.scope, prompt: s.prompt, timer: s.timer, provider: s.provider, model: s.model };
}

/** Empty provider and model fields mean the server's default. */
export function cleanInput(input: ScheduleInput): ScheduleInput {
  const { provider, model, ...rest } = input;
  const out: ScheduleInput = { ...rest };
  if (provider?.trim()) out.provider = provider.trim();
  if (model?.trim()) out.model = model.trim();
  return out;
}

/** `2026-11-11 09:00` in the browser's time zone. */
export function localTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** When it runs next, or that it is paused. */
export function nextText(s: Schedule): string {
  return s.paused ? 'paused' : `next ${localTime(s.next_ms)}`;
}

/** What the last due time did; empty before the first. */
export function lastText(s: Schedule): string {
  const last = s.last;
  if (!last) return '';
  const when = localTime(last.at_ms);
  switch (last.kind) {
    case 'started':
      return `last ${when}: started a thread`;
    case 'skipped':
      return `last ${when}: skipped (${last.detail})`;
    case 'failed':
      return `last ${when}: failed (${last.detail})`;
  }
}
