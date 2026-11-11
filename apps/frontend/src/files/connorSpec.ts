import type { StreamParser } from '@codemirror/language';

/** Statement keywords of the spec DSL, plus `emits` (flow lines) and `reason` (allow). */
const KEYWORDS = new Set(['component', 'purpose', 'uses', 'never', 'shared', 'icon', 'allow', 'acyclic', 'layer', 'layers', 'tag', 'flow', 'emits', 'reason', 'direct']);

/** True when a fenced code block's info string marks the spec block (```connor). */
export function isConnorFence(info: string): boolean {
  return info.trim().split(/\s+/)[0] === 'connor';
}

/** CodeMirror stream mode for the spec DSL: comments, strings, keywords, codes, `->`. */
export const connorSpec: StreamParser<null> = {
  name: 'connor',
  token(stream) {
    if (stream.eatSpace()) return null;
    if (stream.peek() === '#') {
      stream.skipToEnd();
      return 'comment';
    }
    if (stream.eat('"')) {
      let escaped = false;
      for (let ch = stream.next(); ch != null; ch = stream.next()) {
        if (ch === '"' && !escaped) break;
        escaped = !escaped && ch === '\\';
      }
      return 'string';
    }
    if (stream.match('->')) return 'operator';
    if (stream.match(/^C\d{4}\b/)) return 'number';
    if (stream.match(/^[A-Za-z_][\w-]*/)) return KEYWORDS.has(stream.current()) ? 'keyword' : null;
    stream.next();
    return null;
  },
};
