import { useEffect, useState } from 'react';

import type { Schedule, ScheduleInput } from '../api/generated.js';
import { describeError } from '../ui/toasts.js';
import { cleanInput, emptyInput, inputOf, lastText, nextText, scheduleApi } from './schedules.js';

interface Props {
  /** The schedules at first (tests); absent = loaded from the server. */
  initial?: Schedule[];
}

/** Scheduled runs (#784): the user's timers. Only a running `connor serve` runs them; each
 * due run starts a new thread, marked "scheduled" in Fleet. A due time missed while the
 * server is down is skipped. */
export function SchedulesSection({ initial }: Props) {
  const [list, setList] = useState<Schedule[] | null>(initial ?? null);
  /** The schedule being edited (`''` = a new one), or `null` = no form. */
  const [editing, setEditing] = useState<string | null>(null);
  const [form, setForm] = useState<ScheduleInput>(emptyInput());
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [busy, setBusy] = useState(false);

  const reload = async () => {
    try {
      setList(await scheduleApi.list());
    } catch (err) {
      setMessage({ text: describeError(err), bad: true });
    }
  };

  useEffect(() => {
    if (!initial) void reload();
  }, []);

  const act = async (work: () => Promise<unknown>, done: string) => {
    setBusy(true);
    try {
      await work();
      setMessage({ text: done, bad: false });
      await reload();
      return true;
    } catch (err) {
      setMessage({ text: describeError(err), bad: true });
      return false;
    } finally {
      setBusy(false);
    }
  };

  const save = async () => {
    const input = cleanInput(form);
    const ok = editing
      ? await act(() => scheduleApi.edit(editing, input), `Saved ${input.name}`)
      : await act(() => scheduleApi.add(input), `Added ${input.name}`);
    if (ok) setEditing(null);
  };

  const field = (key: 'name' | 'timer' | 'scope' | 'provider' | 'model', label: string, hint: string) => (
    <label className="schedule-field">
      <span>{label}</span>
      <input value={form[key] ?? ''} placeholder={hint} onChange={(e) => setForm({ ...form, [key]: e.target.value })} />
    </label>
  );

  return (
    <div className="card schedules" data-testid="schedules">
      <h3>
        Schedules <span>Timers that start a thread while `connor serve` runs</span>
      </h3>
      {!list && !message && <p className="muted">Loading schedules…</p>}
      {list && list.length === 0 && <p className="muted">No schedules.</p>}
      {list?.map((s) => (
        <div key={s.id} className="schedule-row" data-testid="schedule-row">
          <div>
            <b>{s.name}</b> <span className="mono">{s.timer}</span> · <span className="mono">{s.scope}</span>
            {s.provider || s.model ? <span className="muted"> · {[s.provider, s.model].filter(Boolean).join('/')}</span> : null}
            <div className="muted">
              {nextText(s)}
              {s.missed ? ` · missed ${s.missed}` : ''}
              {lastText(s) ? ` · ${lastText(s)}` : ''}
            </div>
          </div>
          <div className="schedule-actions">
            <button
              type="button"
              className="sm"
              disabled={busy}
              onClick={() => {
                setEditing(s.id);
                setForm(inputOf(s));
              }}
            >
              Edit
            </button>
            <button type="button" className="sm" disabled={busy} onClick={() => void act(() => scheduleApi.pause(s.id, !s.paused), s.paused ? `Resumed ${s.name}` : `Paused ${s.name}`)}>
              {s.paused ? 'Resume' : 'Pause'}
            </button>
            <button type="button" className="danger sm" disabled={busy} onClick={() => void act(() => scheduleApi.remove(s.id), `Deleted ${s.name}; its threads stay`)}>
              Delete
            </button>
          </div>
        </div>
      ))}
      {editing === null ? (
        <button
          type="button"
          className="sm"
          disabled={busy}
          onClick={() => {
            setEditing('');
            setForm(emptyInput());
          }}
        >
          New schedule
        </button>
      ) : (
        <div className="schedule-form">
          {field('name', 'Name', 'nightly checks')}
          {field('timer', 'Timer', 'every 30m · daily 09:00 · weekly mon 09:00')}
          {field('scope', 'Scope', '.')}
          {field('provider', 'Provider', 'server default (API only)')}
          {field('model', 'Model', 'provider default')}
          <label className="schedule-field">
            <span>Prompt</span>
            <textarea rows={3} value={form.prompt} onChange={(e) => setForm({ ...form, prompt: e.target.value })} />
          </label>
          <div className="schedule-actions">
            <button type="button" className="sm" disabled={busy} onClick={() => void save()}>
              {editing ? 'Save' : 'Add'}
            </button>
            <button type="button" className="sm" disabled={busy} onClick={() => setEditing(null)}>
              Cancel
            </button>
          </div>
        </div>
      )}
      {message && <p className={message.bad ? 'schedule-error' : 'muted'}>{message.text}</p>}
      <p className="muted">
        Local time, at least 15 minutes apart. A due time missed while the server is down is skipped. Runs stop once scheduled threads spent the
        cost cap (`threads.costCap`) in 24 hours.
      </p>
    </div>
  );
}
