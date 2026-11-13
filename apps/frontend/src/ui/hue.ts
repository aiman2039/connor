/** Component colors: one hue per component, used on its chart card, its threads and its
 * scope labels, so a thread visibly belongs to its card. Hues follow the sorted folder list,
 * so they are distinct (up to the palette size) and stay the same while the components do. */
export const HUES = ['#4fd1c5', '#a78bfa', '#f2a65a', '#6cb6ff', '#f47fa8', '#7fd27a', '#e8c25a', '#ff9f7a', '#5ec8e8', '#c792ea'] as const;

/** Folder → hue for every component folder (the repo root `.` gets none). */
export function componentHues(folders: readonly string[]): Map<string, string> {
  const sorted = [...new Set(folders)].filter((f) => f && f !== '.').sort();
  return new Map(sorted.map((f, i) => [f, HUES[i % HUES.length]]));
}

/** The hue of the deepest component that holds `path` (a thread scope, a file); null when
 * no component holds it (the repo root). */
export function hueOf(path: string, hues: ReadonlyMap<string, string>): string | null {
  const p = path.replace(/^\.\/?/, '').replace(/\/$/, '');
  let best: string | null = null;
  for (const folder of hues.keys()) {
    if ((p === folder || p.startsWith(`${folder}/`)) && (!best || folder.length > best.length)) best = folder;
  }
  return best ? (hues.get(best) ?? null) : null;
}
