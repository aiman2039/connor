import { describe, expect, it } from 'vitest';

import { isMarkdown, markdownToHtml } from './markdown.js';

describe('markdown', () => {
  it('detects markdown files', () => {
    expect(isMarkdown('AGENTS.md')).toBe(true);
    expect(isMarkdown('docs/Guide.MARKDOWN')).toBe(true);
    expect(isMarkdown('src/main.rs')).toBe(false);
  });

  it('renders headings, lists, code and tables', () => {
    const html = markdownToHtml('# Title\n\n- one\n- two\n\n`code`\n\n| a | b |\n|---|---|\n| 1 | 2 |\n');
    expect(html).toContain('<h1>Title</h1>');
    expect(html).toContain('<li>one</li>');
    expect(html).toContain('<code>code</code>');
    expect(html).toContain('<table>');
  });
});
