import { describe, expect, it } from 'vitest';

import { filterDiffFiles, splitDiff, worktreeAction, worktreeLines } from './diffView.js';

const DIFF = `diff --git a/a/f.txt b/a/f.txt
index ce01362..5ea2ed4 100644
--- a/a/f.txt
+++ b/a/f.txt
@@ -1 +1,2 @@
-hello
+changed
+--- not a marker
diff --git a/b/new.txt b/b/new.txt
new file mode 100644
--- /dev/null
+++ b/b/new.txt
@@ -0,0 +1 @@
+new
diff --git a/c/old.txt b/c/old.txt
deleted file mode 100644
--- a/c/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-old
`;

describe('splitDiff', () => {
  it('splits files with +/- counts and keeps every line', () => {
    const parts = splitDiff(DIFF);
    expect(parts.map((p) => [p.path, p.added, p.removed, p.lines.length])).toEqual([
      ['a/f.txt', 2, 1, 8],
      ['b/new.txt', 1, 0, 6],
      ['c/old.txt', 0, 1, 6],
    ]);
    expect(parts[1].lines[0]).toBe('diff --git a/b/new.txt b/b/new.txt');
  });

  it('is empty for no changes', () => {
    expect(splitDiff('')).toEqual([]);
  });
});

describe('filterDiffFiles', () => {
  const parts = splitDiff(DIFF);
  it('keeps one file or the files of a folder', () => {
    expect(filterDiffFiles(parts, './b/new.txt').map((p) => p.path)).toEqual(['b/new.txt']);
    expect(filterDiffFiles(parts, 'c/').map((p) => p.path)).toEqual(['c/old.txt']);
    expect(filterDiffFiles(parts, 'zzz')).toEqual([]);
    expect(filterDiffFiles(parts, null)).toBe(parts);
  });
});

describe('worktree command', () => {
  it('parses actions', () => {
    expect(worktreeAction([])).toEqual({ action: 'show', force: false });
    expect(worktreeAction(['merge-command'])).toEqual({ action: 'merge-command', force: false });
    expect(worktreeAction(['remove --force'])).toEqual({ action: 'remove', force: true });
    expect(worktreeAction(['remove'])).toEqual({ action: 'remove', force: false });
    expect(worktreeAction(['merge'])).toHaveProperty('error');
  });

  it('describes the worktree', () => {
    const wt = { path: '.connor-state/worktrees/t1', branch: 'connor/t1', base: '0123456789abcdef', exists: true };
    const lines = worktreeLines(wt, 2);
    expect(lines[0]).toContain('from 0123456789.');
    expect(lines[1]).toContain('2 file(s) with uncommitted changes');
    expect(lines[2]).toContain('git merge connor/t1');
    expect(worktreeLines({ ...wt, exists: false }, null)[1]).toContain('removed');
  });
});
