/** One file of a unified diff, for the `/diff` view (same split as the terminal UI). */
export interface DiffFilePart {
  path: string;
  added: number;
  removed: number;
  lines: string[];
}

/** `a/x b/x` → `x`. */
function headerPath(header: string): string {
  const at = header.lastIndexOf(' b/');
  return at < 0 ? header : header.slice(at + 3);
}

/** The path of a `+++ b/x` line, or of `--- a/x` (a deleted file has `+++ /dev/null`). */
function markerPath(line: string): string | null {
  if (line.startsWith('+++ b/')) return line.slice(6);
  if (line.startsWith('--- a/')) return line.slice(6);
  return null;
}

/** Splits a unified diff at each `diff --git` line, with +/- counts per file. Text before the first one is dropped. */
export function splitDiff(diff: string): DiffFilePart[] {
  const parts: DiffFilePart[] = [];
  let inHunk = false;
  const lines = diff.split('\n');
  if (lines[lines.length - 1] === '') lines.pop();
  for (const line of lines) {
    if (line.startsWith('diff --git ')) {
      parts.push({ path: headerPath(line.slice('diff --git '.length)), added: 0, removed: 0, lines: [] });
      inHunk = false;
    }
    const part = parts[parts.length - 1];
    if (!part) continue;
    if (line.startsWith('@@')) {
      inHunk = true;
    } else if (!inHunk) {
      const path = markerPath(line);
      if (path !== null) part.path = path;
    } else if (line.startsWith('+')) {
      part.added += 1;
    } else if (line.startsWith('-')) {
      part.removed += 1;
    }
    part.lines.push(line);
  }
  return parts;
}

/** `/diff <path>`: the file, or the files of a folder. `./` and a trailing `/` are ignored. */
export function filterDiffFiles(parts: DiffFilePart[], path: string | null | undefined): DiffFilePart[] {
  const only = (path ?? '').trim().replace(/^\.\//, '').replace(/\/+$/, '');
  if (!only) return parts;
  return parts.filter((p) => p.path === only || p.path.startsWith(`${only}/`));
}

/** What `/worktree` shows, one line each. */
export function worktreeLines(
  worktree: { path: string; branch: string; base: string; exists: boolean },
  uncommitted: number | null,
): string[] {
  return [
    `Worktree ${worktree.path} on ${worktree.branch}, from ${worktree.base.slice(0, 10)}.`,
    worktree.exists
      ? `The folder exists; ${uncommitted ?? '?'} file(s) with uncommitted changes.`
      : 'The folder was removed; the next run restores it from the branch.',
    `Merge: git merge ${worktree.branch} (run it in your main checkout; Connor never merges).`,
  ];
}

/** `/worktree <action>`: the action and whether `--force` was given, or an error. */
export function worktreeAction(args: string[]): { action: 'show' | 'merge-command' | 'remove'; force: boolean } | { error: string } {
  const words = args.join(' ').split(/\s+/).filter(Boolean);
  if (words.length === 0) return { action: 'show', force: false };
  if (words.length === 1 && words[0] === 'merge-command') return { action: 'merge-command', force: false };
  if (words[0] === 'remove' && (words.length === 1 || (words.length === 2 && words[1] === '--force'))) {
    return { action: 'remove', force: words.length === 2 };
  }
  return { error: `Unknown \`/worktree ${words.join(' ')}\`; use \`/worktree\`, \`/worktree merge-command\` or \`/worktree remove [--force]\`.` };
}

/** How the `/diff` view lays out each file. */
export type DiffMode = 'unified' | 'split';

/** One side of a split-diff row: the line's index in `part.lines` and its text. */
export interface SplitCell {
  index: number;
  text: string;
}

/** A split-diff row: a full-width line (file header, `@@` hunk, `\ No newline`) or the old and the new side. */
export type SplitRow = { kind: 'full'; cell: SplitCell } | { kind: 'pair'; left: SplitCell | null; right: SplitCell | null };

/** The rows of one file side by side: context on both sides, each run of removed lines next to the added lines after it. */
export function splitRows(part: DiffFilePart): SplitRow[] {
  const rows: SplitRow[] = [];
  let removed: SplitCell[] = [];
  let added: SplitCell[] = [];
  let inHunk = false;
  const flush = () => {
    for (let i = 0; i < Math.max(removed.length, added.length); i += 1) rows.push({ kind: 'pair', left: removed[i] ?? null, right: added[i] ?? null });
    removed = [];
    added = [];
  };
  part.lines.forEach((text, index) => {
    const cell = { index, text };
    if (text.startsWith('@@')) inHunk = true;
    if (inHunk && text.startsWith('-')) {
      // A removed line after added ones starts a new run.
      if (added.length) flush();
      removed.push(cell);
    } else if (inHunk && text.startsWith('+')) {
      added.push(cell);
    } else {
      flush();
      rows.push(inHunk && text.startsWith(' ') ? { kind: 'pair', left: cell, right: cell } : { kind: 'full', cell });
    }
  });
  flush();
  return rows;
}
