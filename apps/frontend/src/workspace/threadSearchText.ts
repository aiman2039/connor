/** Thread search (`GET /api/agent/threads/search`): the highlight and labels the rail shows. */

/** The query's terms, lowercase, as the server splits them. */
export function searchTerms(query: string): string[] {
  return query.toLowerCase().split(/\s+/).filter(Boolean);
}

/** `text` cut into parts, with `hit` on each run that matches a term (case-insensitive). */
export function highlightParts(text: string, terms: readonly string[]): { text: string; hit: boolean }[] {
  const wanted = terms.filter(Boolean).map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  if (wanted.length === 0 || !text) return text ? [{ text, hit: false }] : [];
  const pattern = new RegExp(`(${wanted.sort((a, b) => b.length - a.length).join('|')})`, 'gi');
  return text
    .split(pattern)
    .filter((part) => part !== '')
    .map((part) => ({ text: part, hit: wanted.some((w) => new RegExp(`^${w}$`, 'i').test(part)) }));
}

/** Who said a matching line, as the transcript names it. */
export function matchKindLabel(kind: string): string {
  switch (kind) {
    case 'user':
      return 'You';
    case 'assistant':
      return 'Agent';
    case 'tool_result':
      return 'Tool';
    case 'reasoning':
      return 'Thinking';
    default:
      return 'Note';
  }
}
