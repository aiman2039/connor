import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { FileLines } from './AgentDiffView.js';
import { lineComment } from './diffComments.js';
import { splitDiff, type DiffMode } from './diffView.js';

const noop = () => undefined;
const part = splitDiff(`diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,3 +1,3 @@
 keep
-old
+new
 tail
`)[0];

const render = (mode: DiffMode, editing: { index: number; text: string } | null = null) => {
  const comment = lineComment(part, 6, 'Why rename it?', 'c1');
  return renderToStaticMarkup(
    <FileLines part={part} mode={mode} comments={comment ? [comment] : []} editing={editing} onStart={noop} onEdit={noop} onSave={noop} onCancel={noop} onDiscard={noop} />,
  );
};

describe('the /diff view layouts', () => {
  it('shows old and new lines side by side in split mode, each with its own line number', () => {
    const html = render('split');
    expect(html.match(/class="diff-split-row"/g)).toHaveLength(3);
    expect(html).toContain('aria-label="Comment on x line 2 (removed)"');
    expect(html).toContain('aria-label="Comment on x line 2"');
    expect(html.indexOf('-old')).toBeLessThan(html.indexOf('+new'));
  });

  it('keeps one column in unified mode', () => {
    expect(render('unified')).not.toContain('diff-split-row');
  });

  it('shows line comments and the comment box in both modes', () => {
    for (const mode of ['unified', 'split'] as const) {
      const html = render(mode, { index: 5, text: 'draft' });
      expect(html).toContain('Why rename it?');
      expect(html).toContain('aria-label="Line comment"');
      // The comment sits under its line: after `+new`, before ` tail`.
      expect(html.indexOf('Why rename it?')).toBeGreaterThan(html.indexOf('+new'));
      expect(html.indexOf('Why rename it?')).toBeLessThan(html.indexOf(' tail'));
    }
  });
});
