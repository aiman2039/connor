// Slash commands in the web UI: parsing, the `/` popup and the ⌘K palette. The catalog
// comes from GET /api/commands (shared with `connor tui`); these rules match the Rust
// parser in apps/backend/src/commands.

import type { CommandCatalog, CommandSpec } from '../api/types.js';

export type Surface = 'tui' | 'web';

export interface ParsedCommand {
  spec: CommandSpec;
  /** One value per given argument; optional ones at the end may be missing. */
  args: string[];
}

/** What the user typed: a message for the model, a command, or a command error. */
export type CommandLine =
  | { kind: 'message'; text: string }
  | { kind: 'command'; command: ParsedCommand }
  | { kind: 'error'; error: string };

/** Largest edit distance a "did you mean" suggestion may have. */
const SUGGEST_DISTANCE = 2;

const SURFACE_LABEL: Record<Surface, string> = { tui: 'the terminal UI', web: 'the web UI' };

function offered(catalog: CommandSpec[], surface: Surface): CommandSpec[] {
  return catalog.filter((c) => c.surfaces[surface]);
}

/** `/name <required> [optional]`. */
export function commandUsage(spec: CommandSpec): string {
  return [`/${spec.name}`, ...spec.args.map((a) => (a.required ? `<${a.name}>` : `[${a.name}]`))].join(' ');
}

/** True when the command cannot run without typing an argument first. */
export function needsArgs(spec: CommandSpec): boolean {
  return spec.args.some((a) => a.required);
}

/** The command with this name or alias (with or without `/`, any case). */
export function findCommand(catalog: CommandSpec[], name: string): CommandSpec | undefined {
  const key = name.replace(/^\/+/, '').toLowerCase();
  return catalog.find((c) => c.name === key || c.aliases.includes(key));
}

/** Optimal string alignment distance (Damerau–Levenshtein without repeated edits). */
export function editDistance(a: string, b: string): number {
  const rows = a.length + 1;
  const cols = b.length + 1;
  const d: number[][] = Array.from({ length: rows }, (_, i) => Array.from({ length: cols }, (_, j) => (i === 0 ? j : j === 0 ? i : 0)));
  for (let i = 1; i < rows; i++) {
    for (let j = 1; j < cols; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      let best = Math.min(d[i - 1]![j]! + 1, d[i]![j - 1]! + 1, d[i - 1]![j - 1]! + cost);
      if (i > 1 && j > 1 && a[i - 1] === b[j - 2] && a[i - 2] === b[j - 1]) best = Math.min(best, d[i - 2]![j - 2]! + 1);
      d[i]![j] = best;
    }
  }
  return d[a.length]![b.length]!;
}

/** The closest command name for a typo, or the only command that starts with it. */
export function suggestCommand(catalog: CommandSpec[], name: string, surface: Surface = 'web'): string | undefined {
  const key = name.replace(/^\/+/, '').toLowerCase();
  const list = offered(catalog, surface);
  const starts = list.filter((c) => c.name.startsWith(key));
  if (starts.length === 1) return starts[0]!.name;
  let best: { distance: number; name: string } | undefined;
  for (const c of list) {
    for (const word of [c.name, ...c.aliases]) {
      const distance = editDistance(key, word);
      if (distance <= SUGGEST_DISTANCE && distance < word.length && (!best || distance < best.distance)) best = { distance, name: c.name };
    }
  }
  return best?.name;
}

/** The first word (quotes keep spaces and are dropped) and the rest; null on an open quote. */
export function nextToken(text: string): [string, string] | null {
  let value = '';
  let quote: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (quote) {
      if (c === quote) quote = null;
      else value += c;
    } else if (c === '"' || c === "'") quote = c;
    else if (/\s/.test(c)) return [value, text.slice(i)];
    else value += c;
  }
  return quote ? null : [value, ''];
}

function unquote(text: string): string {
  for (const q of ['"', "'"]) {
    if (text.length >= 2 && text.startsWith(q) && text.endsWith(q) && !text.slice(1, -1).includes(q)) return text.slice(1, -1);
  }
  return text;
}

function parseArgs(spec: CommandSpec, rest: string): string[] | string {
  const values: string[] = [];
  let cursor = rest.trim();
  for (let i = 0; i < spec.args.length && cursor; i++) {
    if (i === spec.args.length - 1 && spec.args[i]!.kind === 'text') {
      values.push(unquote(cursor));
      cursor = '';
      break;
    }
    const token = nextToken(cursor);
    if (!token) return `\`/${spec.name}\`: a quote is not closed`;
    values.push(token[0]);
    cursor = token[1].trimStart();
  }
  if (cursor) return `\`/${spec.name}\` takes at most ${spec.args.length} argument(s); usage: ${commandUsage(spec)}`;
  const missing = spec.args.slice(values.length).find((a) => a.required);
  if (missing) return `\`/${spec.name}\` needs <${missing.name}>; usage: ${commandUsage(spec)}`;
  return values;
}

