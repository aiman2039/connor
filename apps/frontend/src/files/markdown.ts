import { marked } from 'marked';

/** True for files the editor shows rendered first. */
export function isMarkdown(path: string): boolean {
  return /\.(md|markdown)$/i.test(path);
}

/** GitHub-flavoured Markdown to HTML. Not sanitized: the caller sanitizes with DOMPurify. */
export function markdownToHtml(text: string): string {
  return marked.parse(text, { gfm: true, async: false }) as string;
}
