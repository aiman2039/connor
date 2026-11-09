// `@path` mentions, `/rewind`, `/copy` and `/export` in the agent composer. Pure helpers;
// AgentPanel holds the state. The rules match the Rust side
// (apps/backend/src/agent/mentions.rs, files.rs, export.rs).

import type { TranscriptEntry } from '../api/types.js';

/** Files the `@` picker shows at most (as `GET /api/files`). */
export const FILE_LIMIT = 50;

const TRAILING = /[.,;:!?)\]}'"]+$/;

/** The mentioned paths in order (each once) and the text to send (`@@` → `@`). */
export function parseMentions(text: string): { message: string; paths: string[] } {
  let message = '';
  const paths: string[] = [];
  let prev: string | null = null;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if (c !== '@') {
      message += c;
      prev = c;
      continue;
    }
    if (text[i + 1] === '@') {
      message += '@';
      prev = '@';
      i++;
      continue;
    }
    message += '@';
    if (prev === null || /\s/.test(prev)) {
      const token = /^\S*/.exec(text.slice(i + 1))?.[0] ?? '';
      const path = token.replace(TRAILING, '');
      if (path && !path.startsWith('@') && !paths.includes(path)) paths.push(path);
    }
    prev = '@';
  }
  return { message, paths };
}

/** The `@` mention the caret is in: where the `@` is and the text after it. */
export function activeMention(text: string, caret: number): { start: number; query: string } | null {
  const before = text.slice(0, caret);
  const start = Math.max(before.lastIndexOf(' '), before.lastIndexOf('\n'), before.lastIndexOf('\t')) + 1;
  const word = before.slice(start);
  if (!word.startsWith('@') || word.startsWith('@@')) return null;
  return { start, query: word.slice(1) };
}

/** Puts `@path ` in place of the typed mention; the caret goes after it. */
export function insertMention(text: string, start: number, caret: number, path: string): { text: string; caret: number } {
  const inserted = `@${path} `;
  return { text: text.slice(0, start) + inserted + text.slice(caret), caret: start + inserted.length };
}

/** Fuzzy score (higher is better), null when the query chars are not all in order. */
export function fuzzyScore(path: string, needle: string): number | null {
  if (!needle) return 0;
  const hay = path.toLowerCase();
  const nameStart = hay.lastIndexOf('/') + 1;
  let score = 0;
  let at = 0;
  let last = -2;
  for (const want of needle) {
    const found = hay.indexOf(want, at);
    if (found < 0) return null;
    score += 1;
    if (last + 1 === found) score += 5;
    if (found === 0 || '/_-. '.includes(hay[found - 1]!)) score += 8;
    if (found >= nameStart) score += 2;
    last = found;
    at = found + 1;
  }
  if (hay.slice(nameStart).includes(needle)) score += 30;
  else if (hay.includes(needle)) score += 15;
  return score;
}

/** Files in the scope first, then by score, shorter paths, path order. */
export function rankFiles(files: string[], query: string, scope: string, limit = FILE_LIMIT): string[] {
  const needle = query.trim().replace(/^\.\//, '').toLowerCase();
  const folder = scope.trim().replace(/^\/+|\/+$/g, '');
  const inScope = (p: string) => !folder || folder === '.' || p.startsWith(`${folder}/`);
  return files
    .map((path) => ({ path, scope: inScope(path), score: fuzzyScore(path, needle) }))
    .filter((r): r is { path: string; scope: boolean; score: number } => r.score !== null)
    .sort((a, b) => Number(b.scope) - Number(a.scope) || b.score - a.score || a.path.length - b.path.length || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0))
    .slice(0, limit)
    .map((r) => r.path);
}

/** A finished reply: `keep` forks right after it. */
export interface Reply {
  keep: number;
  text: string;
}

/** The finished replies (transcript entries with `fork_at`), oldest first. */
export function finishedReplies(transcript: TranscriptEntry[]): Reply[] {
  const out: Reply[] = [];
  for (const e of transcript) {
    if (e.kind === 'assistant' && e.fork_at !== undefined) out.push({ keep: e.fork_at, text: e.text });
  }
  return out;
}

/** The first non-empty line of a reply, for the rewind picker. */
export function firstLine(text: string): string {
  return text.split('\n').find((l) => l.trim())?.trim() ?? '(no text)';
}

/** `/copy [N]`: the Nth-latest finished reply, or an error. */
export function replyToCopy(transcript: TranscriptEntry[], arg?: string): { text: string; n: number } | { error: string } {
  const raw = (arg ?? '').trim();
  const n = raw ? Number(raw) : 1;
  if (!Number.isInteger(n) || n < 1) return { error: `\`/copy ${raw}\`: N is a number from 1 (1 = the last reply).` };
  const replies = finishedReplies(transcript);
  const reply = replies[replies.length - n];
  if (!reply) return { error: replies.length ? `There are only ${replies.length} finished replies.` : 'No finished reply to copy yet.' };
  return { text: reply.text, n };
}

/** `connor-thread-<id>.md` (as the server's Content-Disposition). */
export function exportFileName(id: string): string {
  return `connor-thread-${id}.md`;
}

/** What the page needs to copy text: the async clipboard, else a selected textarea. */
export interface CopyEnv {
  clipboard?: { writeText: (text: string) => Promise<void> } | null;
  /** Fallback: select `text` in a hidden textarea and run the copy command. */
  selectCopy: (text: string) => boolean;
}

/** Copies `text`; says which way worked, or throws. */
export async function copyText(text: string, env: CopyEnv): Promise<'clipboard' | 'selection'> {
  if (env.clipboard) {
    try {
      await env.clipboard.writeText(text);
      return 'clipboard';
    } catch {
      // Not allowed (no focus, insecure page): try the selection.
    }
  }
  if (env.selectCopy(text)) return 'selection';
  throw new Error('The browser did not allow copying.');
}
