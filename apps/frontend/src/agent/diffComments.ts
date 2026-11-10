/** Line comments on the `/diff` view (#525): where each diff line is, and the one message "Send" makes. */

import type { DiffFilePart } from './diffView.js';
import type { ReviewFinding, Severity } from '../commands/reviewCommands.js';

/** One diff line's place: the line number in the new file and in the old file (null when the line is not on that side). */
export interface DiffLinePlace {
  newLine: number | null;
  oldLine: number | null;
  /** Index of the hunk header (`@@`) above the line, or -1 outside a hunk. */
  hunk: number;
}

/** A pending comment on a diff line. `index` is the line's index in the file's diff lines, or -1 for the whole file. */
export interface DiffComment {
  id: string;
  file: string;
  index: number;
  /** The line in the new file (old file for a removed line), or null for the whole file. */
  line: number | null;
  side: 'new' | 'old';
  body: string;
  /** `review`: a finding of the Review action; `user`: typed on the diff. */
  source: 'user' | 'review';
  severity?: Severity;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** The place of each line of one file's diff (same order as `part.lines`). */
export function linePlaces(part: DiffFilePart): DiffLinePlace[] {
  let oldAt = 0;
  let newAt = 0;
  let hunk = -1;
  return part.lines.map((line, i) => {
    const header = HUNK.exec(line);
    if (header) {
      oldAt = Number(header[1]);
      newAt = Number(header[2]);
      hunk = i;
      return { newLine: null, oldLine: null, hunk };
    }
    if (hunk < 0 || line.startsWith('\\')) return { newLine: null, oldLine: null, hunk };
    if (line.startsWith('+')) return { newLine: newAt++, oldLine: null, hunk };
    if (line.startsWith('-')) return { newLine: null, oldLine: oldAt++, hunk };
    return { newLine: newAt++, oldLine: oldAt++, hunk };
  });
}

/** A comment for line `index` of `part`, or null when the line cannot take one (a header line). */
export function lineComment(part: DiffFilePart, index: number, body: string, id: string): DiffComment | null {
  const place = linePlaces(part)[index];
  if (!place) return null;
  const side = place.newLine !== null ? 'new' : 'old';
  const line = place.newLine ?? place.oldLine;
  if (line === null) return null;
  return { id, file: part.path, index, line, side, body, source: 'user' };
}

/** Review findings as comments: on the line of the new file when the diff shows it, else on the whole file. */
export function findingComments(parts: readonly DiffFilePart[], findings: readonly ReviewFinding[], idPrefix: string): DiffComment[] {
  return findings.map((f, n) => {
    const part = parts.find((p) => p.path === f.file);
    const index = part && f.line !== null ? linePlaces(part).findIndex((p) => p.newLine === f.line) : -1;
    const text = [f.title, f.detail, f.suggestion ? `Fix: ${f.suggestion}` : ''].filter(Boolean).join('\n');
    return { id: `${idPrefix}-${n}`, file: f.file, index, line: f.line, side: 'new', body: text, source: 'review', severity: f.severity };
  });
}

/** The hunk lines that end at the comment's line: the `@@` header and up to 3 lines before it. */
function quote(part: DiffFilePart | undefined, c: DiffComment): string[] {
  if (!part || c.index < 0) return [];
  const place = linePlaces(part)[c.index];
  if (!place || place.hunk < 0) return [];
  const from = Math.max(place.hunk + 1, c.index - 3);
  return [part.lines[place.hunk], ...part.lines.slice(from, c.index + 1)];
}

/** `file:line`, `file:line (removed line)` or `file`. */
export function commentPlace(c: Pick<DiffComment, 'file' | 'line' | 'side'>): string {
  if (c.line === null) return c.file;
  return c.side === 'old' ? `${c.file}:${c.line} (removed line)` : `${c.file}:${c.line}`;
}

/** All comments as one user message, by file then line, each with `file:line` and the quoted hunk. Empty comments are left out. */
export function commentsMessage(parts: readonly DiffFilePart[], comments: readonly DiffComment[]): string {
  const kept = comments.filter((c) => c.body.trim());
  if (!kept.length) return '';
  const order = (file: string) => {
    const at = parts.findIndex((p) => p.path === file);
    return at < 0 ? parts.length : at;
  };
  const sorted = [...kept].sort((a, b) => order(a.file) - order(b.file) || a.file.localeCompare(b.file) || a.index - b.index);
  const files = new Set(sorted.map((c) => c.file)).size;
  const out = [`Review comments on your diff: ${sorted.length} comment(s) in ${files} file(s). Address each one.`];
  sorted.forEach((c, n) => {
    const tag = c.source === 'review' ? ` [review${c.severity ? `, ${c.severity}` : ''}]` : '';
    out.push('', `${n + 1}. ${commentPlace(c)}${tag}`);
    const lines = quote(
      parts.find((p) => p.path === c.file),
      c,
    );
    if (lines.length) out.push('```diff', ...lines, '```');
    out.push(c.body.trim());
  });
  return out.join('\n');
}
