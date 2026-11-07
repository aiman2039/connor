// The agent composer's extras: input history (↑ ↓, Ctrl+R) and the message queued during
// a run. Pure helpers; AgentPanel holds the state. Same rules as `connor tui`
// (apps/cli/src/tui/history.rs, queue.rs).

/** localStorage key: this browser's sent messages and commands. */
export const HISTORY_KEY = 'connor.inputHistory';
/** Entries kept in this browser. */
export const HISTORY_CAP = 200;

export interface HistoryEntry {
  /** The thread it was sent to. */
  thread: string | null;
  text: string;
}

/** Adds an entry unless it repeats the thread's last one; keeps the newest `cap`. */
export function pushHistory(list: HistoryEntry[], thread: string | null, text: string, cap = HISTORY_CAP): HistoryEntry[] {
  if (!text.trim()) return list;
  const last = [...list].reverse().find((e) => e.thread === thread);
  if (last?.text === text) return list;
  const next = [...list, { thread, text }];
  return next.length > cap ? next.slice(next.length - cap) : next;
}

/** The thread's entries, newest first, without repeats next to each other. */
export function threadHistory(list: HistoryEntry[], thread: string | null): string[] {
  const texts: string[] = [];
  for (let i = list.length - 1; i >= 0; i--) {
    const entry = list[i]!;
    if (thread !== null && entry.thread !== thread) continue;
    if (texts[texts.length - 1] !== entry.text) texts.push(entry.text);
  }
  return texts;
}

/**
 * Ctrl+R matches over every thread: entries that contain `query` (any case), each text
 * once. Entries that start with the query come first; newest first within each rank.
 */
export function searchHistory(list: HistoryEntry[], query: string): string[] {
  const needle = query.toLowerCase();
  const seen = new Set<string>();
  const prefix: string[] = [];
  const inside: string[] = [];
  for (let i = list.length - 1; i >= 0; i--) {
    const text = list[i]!.text;
    if (seen.has(text)) continue;
    seen.add(text);
    const hay = text.toLowerCase();
    if (hay.startsWith(needle)) prefix.push(text);
    else if (hay.includes(needle)) inside.push(text);
  }
  return [...prefix, ...inside];
}

/** Reads the history; bad or blocked storage gives an empty one. */
export function loadHistory(storage: Pick<Storage, 'getItem'> | null = safeStorage()): HistoryEntry[] {
  try {
    const parsed: unknown = JSON.parse(storage?.getItem(HISTORY_KEY) ?? '[]');
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((e): e is HistoryEntry => !!e && typeof e === 'object' && typeof (e as HistoryEntry).text === 'string')
      .map((e) => ({ thread: typeof e.thread === 'string' ? e.thread : null, text: e.text }))
      .slice(-HISTORY_CAP);
  } catch {
    return [];
  }
}

export function saveHistory(list: HistoryEntry[], storage: Pick<Storage, 'setItem'> | null = safeStorage()) {
  try {
    storage?.setItem(HISTORY_KEY, JSON.stringify(list));
  } catch {
    // Private mode or full storage: the history is just not kept.
  }
}

function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/** ↑ ↓ browsing: the entry shown (0 = newest) and the draft to go back to. */
export interface Recall {
  pos: number;
  draft: string;
  shown: string;
}

/** ↑ / ↓ recall history only in an empty or one-line input, or while browsing. */
export function canRecall(input: string, recall: Recall | null): boolean {
  return !input.includes('\n') || recall?.shown === input;
}

/** ↑: the next older entry, or null when there is none. */
export function recallOlder(texts: string[], recall: Recall | null, input: string): Recall | null {
  const browsing = recall !== null && recall.shown === input;
  const pos = browsing ? recall.pos + 1 : 0;
  const text = texts[pos];
  if (text === undefined) return null;
  return { pos, draft: browsing ? recall.draft : input, shown: text };
}

/**
 * ↓: the next newer entry, or the draft past the newest (`recall` null: browsing ends);
 * null when not browsing.
 */
export function recallNewer(texts: string[], recall: Recall | null, input: string): { recall: Recall | null; text: string } | null {
  if (!recall || recall.shown !== input) return null;
  const pos = recall.pos - 1;
  const text = pos >= 0 ? texts[pos] : undefined;
  if (text === undefined) return { recall: null, text: recall.draft };
  return { recall: { pos, draft: recall.draft, shown: text }, text };
}

/** The message sent during a run; at most one (a second one is added to it). */
export interface QueuedMessage {
  thread: string;
  text: string;
  /** Messages joined into `text`. */
  count: number;
}

/** Queues `text` for `thread`; added after a queued message of the same thread. */
export function queuePush(queued: QueuedMessage | null, thread: string, text: string): QueuedMessage {
  if (queued && queued.thread === thread) return { thread, text: `${queued.text}\n\n${text}`, count: queued.count + 1 };
  return { thread, text, count: 1 };
}

/** How a run ended: `ended` (done or step limit), `paused` (permission), `stopped` (error). */
export type RunOutcome = 'ended' | 'paused' | 'stopped';

export type QueueStep =
  | { kind: 'wait' }
  | { kind: 'send'; thread: string; text: string }
  | { kind: 'restore'; text: string };

/** After a run: send the queued message, keep it (paused), or put it back in the input. */
export function queueAfterRun(queued: QueuedMessage | null, outcome: RunOutcome): QueueStep {
  if (!queued || outcome === 'paused') return { kind: 'wait' };
  if (outcome === 'ended') return { kind: 'send', thread: queued.thread, text: queued.text };
  return { kind: 'restore', text: queued.text };
}

/** The run's end for the queue. */
export function runOutcome(response: { end: string; thread: { pending?: unknown } } | null): RunOutcome {
  if (!response) return 'stopped';
  if (response.thread.pending || response.end === 'paused') return 'paused';
  return response.end === 'done' || response.end === 'step_limit' ? 'ended' : 'stopped';
}
