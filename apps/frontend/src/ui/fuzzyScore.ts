/**
 * Fuzzy score of `text` for `needle` (lowercase); `null` = no match. Every needle char
 * must appear in order. Starts of words, runs, and matches in the last path segment score
 * more; the needle as one piece scores most. Same rules as the backend file search.
 */
export function fuzzyScore(text: string, needle: string): number | null {
  if (!needle) return 0;
  const hay = text.toLowerCase();
  const nameStart = hay.lastIndexOf('/') + 1;
  let score = 0;
  let at = 0;
  let last = -2;
  for (const want of needle) {
    const found = hay.indexOf(want, at);
    if (found < 0) return null;
    score += 1;
    if (last + 1 === found) score += 5;
    if (found === 0 || '/_-. '.includes(hay[found - 1]!)) score += 8;
    if (found >= nameStart) score += 2;
    last = found;
    at = found + 1;
  }
  if (hay.slice(nameStart).includes(needle)) score += 30;
  else if (hay.includes(needle)) score += 15;
  return score;
}
