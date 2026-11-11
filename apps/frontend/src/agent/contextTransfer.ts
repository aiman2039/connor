/** Context transfer helpers (#728): pins dropped on a thread, the "save lessons" message,
 *  and the context-use table. */

/** Most pinned files per thread (the server's `MAX_PINS`). */
export const MAX_PINS = 8;

/** The pins after dropping `path`: appended once; `null` when it is pinned already or the
 *  list is full (the server refuses more). */
export function withPin(pins: string[], path: string): string[] | null {
  const clean = path.trim();
  if (!clean || pins.includes(clean) || pins.length >= MAX_PINS) return null;
  return [...pins, clean];
}

/** The message "Save lessons" puts in the composer. The agent writes with its normal
 *  tool, so the `.connor.md` write waits for the spec approval (Tightens/Weakens). */
export function lessonsMessage(scope: string): string {
  return `Save what this thread learned into the \`.connor.md\` of the component that holds \`${scope}\`: add short prose bullets under a \`## Lessons\` heading (create it once, above the \`\`\`connor block), only facts a later thread on this scope needs (pitfalls, conventions, where things are). Do not change the \`\`\`connor block. The write needs my approval.`;
}

/** Rows of the context-use table, most used first: `[name, count]`. */
export function countRows(counts: { [key in string]?: number } | undefined): Array<[string, number]> {
  return Object.entries(counts ?? {})
    .map(([k, v]): [string, number] => [k, v ?? 0])
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
}
