import { useEffect, useState, type ReactNode } from 'react';

import type { AgentSettingsReply, HookEvent } from '../api/generated.js';
import { displayScope } from '../chart/chartView.js';
import { Select } from '../ui/Select.js';
import { describeError } from '../ui/toasts.js';
import { agentSettingsApi, draftOf, formatArgv, HOOK_EVENTS, parseArgv, parseList, PROMPT_FIELDS, settingsOf, summary, type Draft } from './agentSettings.js';

interface Props {
  /** The component folder (`.` = the repo root). */
  folder: string;
  /** The reply at first (tests); absent = loaded from the server. */
  initial?: AgentSettingsReply;
}

/** A component's agent settings, saved in its `.connor.jsonc`: rules, the prompt prefix and
 * suffix, hooks, checks and MCP servers. Threads scoped to the folder or below get them,
 * after those of the folders above (listed read-only). */
export function AgentSettingsEditor({ folder, initial }: Props) {
  const [reply, setReply] = useState<AgentSettingsReply | null>(initial ?? null);
  const [draft, setDraft] = useState<Draft | null>(initial ? draftOf(initial.settings) : null);
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (initial) return;
    let live = true;
    setReply(null);
    setDraft(null);
    setMessage(null);
    agentSettingsApi
      .load(folder)
      .then((r) => {
        if (!live) return;
        setReply(r);
        setDraft(draftOf(r.settings));
      })
      .catch((e) => live && setMessage({ text: describeError(e), bad: true }));
    return () => {
      live = false;
    };
  }, [folder]);

  if (!reply || !draft) return message ? <p className="note bad">{message.text}</p> : <p className="note">Loading…</p>;

  const dirty = JSON.stringify(settingsOf(draft)) !== JSON.stringify(settingsOf(draftOf(reply.settings)));
  const edit = (change: (d: Draft) => void) =>
    setDraft((d) => {
      if (!d) return d;
      const next = structuredClone(d);
      change(next);
      return next;
    });
  const save = async () => {
    setBusy(true);
    try {
      const saved = await agentSettingsApi.save(reply.folder, settingsOf(draft));
      setReply(saved);
      setDraft(draftOf(saved.settings));
      setMessage({ text: `Saved ${displayScope(saved.folder)}/.connor.jsonc`, bad: false });
    } catch (e) {
      setMessage({ text: describeError(e), bad: true });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="agent-settings">
      {reply.inherited.length > 0 && (
        <div className="as-inherited">
          {reply.inherited.map((i) => (
            <details key={i.folder}>
              <summary>
                From <code>{displayScope(i.folder)}</code>: {summary(i.settings)}
              </summary>
              <pre>{JSON.stringify(i.settings, null, 2)}</pre>
            </details>
          ))}
        </div>
      )}

      {!reply.component ? (
        <p className="note">This folder has no .connor.jsonc, so it has no settings of its own.</p>
      ) : (
        <>
          <Group title="Rules" hint="Sent to the agent every turn." onAdd={() => edit((d) => void d.rules.push(''))}>
            {draft.rules.map((rule, i) => (
              <Row key={i} onRemove={() => edit((d) => void d.rules.splice(i, 1))}>
                <input value={rule} placeholder="Keep functions pure." aria-label="Rule" onChange={(e) => edit((d) => void (d.rules[i] = e.target.value))} />
              </Row>
            ))}
          </Group>

          <Group title="Prompt" hint="Text around the system prompt and around each of your messages.">
            {PROMPT_FIELDS.map(({ key, label }) => (
              <label key={key} className="as-field">
                <span>{label}</span>
                <textarea rows={2} value={draft.prompt[key] ?? ''} onChange={(e) => edit((d) => void (d.prompt[key] = e.target.value))} />
              </label>
            ))}
          </Group>

          <Group title="Hooks" hint="Commands run on agent events, from the repo root, without a shell." onAdd={() => edit((d) => void d.hooks.push({ event: 'pre_tool', command: [] }))}>
            {draft.hooks.map((hook, i) => (
              <Row key={i} onRemove={() => edit((d) => void d.hooks.splice(i, 1))}>
                <Select<HookEvent>
                  className="as-event"
                  aria-label="Event"
                  value={hook.event}
                  options={HOOK_EVENTS}
                  onChange={(event) => edit((d) => void (d.hooks[i]!.event = event))}
                />
                <ArgvInput argv={hook.command} placeholder="scripts/guard.sh" onChange={(argv) => edit((d) => void (d.hooks[i]!.command = argv))} />
                {(hook.event === 'pre_tool' || hook.event === 'post_tool') && (
                  <ListInput values={hook.tools ?? []} placeholder="tools (all)" label="Tools" onChange={(tools) => edit((d) => void (d.hooks[i]!.tools = tools.length ? tools : undefined))} />
                )}
                <Seconds value={hook.timeoutSecs} onChange={(s) => edit((d) => void (d.hooks[i]!.timeoutSecs = s))} />
              </Row>
            ))}
          </Group>

          <Group title="Checks" hint="Run after a turn that wrote here; a failure warns the model." onAdd={() => edit((d) => void d.checks.push({ command: [] }))}>
            {draft.checks.map((check, i) => (
              <Row key={i} onRemove={() => edit((d) => void d.checks.splice(i, 1))}>
                <ArgvInput argv={check.command} placeholder="cargo test -q -p my-crate" onChange={(argv) => edit((d) => void (d.checks[i]!.command = argv))} />
                <Seconds value={check.timeoutSecs} onChange={(s) => edit((d) => void (d.checks[i]!.timeoutSecs = s))} />
              </Row>
            ))}
          </Group>

          <Group title="MCP servers" hint="Tools the agent may call; each call asks you first." onAdd={() => edit((d) => void d.mcp.push({ name: '', server: { command: [] } }))}>
            {draft.mcp.map((m, i) => (
              <Row key={i} onRemove={() => edit((d) => void d.mcp.splice(i, 1))}>
                <input className="as-name" value={m.name} placeholder="name" aria-label="Server name" onChange={(e) => edit((d) => void (d.mcp[i]!.name = e.target.value))} />
                <ArgvInput argv={m.server.command} placeholder="npx -y some-mcp-server" onChange={(argv) => edit((d) => void (d.mcp[i]!.server.command = argv))} />
                <ListInput values={m.server.tools ?? []} placeholder="tools (all)" label="Tools" onChange={(tools) => edit((d) => void (d.mcp[i]!.server.tools = tools.length ? tools : undefined))} />
              </Row>
            ))}
          </Group>

          <div className="as-actions">
            <button className="primary sm" disabled={!dirty || busy} onClick={() => void save()}>
              {busy ? 'Saving…' : 'Save'}
            </button>
            <button className="sm" disabled={!dirty || busy} onClick={() => setDraft(draftOf(reply.settings))}>
              Revert
            </button>
            {message && <span className={`note${message.bad ? ' bad' : ''}`}>{message.text}</span>}
          </div>
        </>
      )}
    </div>
  );
}

