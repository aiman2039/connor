import { useEffect, useState } from 'react';

import { packTokens, ruleTokens, togglePart, toggleable } from './agentView.js';
import { countRows } from './context/contextTransfer.js';
import { partKind } from './panel/ScopePreview.js';
import { customModel, groupModels, keyedProviders, lockReason, modelLabel, sameModel } from '../api/agentModels.js';
import { AgentStatusView } from './AgentStatusView.js';
import { ProvidersSection } from '../providers/ProvidersSection.js';
import { commandUsage, findCommand, groupCommands } from '../commands/commands.js';
import { Select } from '../ui/Select.js';
import type { ContextTab } from './agentView.js';
import type { AgentModelChoice, AgentModels, AgentThreadView, CommandCatalog, PromptPreview } from '../api/types.js';

/** What the agent center view shows: one of the composer's context tabs, settings, or the command help. */
export type AgentCenterTab = ContextTab | 'settings' | 'help' | 'status';

const WRAP_FIELDS = [
  ['systemPrefix', 'System prefix'],
  ['systemSuffix', 'System suffix'],
  ['userPrefix', 'Message prefix'],
  ['userSuffix', 'Message suffix'],
] as const;

interface Props {
  tab: AgentCenterTab;
  /** The context tabs with their sizes (from `contextTabs`). */
  tabs: { id: ContextTab; label: string; title: string }[];
  thread: AgentThreadView;
  preview: PromptPreview | null;
  models: AgentModels | null;
  busy: string;
  onTab: (tab: AgentCenterTab) => void;
  onClose: () => void;
  onPickModel: (choice: AgentModelChoice) => Promise<void>;
  onCompact: () => void;
  onSaveSummary: (summary: string) => Promise<void>;
  /** Saves the parts turned off and the files pinned for this thread (#728). */
  onPromptParts: (off: string[], pins: string[]) => Promise<void>;
  /** For the help view (`/help`). */
  commands: CommandCatalog | null;
  /** `/help <command>`: the command shown first. */
  helpFocus: string | null;
  /** `/summary edit`: each increment opens the History view's summary editor. */
  summaryEdit?: number;
  /** `/providers`, `/login <provider>`: scroll to the providers, focus a key field. */
  providersFocus?: { provider: string | null; n: number } | null;
  /** A `/login` key was set or forgotten. */
  onProvidersChanged?: () => void;
}

/** The agent's context and settings, roomy, in the center pane where the chart is. */
export function AgentCenterView({ tab, tabs, thread, preview, models, busy, onTab, onClose, onPickModel, onCompact, onSaveSummary, onPromptParts, commands, helpFocus, summaryEdit = 0, providersFocus = null, onProvidersChanged = () => {} }: Props) {
  // Escape goes back to the chart, unless a menu is open or the user is typing.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (document.querySelector('.context-menu, .select-list, .popover-panel, .agent-dialog')) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT')) return;
      onClose();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onClose]);

  const all: { id: AgentCenterTab; label: string; title: string }[] = [
    ...tabs,
    { id: 'settings', label: 'Settings', title: 'Provider and model for this thread' },
    { id: 'help', label: 'Commands', title: 'Slash commands (/help, ⌘K)' },
    { id: 'status', label: 'Status', title: 'Model, effort, tokens, sandbox and MCP servers (/status)' },
  ];

  return (
    <div className="agent-center">
      <div className="agent-center-bar">
        <button className="icon ghost" title="Back to the chart (Esc)" aria-label="Close agent view" onClick={onClose}>
          ✕
        </button>
        <span className="agent-pills-label" title="What this thread's model gets: message, system prompt, scope pack, prefix/suffix, rules, history">
          Context for {thread.scope === '.' ? 'repo root' : thread.scope}
        </span>
        <div className="agent-pills" role="tablist" aria-label="Agent views">
          {all.map((t) => (
            <button key={t.id} role="tab" aria-selected={tab === t.id} className={`pill${tab === t.id ? ' on' : ''}`} title={t.title} onClick={() => onTab(t.id)}>
              {t.label}
            </button>
          ))}
        </div>
        <span className="muted agent-center-thread" title={thread.id}>
          {thread.goal || thread.id}
        </span>
      </div>
      <div className="agent-center-body" role="tabpanel">
        {tab === 'settings' ? (
          <SettingsView thread={thread} models={models} busy={busy} onPickModel={onPickModel} providersFocus={providersFocus} onProvidersChanged={onProvidersChanged} />
        ) : tab === 'help' ? (
          <HelpView commands={commands} focus={helpFocus} />
        ) : tab === 'status' ? (
          <AgentStatusView thread={thread} />
        ) : !preview && tab !== 'history' ? (
          <div className="muted">Loading…</div>
        ) : (
          <ContextView tab={tab} thread={thread} preview={preview} busy={busy} onCompact={onCompact} onSaveSummary={onSaveSummary} onPromptParts={onPromptParts} summaryEdit={summaryEdit} />
        )}
      </div>
    </div>
  );
}

