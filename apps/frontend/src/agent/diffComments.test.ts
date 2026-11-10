import { describe, expect, it } from 'vitest';

import { commentsMessage, findingComments, lineComment, linePlaces } from './diffComments.js';
import { splitDiff } from './diffView.js';

const DIFF = `diff --git a/a/f.txt b/a/f.txt
index ce01362..5ea2ed4 100644
--- a/a/f.txt
+++ b/a/f.txt
@@ -10,3 +10,4 @@ fn main
 keep
-old
+new
+added
 tail
diff --git a/b/g.rs b/b/g.rs
new file mode 100644
--- /dev/null
+++ b/b/g.rs
@@ -0,0 +1,2 @@
+fn g() {}
+fn h() {}
`;

describe('diff line comments', () => {
  const parts = splitDiff(DIFF);

  it('numbers lines from the hunk header on each side', () => {
    const places = linePlaces(parts[0]);
    expect(places[4]).toEqual({ newLine: null, oldLine: null, hunk: 4 });
    expect(places[5]).toEqual({ newLine: 10, oldLine: 10, hunk: 4 });
    expect(places[6]).toEqual({ newLine: null, oldLine: 11, hunk: 4 });
    expect(places[7]).toEqual({ newLine: 11, oldLine: null, hunk: 4 });
    expect(places[9]).toEqual({ newLine: 13, oldLine: 12, hunk: 4 });
    expect(places[0].newLine).toBeNull();
  });

  it('puts three comments on two files into one message with file:line and the quoted hunk', () => {
    const comments = [
      lineComment(parts[1], 5, 'Name this better.', 'c3')!,
      lineComment(parts[0], 7, 'Why the change?', 'c1')!,
      lineComment(parts[0], 6, 'Keep this line.', 'c2')!,
      { ...lineComment(parts[0], 8, '   ', 'c4')! },
    ];
    expect(lineComment(parts[0], 2, 'x', 'no')).toBeNull();
    const text = commentsMessage(parts, comments);
    expect(text.split('\n')[0]).toBe('Review comments on your diff: 3 comment(s) in 2 file(s). Address each one.');
    expect(text).toContain('1. a/f.txt:11 (removed line)\n```diff\n@@ -10,3 +10,4 @@ fn main\n keep\n-old\n```\nKeep this line.');
    expect(text).toContain('2. a/f.txt:11\n```diff\n@@ -10,3 +10,4 @@ fn main\n keep\n-old\n+new\n```\nWhy the change?');
    expect(text).toContain('3. b/g.rs:1\n```diff\n@@ -0,0 +1,2 @@\n+fn g() {}\n```\nName this better.');
    expect(commentsMessage(parts, [])).toBe('');
  });

  it('turns review findings into comments on the line, or on the file when the diff does not show it', () => {
    const found = findingComments(
      parts,
      [
        { file: 'a/f.txt', line: 12, severity: 'high', title: 'Bug', detail: 'added is wrong', suggestion: 'drop it' },
        { file: 'a/f.txt', line: 99, severity: 'low', title: 'Far', detail: '', suggestion: null },
      ],
      'r',
    );
    expect(found[0]).toMatchObject({ file: 'a/f.txt', index: 8, line: 12, source: 'review', severity: 'high', body: 'Bug\nadded is wrong\nFix: drop it' });
    expect(found[1]).toMatchObject({ index: -1, line: 99 });
    const text = commentsMessage(parts, found);
    expect(text).toContain('2. a/f.txt:12 [review, high]\n```diff');
    expect(text).toContain('1. a/f.txt:99 [review, low]\nFar');
  });
});
