import type { AgentThreadHeader, AgentThreadStatus } from '../api/types.js';
import { byAttention, interruptedWait } from '../agent/agentView.js';

/** The states the Fleet board shows: every thread that is not idle. */
const ON_BOARD: ReadonlySet<AgentThreadStatus> = new Set(['blocked', 'error', 'done', 'working']);

export interface FleetCard {
  thread: AgentThreadHeader;
  /** Delegated sub-agents and spawned threads (#657) of this thread on the board, under their parent. */
  children: AgentThreadHeader[];
}

/** The Fleet board's cards: the threads that need the user or work (not idle, not
 * archived, or a lead's interrupted wait), by attention then newest; a delegated or spawned child sits under its parent when the
 * parent is a card, else it is a card of its own. */
export function fleetCards(threads: readonly AgentThreadHeader[]): FleetCard[] {
  const shown = byAttention(threads.filter((t) => !t.archived && (ON_BOARD.has(t.status ?? 'idle') || interruptedWait(t))));
  const ids = new Set(shown.map((t) => t.id));
  const nested = (t: AgentThreadHeader) => Boolean((t.delegated_by_call ?? t.spawned_by_call) && t.parent && t.parent !== t.id && ids.has(t.parent));
  return shown
    .filter((t) => !nested(t))
    .map((thread) => ({ thread, children: shown.filter((c) => nested(c) && c.parent === thread.id) }));
}

/** The working threads `lead` started (#657): what "Stop children" cancels. */
export function workingChildren(threads: readonly AgentThreadHeader[], lead: string): AgentThreadHeader[] {
  return threads.filter((t) => t.spawned_by_call && t.parent === lead && t.status === 'working' && !t.archived);
}

/** A lead that is not a card on the board (idle, archived or not listed) but has working
 * spawned threads (#657): the board still offers "Stop children" for it. */
export interface OffBoardLead {
  id: string;
  /** The lead's row, when the list has it. */
  lead?: AgentThreadHeader;
  working: number;
}

/** The leads of working spawned threads that have no card of their own, in first-seen order. */
export function offBoardLeads(threads: readonly AgentThreadHeader[], cards: readonly FleetCard[]): OffBoardLead[] {
  const onBoard = new Set(cards.map((c) => c.thread.id));
  const ids: string[] = [];
  for (const t of threads) {
    if (t.parent && !onBoard.has(t.parent) && !ids.includes(t.parent) && workingChildren(threads, t.parent).length > 0) ids.push(t.parent);
  }
  return ids.map((id) => ({ id, lead: threads.find((t) => t.id === id), working: workingChildren(threads, id).length }));
}

/** The card's change line: `3 files changed`, `no changes`, or `no worktree`. */
export function changedLine(thread: Pick<AgentThreadHeader, 'worktree'>, files: number | null | undefined): string {
  if (!thread.worktree) return 'no worktree';
  if (files === undefined || files === null) return 'changes: …';
  if (files === 0) return 'no changes';
  return `${files} file${files === 1 ? '' : 's'} changed`;
}