function Group({ title, hint, onAdd, children }: { title: string; hint: string; onAdd?: () => void; children: ReactNode }) {
  return (
    <section className="as-group">
      <div className="as-group-head">
        <h4>{title}</h4>
        <span className="note">{hint}</span>
        {onAdd && (
          <button className="linkish as-add" onClick={onAdd}>
            + Add
          </button>
        )}
      </div>
      {children}
    </section>
  );
}

function Row({ onRemove, children }: { onRemove: () => void; children: ReactNode }) {
  return (
    <div className="as-row">
      {children}
      <button className="icon ghost as-remove" aria-label="Remove" title="Remove" onClick={onRemove}>
        ×
      </button>
    </div>
  );
}

/** A command as one line; kept as typed until it changes the argv. */
function ArgvInput({ argv, placeholder, onChange }: { argv: string[]; placeholder: string; onChange: (argv: string[]) => void }) {
  const [text, setText] = useState(formatArgv(argv));
  useEffect(() => {
    if (JSON.stringify(parseArgv(text)) !== JSON.stringify(argv)) setText(formatArgv(argv));
    // Only an outside change (revert, load) rewrites the text.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [argv]);
  return (
    <input
      className="as-command"
      value={text}
      placeholder={placeholder}
      aria-label="Command"
      onChange={(e) => {
        setText(e.target.value);
        onChange(parseArgv(e.target.value));
      }}
    />
  );
}

function ListInput({ values, placeholder, label, onChange }: { values: string[]; placeholder: string; label: string; onChange: (values: string[]) => void }) {
  const [text, setText] = useState(values.join(', '));
  useEffect(() => {
    if (JSON.stringify(parseList(text)) !== JSON.stringify(values)) setText(values.join(', '));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [values]);
  return (
    <input
      className="as-list"
      value={text}
      placeholder={placeholder}
      aria-label={label}
      onChange={(e) => {
        setText(e.target.value);
        onChange(parseList(e.target.value));
      }}
    />
  );
}

function Seconds({ value, onChange }: { value: number | undefined; onChange: (s: number | undefined) => void }) {
  return (
    <input
      className="as-seconds"
      type="number"
      min={1}
      value={value ?? ''}
      placeholder="sec"
      aria-label="Timeout in seconds"
      title="Timeout in seconds (empty = default)"
      onChange={(e) => onChange(e.target.value ? Math.max(1, Math.round(Number(e.target.value))) : undefined)}
    />
  );
}
