import type { TodoItem } from '../api/types.js';

/** A composer line that starts with `!`: a command to run, or (`!!text`) the message `!text`. */
export type BangLine = { kind: 'command'; argv: string[] } | { kind: 'message'; text: string } | { kind: 'error'; error: string };

/**
 * `!cmd args` → argv, split like a shell splits words (quotes, backslash escapes) as the
 * terminal UI does (`ShellHelpers::parse`). No shell runs: `|`, `*` and `$X` are plain words.
 * `null` when the line does not start with `!`.
 */
export function parseBang(text: string): BangLine | null {
  const start = text.trimStart();
  if (!start.startsWith('!')) return null;
  const body = start.slice(1);
  if (body.startsWith('!')) return { kind: 'message', text: body };
  const argv = splitArgv(body);
  if (argv === null) return { kind: 'error', error: '`!`: a quote is not closed' };
  if (argv.length === 0) return { kind: 'error', error: 'Type a command after `!` (`!!` sends a `!`).' };
  return { kind: 'command', argv };
}

/** POSIX-like word splitting: `'…'` literal, `"…"` with `\"` `\\` `\$` `` \` `` escapes, `\x` outside quotes. `null` on an open quote. */
export function splitArgv(text: string): string[] | null {
  const words: string[] = [];
  let word = '';
  let inWord = false;
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quote === "'") {
      if (c === "'") quote = null;
      else word += c;
    } else if (quote === '"') {
      if (c === '"') quote = null;
      else if (c === '\\' && i + 1 < text.length && '"\\$`\n'.includes(text[i + 1])) word += text[++i];
      else word += c;
    } else if (/\s/.test(c)) {
      if (inWord) words.push(word);
      word = '';
      inWord = false;
    } else {
      inWord = true;
      if (c === "'" || c === '"') quote = c;
      else if (c === '\\') {
        if (i + 1 >= text.length) return null;
        word += text[++i];
      } else word += c;
    }
  }
  if (quote) return null;
  if (inWord) words.push(word);
  return words;
}

/** A checkbox for a todo item. */
export function todoMark(status: TodoItem['status']): string {
  return status === 'done' ? '✓' : status === 'in_progress' ? '◐' : '○';
}

/** `Todo 2/5` header text. */
export function todoSummary(items: TodoItem[]): string {
  const done = items.filter((i) => i.status === 'done').length;
  return `Todo ${done}/${items.length}`;
}

/** `/plan [on|off]`: the new value, toggling without an argument. */
export function planArg(arg: string | undefined, current: boolean): boolean | { error: string } {
  const value = arg?.trim().toLowerCase() ?? '';
  if (!value) return !current;
  if (value === 'on') return true;
  if (value === 'off') return false;
  return { error: `\`/plan ${arg?.trim()}\`: use /plan [on|off]` };
}
