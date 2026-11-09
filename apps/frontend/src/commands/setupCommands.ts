/** Setup commands (#263 P2): custom commands (`.connor/commands/*.md`) and `/init`.
 * Types, API calls and pure helpers. */

import type { CommandCatalog, CommandSpec, CustomCommand } from '../api/types.js';

/** The `/help` group of custom commands. */
export const CUSTOM_GROUP = { id: 'custom', label: 'Custom (.connor/commands)' };

/** POST /api/commands/expand */
export interface ExpandedCommand {
  name: string;
  prompt: string;
  model: string | null;
  scope: string | null;
  source: string;
}

/** POST /api/init: a proposal for an existing `.connor.md` (nothing is written yet). */
export interface SpecProposal {
  component: string;
  file: string;
  /** The file when the proposal was made; apply refuses when it changed. */
  base: string;
  content: string;
  diff: string;
  addedUses: string[];
}

export type InitResult = ({ kind: 'created' } & { component: string; file: string; content: string }) | ({ kind: 'proposal' } & SpecProposal);

async function call<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init);
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res.json() as Promise<T>;
}

function postJson<T>(url: string, body?: unknown): Promise<T> {
  return call<T>(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
}

export const setupApi = {
  /** The catalog with the custom commands of the thread's scope, merged. */
  catalog: (thread?: string) => call<CommandCatalog>(thread ? `/api/commands?thread=${encodeURIComponent(thread)}` : '/api/commands').then(withCustom),
  expand: (thread: string | undefined, name: string, args: string) => postJson<ExpandedCommand>('/api/commands/expand', { thread, name, args }),
  init: (thread: string | undefined, component: string | undefined) => postJson<InitResult>('/api/init', { thread, component }),
  applyInit: (p: SpecProposal) => postJson<{ file: string }>('/api/init/apply', { component: p.component, base: p.base, content: p.content }),
};

/** A custom command as a catalog entry: one optional free-text argument. */
export function customSpec(cmd: CustomCommand): CommandSpec {
  const notes = [`From ${cmd.source}.`];
  if (cmd.model) notes.push(`Switches the thread to ${cmd.model} first.`);
  if (cmd.scope) notes.push(`Runs in a thread scoped to ${cmd.scope} (a new one when the scope differs).`);
  return {
    name: cmd.name,
    aliases: [],
    args: [{ name: argName(cmd.argumentHint), kind: 'text', required: false }],
    summary: cmd.description || `Custom command from ${cmd.source}`,
    details: `${notes.join(' ')} Sends this prompt ($ARGUMENTS = all arguments, $1 $2 … = words):\n${cmd.template}`,
    group: CUSTOM_GROUP.id,
    surfaces: { tui: true, web: true },
    needsThread: true,
    readOnly: false,
    custom: cmd,
  };
}

/** The argument name in usage lines (`[name]`): a single `<x>` or `[x]` hint loses its own brackets. */
function argName(hint: string | null): string {
  const text = hint?.trim();
  if (!text) return 'arguments';
  const single = /^[<[]([^\s<>[\]]+)[>\]]$/.exec(text);
  return single ? single[1]! : text;
}

/** The catalog with its custom commands as entries of a "Custom" group (after the built-ins). */
export function withCustom(catalog: CommandCatalog): CommandCatalog {
  const custom = (catalog.custom?.commands ?? []).filter((c) => !catalog.commands.some((b) => b.name === c.name || b.aliases.includes(c.name)));
  if (!custom.length) return catalog;
  const groups = catalog.groups.some((g) => g.id === CUSTOM_GROUP.id) ? catalog.groups : [...catalog.groups, CUSTOM_GROUP];
  const builtins = catalog.commands.filter((c) => !c.custom);
  return { ...catalog, groups, commands: [...builtins, ...custom.map(customSpec)] };
}

/** What running an expanded custom command does before sending, and the notes that say so. */
export function customRunPlan(expanded: ExpandedCommand, threadScope: string | null): { newScope: string | null; model: string | null; notes: string[] } {
  const notes: string[] = [];
  const newScope = expanded.scope && expanded.scope !== (threadScope ?? '.') ? expanded.scope : null;
  if (newScope) notes.push(`/${expanded.name} runs in a new thread scoped to ${newScope} (its scope in ${expanded.source}).`);
  if (expanded.model) notes.push(`/${expanded.name} switches this thread to ${expanded.model} (its model); it stays after the run.`);
  return { newScope, model: expanded.model, notes };
}

/** `/init` argument: a component folder, or none for the scope's component. */
export function parseInitArg(arg: string | undefined): { component: string | undefined } | { error: string } {
  const words = (arg ?? '').trim().split(/\s+/).filter(Boolean);
  if (words.length > 1) return { error: 'Use /init or /init <component folder>.' };
  return { component: words[0] };
}

/** The line shown when `/init` wrote a new file or the model proposed nothing. */
export function initNote(result: InitResult): string | null {
  if (result.kind === 'created') return `/init wrote ${result.file} (the connor init draft: title, one line, uses from the code). Open it with /spec.`;
  if (!result.diff) return `/init: the model proposes no change to ${result.file}.`;
  return null;
}