function ContextView({
  tab,
  thread,
  preview,
  busy,
  onCompact,
  onSaveSummary,
  onPromptParts,
  summaryEdit,
}: {
  tab: ContextTab;
  thread: AgentThreadView;
  preview: PromptPreview | null;
  busy: string;
  onCompact: () => void;
  onSaveSummary: (summary: string) => Promise<void>;
  onPromptParts: (off: string[], pins: string[]) => Promise<void>;
  summaryEdit: number;
}) {
  const parts = thread.promptParts ?? { off: [], pins: [] };
  const toggle = (item: PromptPreview['items'][number]) =>
    toggleable(item) ? (
      <PartSwitch item={item} disabled={!!busy} onToggle={() => void onPromptParts(togglePart(parts.off, item.source), parts.pins)} />
    ) : null;
  const [draft, setDraft] = useState<string | null>(null);
  useEffect(() => setDraft(null), [thread.id]);
  // `/summary edit`: open the editor with the current summary.
  useEffect(() => {
    if (summaryEdit > 0) setDraft(thread.summary ?? '');
    // Only a new request opens it; summary changes while editing keep the draft.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [summaryEdit]);

  if (tab === 'history') {
    return (
      <section className="agent-center-section">
        <h2>History</h2>
        <p className="muted">
          {thread.transcript.length} entries · the last model call used ~{Math.round(thread.contextTokens / 1000)}k tokens. Older turns are compacted into the summary
          (automatically above 150k tokens); the summary is sent with the system prompt.
        </p>
        <div className="row">
          <button disabled={!!busy || !!thread.pending || thread.transcript.length === 0} onClick={onCompact}>
            Compact now
          </button>
          {draft === null && <button onClick={() => setDraft(thread.summary ?? '')}>{thread.summary ? 'Edit summary' : 'Write a summary'}</button>}
        </div>
        <h3>Summary of earlier turns</h3>
        {draft === null ? (
          thread.summary ? <pre className="agent-center-pre">{thread.summary}</pre> : <p className="muted">No summary yet. Compacting writes one.</p>
        ) : (
          <>
            <textarea className="agent-center-textarea" value={draft} onChange={(e) => setDraft(e.target.value)} aria-label="Summary" />
            <div className="row">
              <button className="primary" onClick={() => void onSaveSummary(draft).then(() => setDraft(null))}>
                Save summary
              </button>
              <button onClick={() => setDraft(null)}>Cancel</button>
            </div>
          </>
        )}
      </section>
    );
  }
  if (!preview) return null;
  if (tab === 'message') {
    return (
      <section className="agent-center-section">
        <h2>Message as sent</h2>
        <p className="muted">Prefix + your text in the composer + suffix. Updates as you type.</p>
        <pre className="agent-center-pre">{preview.userMessage || '(type a message in the composer to see it wrapped)'}</pre>
        {preview.promptHooks.length > 0 && <p className="muted">Prompt hooks run on send and may add context or block: {preview.promptHooks.join(', ')}</p>}
      </section>
    );
  }
  if (tab === 'system') {
    return (
      <section className="agent-center-section">
        <h2>System prompt · ~{preview.totalTokens} tokens</h2>
        <p className="muted">Turn rules and pack sections off for this thread, or pin a file. The prompt changes only when you change these, so the prompt cache stays valid.</p>
        <table className="agent-center-table">
          <tbody>
            {preview.items.map((i) => (
              <tr key={i.source} className={i.off ? 'prompt-part-off' : undefined}>
                <td className="mono">{i.source}</td>
                <td className="muted">~{i.tokens}</td>
                <td className="muted">{partKind(i)}</td>
                <td>{toggle(i)}</td>
              </tr>
            ))}
          </tbody>
        </table>
        <PinnedFiles pins={parts.pins} busy={!!busy} onPins={(pins) => onPromptParts(parts.off, pins)} />
        <h3>Full text</h3>
        <pre className="agent-center-pre">{preview.system}</pre>
      </section>
    );
  }
  if (tab === 'pack') {
    return (
      <section className="agent-center-section">
        <h2>Scope context pack · ~{packTokens(preview)} tokens</h2>
        {preview.pack === '' ? (
          <p className="muted">No pack: this repo has no component (no .connor.jsonc).</p>
        ) : (
          <>
            <p className="muted">
              Built on the server when the thread started, the same way for chart, file-tree and CLI starts. Each section has a token budget; a cut list names the
              tools that read the rest. When the scope's .connor.jsonc or .connor.md or the code index changes, it is built again and the next message gets a note.
            </p>
            <table className="agent-center-table">
              <tbody>
                {preview.items
                  .filter((i) => i.pack)
                  .map((i) => (
                    <tr key={i.source} className={i.off ? 'prompt-part-off' : undefined}>
                      <td className="mono">{i.source}</td>
                      <td className="muted">~{i.tokens}</td>
                      <td>{toggle(i)}</td>
                    </tr>
                  ))}
              </tbody>
            </table>
            <ContextUseTable use={thread.contextUse} />
            <h3>Full text</h3>
            <pre className="agent-center-pre">{preview.pack}</pre>
          </>
        )}
      </section>
    );
  }
  if (tab === 'wraps') {
    return (
      <section className="agent-center-section">
        <h2>Prefix and suffix</h2>
        {preview.wraps.length === 0 && (
          <p className="muted">
            No prefix or suffix. Add a <code>prompt</code> block to a .connor.jsonc on this scope's path.
          </p>
        )}
        {preview.wraps.map((w) => (
          <div key={w.folder} className="agent-center-card">
            <h3 className="mono">{w.folder === '.' ? 'repo root' : w.folder}/.connor.jsonc</h3>
            {WRAP_FIELDS.filter(([k]) => (w.prompt[k] ?? '').trim()).map(([k, label]) => (
              <div key={k}>
                <div className="muted">{label}</div>
                <pre className="agent-center-pre">{w.prompt[k]}</pre>
              </div>
            ))}
          </div>
        ))}
      </section>
    );
  }
  return (
    <section className="agent-center-section">
      <h2>Rules · ~{ruleTokens(preview)} tokens</h2>
      <p className="muted">AGENTS.md files and rule toggles, re-sent on every model call.</p>
      <table className="agent-center-table">
        <tbody>
          {preview.items
            .filter((i) => i.rule)
            .map((i) => (
              <tr key={i.source} className={i.off ? 'prompt-part-off' : undefined}>
                <td className="mono">{i.source}</td>
                <td className="muted">~{i.tokens}</td>
                <td>{toggle(i)}</td>
              </tr>
            ))}
        </tbody>
      </table>
    </section>
  );
}

/** On/off for one part of this thread's system prompt (#728). */
function PartSwitch({ item, disabled, onToggle }: { item: PromptPreview['items'][number]; disabled: boolean; onToggle: () => void }) {
  return (
    <button
      role="switch"
      aria-checked={!item.off}
      aria-label={`Send ${item.source}`}
      className={`pill sm${item.off ? '' : ' on'}`}
      disabled={disabled}
      title={item.off ? 'Off for this thread: not sent. Click to send it again.' : 'Sent. Click to leave it out of this thread.'}
      onClick={onToggle}
    >
      {item.off ? 'Off' : 'On'}
    </button>
  );
}

/** Files pinned into this thread's system prompt, as they were when pinned (#728). */
function PinnedFiles({ pins, busy, onPins }: { pins: string[]; busy: boolean; onPins: (pins: string[]) => Promise<void> }) {
  const [path, setPath] = useState('');
  const add = () => {
    const p = path.trim();
    if (!p || busy) return;
    void onPins([...pins, p]).then(() => setPath(''));
  };
  return (
    <>
      <h3>Pinned files</h3>
      {pins.length === 0 && <p className="muted">None. A pinned file goes into the system prompt as it is when you pin it (at most 8 files, 16 KB each).</p>}
      {pins.length > 0 && (
        <table className="agent-center-table">
          <tbody>
            {pins.map((p) => (
              <tr key={p}>
                <td className="mono">{p}</td>
                <td>
                  <button className="sm ghost" disabled={busy} aria-label={`Unpin ${p}`} onClick={() => void onPins(pins.filter((x) => x !== p))}>
                    Unpin
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <div className="prompt-pin-row">
        <input
          value={path}
          placeholder="Repo path, e.g. docs/agent.md"
          aria-label="File to pin"
          onChange={(e) => setPath(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') add();
          }}
        />
        <button disabled={busy || !path.trim()} onClick={add}>
          Pin
        </button>
      </div>
    </>
  );
}

function SettingsView({
  thread,
  models,
  busy,
  onPickModel,
  providersFocus,
  onProvidersChanged,
}: {
  thread: AgentThreadView;
  models: AgentModels | null;
  busy: string;
  onPickModel: (choice: AgentModelChoice) => Promise<void>;
  providersFocus: { provider: string | null; n: number } | null;
  onProvidersChanged: () => void;
}) {
  const current = { provider: thread.provider, model: thread.model };
  const keyed = keyedProviders(models);
  const [otherProvider, setOtherProvider] = useState(thread.provider);
  const [otherModel, setOtherModel] = useState('');
  useEffect(() => setOtherProvider(keyed.includes(thread.provider) ? thread.provider : (keyed[0] ?? '')), [thread.provider, keyed.join()]);
  const locked = !!busy || !!thread.pending;
  const other = customModel(otherProvider, otherModel);

  return (
    <section className="agent-center-section">
      <h2>Agent settings</h2>
      <div className="agent-settings-current">
        <span className="muted">This thread runs on</span>
        <span className="agent-model-chip big">{modelLabel(current)}</span>
      </div>
      <p className="muted">
        Pick another model between turns. The history goes to the new model as it is.
        {thread.pending ? ' Answer the permission request first.' : ''}
      </p>

      {(models?.locks ?? []).map((l) => (
        <p key={l.key} className="muted">
          <span className="mono">
            {l.key} = {l.value}
          </span>
          : {l.reason}
        </p>
      ))}
      {!models && <p className="muted">Loading models…</p>}
      {models && keyed.length === 0 && <p className="muted">No provider has a key. Set one below with /login (this process only), or set its variable and restart Connor.</p>}
      {groupModels(models, current).map((g) => (
        <div key={g.provider} className="agent-model-group">
          <h3>{g.provider}</h3>
          <div className="agent-model-list" role="radiogroup" aria-label={`${g.provider} models`}>
            {g.models.map((m) => {
              const choice = { provider: g.provider, model: m.model };
              const on = sameModel(choice, current);
              return (
                <button
                  key={m.model}
                  role="radio"
                  aria-checked={on}
                  className={`pill${on ? ' on' : ''}`}
                  disabled={locked || on || !keyed.includes(g.provider) || !!lockReason(models, choice)}
                  title={lockReason(models, choice) ?? (keyed.includes(g.provider) ? `Use ${modelLabel(choice)}` : `No key for ${g.provider}`)}
                  onClick={() => void onPickModel(choice)}
                >
                  <span className="mono">{m.label}</span>
                </button>
              );
            })}
          </div>
        </div>
      ))}

      {(models?.instances ?? []).length > 0 && (
        <div className="agent-model-group">
          <h3>CLI instances</h3>
          <p className="muted">Your own agent CLI and login, through its ACP adapter. A thread with history starts a new agent session there, seeded with a size-limited handoff (summary, newest turns, pinned context); the thread log keeps the full transcript.</p>
          <div className="agent-model-list" role="radiogroup" aria-label="CLI instances">
            {(models?.instances ?? []).map((instance) => {
              const choice = { provider: `cli:${instance.id}`, model: instance.driver };
              const on = sameModel(choice, current);
              return (
                <button
                  key={instance.id}
                  role="radio"
                  aria-checked={on}
                  className={`pill${on ? ' on' : ''}`}
                  disabled={locked || on || !instance.available || !!lockReason(models, choice)}
                  title={lockReason(models, choice) ?? (instance.available ? `Use ${instance.displayName}` : `Unavailable: ${instance.reason ?? ''}`)}
                  onClick={() => void onPickModel(choice)}
                >
                  <span className="mono">{instance.displayName}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {keyed.length > 0 && (
        <div className="agent-model-group">
          <h3>Other model id…</h3>
          <div className="row agent-model-other">
            <Select
              value={otherProvider}
              aria-label="Provider for another model id"
              options={keyed.map((p) => ({ value: p, label: p }))}
              onChange={setOtherProvider}
            />
            <input
              value={otherModel}
              placeholder={otherProvider === 'openrouter' ? 'e.g. meta-llama/llama-4-maverick' : 'model id'}
              aria-label="Model id"
              onChange={(e) => setOtherModel(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && other && !locked) void onPickModel(other).then(() => setOtherModel(''));
              }}
            />
            <button className="primary" disabled={!other || locked} onClick={() => other && void onPickModel(other).then(() => setOtherModel(''))}>
              Use
            </button>
          </div>
        </div>
      )}

      <ProvidersSection focus={providersFocus} onChanged={onProvidersChanged} />

      <h3>Thread</h3>
      <table className="agent-center-table">
        <tbody>
          <tr>
            <td>Thread</td>
            <td className="mono">{thread.id}</td>
          </tr>
          <tr>
            <td>Scope</td>
            <td className="mono">{thread.scope === '.' ? 'repo root' : thread.scope}</td>
          </tr>
          <tr>
            <td>Worktree</td>
            <td className="mono">{thread.worktree ? `${thread.worktree.branch}${thread.worktree.exists ? '' : ' (folder removed)'}` : 'main tree'}</td>
          </tr>
          <tr>
            <td>Token use</td>
            <td>~{Math.round(thread.contextTokens / 1000)}k tokens on the last call</td>
          </tr>
          {thread.parent && (
            <tr>
              <td>Forked from</td>
              <td className="mono">{thread.parent}</td>
            </tr>
          )}
        </tbody>
      </table>
    </section>
  );
}

/** `/help`: every web command by group; `/help <command>` shows that one first. */
function HelpView({ commands, focus }: { commands: CommandCatalog | null; focus: string | null }) {
  if (!commands) return <div className="muted">Loading…</div>;
  const focused = focus ? findCommand(commands.commands, focus) : undefined;
  return (
    <section className="agent-center-section">
      <h2>Commands</h2>
      <p className="muted">
        Type <kbd>/</kbd> at the start of the composer, or press <kbd>⌘K</kbd> / <kbd>Ctrl+K</kbd> anywhere. Start a message with <kbd>//</kbd> to send a
        literal <kbd>/</kbd>. Read-only commands also run while the agent works. The terminal UI (<code>connor tui</code>) has the same commands.
      </p>
      {focused && (
        <div className="command-help focused">
          <CommandHelp spec={focused} />
        </div>
      )}
      {groupCommands(commands).map((g) => (
        <div key={g.id} className="command-help-group">
          <h3>{g.label}</h3>
          {g.commands.map((c) => (
            <div key={c.name} className="command-help">
              <CommandHelp spec={c} />
            </div>
          ))}
        </div>
      ))}
    </section>
  );
}

function CommandHelp({ spec }: { spec: CommandCatalog['commands'][number] }) {
  return (
    <>
      <div>
        <code>{commandUsage(spec)}</code>
        {spec.aliases.length > 0 && <span className="muted"> · also {spec.aliases.map((a) => `/${a}`).join(', ')}</span>}
        {spec.readOnly && <span className="muted"> · read-only</span>}
      </div>
      <div>{spec.summary}</div>
      {spec.details && <div className="muted">{spec.details}</div>}
    </>
  );
}

/** What this thread used (#728): tool calls per tool, and the tool calls that named
 *  something a pack section lists (an estimate), to tune the section budgets. */
function ContextUseTable({ use }: { use: AgentThreadView['contextUse'] }) {
  const pack = countRows(use?.pack);
  const tools = countRows(use?.tools);
  return (
    <>
      <h3>Used in this thread</h3>
      {pack.length === 0 && tools.length === 0 ? (
        <p className="muted">No tool calls yet.</p>
      ) : (
        <>
          <p className="muted">Pack rows: tool calls that named a path or name the section lists (an estimate).</p>
          <table className="agent-center-table" aria-label="Context use">
            <tbody>
              {pack.map(([name, n]) => (
                <tr key={`pack:${name}`}>
                  <td className="mono">pack: {name}</td>
                  <td className="muted">{n}</td>
                </tr>
              ))}
              {tools.map(([name, n]) => (
                <tr key={`tool:${name}`}>
                  <td className="mono">{name}</td>
                  <td className="muted">{n}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </>
      )}
    </>
  );
}
