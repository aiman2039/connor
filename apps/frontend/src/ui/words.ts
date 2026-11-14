import type { UiMode } from './uiMode.js';

/** One term as Expert names it (the code and the docs) and as Simple says it. */
const WORDS = {
  thread: ['Thread', 'Task'],
  threads: ['Threads', 'Tasks'],
  newThread: ['New thread', 'New task'],
  chart: ['Chart', 'Map'],
  fleet: ['Fleet', 'All tasks'],
  plan: ['Plan', 'Plan'],
  lens: ['Lens', 'Show'],
  needsOk: ['Needs OK', 'Needs your review'],
  approved: ['Approved', 'Reviewed'],
  noSpec: ['No spec', 'Not described yet'],
  planOnly: ['Plan only', 'Ask before changing files'],
  gateOff: ['Gate off', "Connor can't run tests here yet"],
  noModel: ['No model', 'Connect an AI'],
  actions: ['Actions', 'More'],
  diff: ['Diff', 'See changes'],
  apply: ['Apply', 'Keep changes'],
  merge: ['Merge', 'Keep changes'],
  pullRequest: ['Pull request', 'Send for review'],
  compact: ['Compact history', 'Tidy up memory'],
  rewind: ['Rewind', 'Go back to an earlier point'],
  scope: ['Scope', 'Where to work'],
  repoRoot: ['repo root', 'whole project'],
  worktree: ['Worktree', 'Safe copy'],
  inspector: ['Inspector', 'Details'],
} as const satisfies Record<string, readonly [string, string]>;

export type WordKey = keyof typeof WORDS;

/** The word for `key` in `mode`. */
export function word(key: WordKey, mode: UiMode): string {
  const [expert, simple] = WORDS[key];
  return mode === 'simple' ? simple : expert;
}

/** Every term, for the Settings glossary. */
export function glossary(): { key: WordKey; expert: string; simple: string }[] {
  return (Object.keys(WORDS) as WordKey[]).map((key) => ({ key, expert: WORDS[key][0], simple: WORDS[key][1] })).filter((w) => w.expert !== w.simple);
}