/** Splits input into a message or a command. `//text` is the message `/text`. */
export function parseCommandLine(input: string, catalog: CommandSpec[], surface: Surface = 'web'): CommandLine {
  const start = input.trimStart();
  if (!start.startsWith('/')) return { kind: 'message', text: input };
  const body = start.slice(1);
  if (body.startsWith('/')) return { kind: 'message', text: body };
  const match = /^(\S*)(.*)$/s.exec(body);
  const name = match?.[1] ?? '';
  const rest = match?.[2] ?? '';
  if (!name) return { kind: 'error', error: 'Type a command after `/` (`/help` lists them; `//` sends a `/`).' };
  const spec = findCommand(catalog, name);
  if (!spec) {
    const hint = suggestCommand(catalog, name, surface);
    return { kind: 'error', error: `Unknown command \`/${name}\`${hint ? `; did you mean \`/${hint}\`?` : ''}` };
  }
  if (!spec.surfaces[surface]) return { kind: 'error', error: `\`/${spec.name}\` is not available in ${SURFACE_LABEL[surface]}` };
  const args = parseArgs(spec, rest);
  if (typeof args === 'string') return { kind: 'error', error: args };
  return { kind: 'command', command: { spec, args } };
}

/** The popup's filter: the text after `/` while the input is only `/name` (no space,
 *  not `//`), else null. */
export function popupQuery(input: string): string | null {
  if (!input.startsWith('/') || input.startsWith('//') || /\s/.test(input)) return null;
  return input.slice(1).toLowerCase();
}

function rank(spec: CommandSpec, query: string, summaries: boolean): number | null {
  if (spec.name.startsWith(query)) return 0;
  if (spec.aliases.some((a) => a.startsWith(query))) return 1;
  if (spec.name.includes(query)) return 2;
  if (summaries && spec.summary.toLowerCase().includes(query)) return 3;
  return null;
}

function ranked(catalog: CommandSpec[], query: string, surface: Surface, summaries: boolean): CommandSpec[] {
  const q = query.replace(/^\/+/, '').trim().toLowerCase();
  return offered(catalog, surface)
    .map((spec, order) => ({ spec, order, rank: rank(spec, q, summaries) }))
    .filter((r): r is { spec: CommandSpec; order: number; rank: number } => r.rank !== null)
    .sort((a, b) => a.rank - b.rank || a.order - b.order)
    .map((r) => r.spec);
}

/** The `/` popup: name prefix, then alias prefix, then anywhere in a name (as the TUI). */
export function completeCommands(catalog: CommandSpec[], prefix: string, surface: Surface = 'web'): CommandSpec[] {
  return ranked(catalog, prefix, surface, false);
}

/** The ⌘K palette: like the popup, and also matches words in the summary. */
export function paletteMatches(catalog: CommandSpec[], query: string, surface: Surface = 'web'): CommandSpec[] {
  return ranked(catalog, query, surface, true);
}

/** Moves a list selection by `delta`, wrapping; 0 for an empty list. */
export function moveSelection(index: number, delta: number, count: number): number {
  if (count <= 0) return 0;
  return (((Math.min(index, count - 1) + delta) % count) + count) % count;
}

/** The text a pick puts in the composer: `/name ` when it takes arguments. */
export function completion(spec: CommandSpec): string {
  return `/${spec.name}${spec.args.length ? ' ' : ''}`;
}

/** Commands of `surface` under their group headings, in catalog order; empty groups dropped. */
export function groupCommands(catalog: CommandCatalog, surface: Surface = 'web'): { id: string; label: string; commands: CommandSpec[] }[] {
  const list = offered(catalog.commands, surface);
  return catalog.groups.map((g) => ({ ...g, commands: list.filter((c) => c.group === g.id) })).filter((g) => g.commands.length > 0);
}

/** Why a command cannot run now, or null. */
export function commandBlocked(spec: CommandSpec, state: { busy: boolean; hasThread: boolean }): string | null {
  if (state.busy && !spec.readOnly) return `The agent is working; \`/${spec.name}\` waits for it to finish.`;
  if (spec.needsThread && !state.hasThread) return `\`/${spec.name}\` needs an open thread.`;
  return null;
}
