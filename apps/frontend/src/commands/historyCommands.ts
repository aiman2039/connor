/** Arguments of the history commands (#267): `/summary [edit]`, `/context [add <text> | clear]`. */

export type SummaryAction = { kind: 'view' } | { kind: 'edit' } | { kind: 'error'; error: string };

export type ContextAction = { kind: 'view' } | { kind: 'add'; text: string } | { kind: 'clear' } | { kind: 'error'; error: string };

/** `/summary` shows the summary; `/summary edit` opens the editor. */
export function parseSummaryArg(arg?: string): SummaryAction {
  const word = (arg ?? '').trim();
  if (!word) return { kind: 'view' };
  if (word === 'edit') return { kind: 'edit' };
  return { kind: 'error', error: `\`/summary ${word}\`: use \`/summary\` or \`/summary edit\`.` };
}

/** `/context` shows the context view; `add <text>` adds a note; `clear` removes the notes. */
export function parseContextArg(arg?: string): ContextAction {
  const line = (arg ?? '').trim();
  if (!line) return { kind: 'view' };
  const word = line.split(/\s+/, 1)[0];
  const rest = line.slice(word.length).trim();
  if (word === 'add' && rest) return { kind: 'add', text: rest };
  if (word === 'add') return { kind: 'error', error: 'Type the context after `/context add`.' };
  if (word === 'clear' && !rest) return { kind: 'clear' };
  return { kind: 'error', error: `\`/context ${line}\`: use \`/context\`, \`/context add <text>\` or \`/context clear\`.` };
}

/** The note for a `pruned` run event: old tool results shortened without a model call. */
export function prunedNote(event: Record<string, unknown>): string | null {
  if (typeof event.results !== 'number' || typeof event.chars_before !== 'number' || typeof event.chars_after !== 'number')
    return null;
  return `Pruned ${event.results} old tool result(s) (${event.chars_before} → ${event.chars_after} chars)`;
}

/** The note for a `compacted` run event: sizes before and after when the server sends them. */
export function compactedNote(event: Record<string, unknown>): string | null {
  if (typeof event.removed_messages !== 'number') return null;
  const moved = `${event.removed_messages} older message(s) into the summary`;
  if (typeof event.tokens_before === 'number' && typeof event.tokens_after === 'number')
    return `Compacted: ~${event.tokens_before} → ~${event.tokens_after} tokens (${moved})`;
  return `Compacted ${moved}`;
}
