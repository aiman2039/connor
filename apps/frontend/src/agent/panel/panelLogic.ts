import { modelKey } from '../../api/agentModels.js';
import { dollars } from '../../api/cost.js';
import type { AgentModelChoice, AgentModels, AgentThreadHeader, ImageBody, PlanProposal } from '../../api/types.js';
import { planParallel } from './planEdit.js';

/** The fork dialog's values. */
export interface ForkDraft {
  /** Transcript `fork_at`; undefined = after the last finished turn. */
  keep?: number;
  goal: string;
  scope: string;
  mode: 'full' | 'summary';
  /** `provider|model` (see `modelKey`). */
  model: string;
}

/** The new-thread dialog's values. */
export interface NewDraft {
  scope: string;
  goal: string;
  /** `provider|model`. */
  model: string;
  /** A lead thread (#657): it may start and follow threads in `connor serve`. */
  orchestrate?: boolean;
  /** The dialog's title; "Context for this component" opens it to show the context first (#728). */
  title?: string;
}

/** "Agent with this selection": start a new thread or continue one. */
export interface SelectionDraft {
  scope: string;
  goal: string;
  context: string;
  where: 'new' | 'continue';
  target: string;
  /** `provider|model` for a new thread. */
  model: string;
}

/** The `message` body of `POST …/start` (no empty image list). */
export function messageBody(text: string, images: ImageBody[]) {
  return images.length ? { text, images } : { text };
}

/** The model Select's value for a choice, or '' when there is none. */
export const keyOf = (choice: AgentModelChoice | null) => (choice ? modelKey(choice) : '');

/** A dialog's model in one line (the Task tab): `Claude Code · opus` for a CLI instance,
 * `provider · model` for an API account, `Default model` when none is picked. */
export function dialogModelLabel(key: string, models: Pick<AgentModels, 'instances'> | null): string {
  const [id = '', model = ''] = key.split('|');
  if (!id) return 'Default model';
  const cli = id.startsWith('cli:') ? models?.instances?.find((i) => `cli:${i.id}` === id) : undefined;
  const provider = cli?.displayName ?? id;
  return model ? `${provider} · ${model}` : provider;
}

/** The thread that delegated the open thread (it shares that thread's worktree), or null. */
export function delegatedParent(threads: AgentThreadHeader[], thread: { id: string; parent: string | null }): string | null {
  return threads.find((t) => t.id === thread.id)?.delegated_by_call ? thread.parent : null;
}

/** `/clear`: the first transcript entry the view shows (the history is kept). */
export function shownFromIndex(thread: { id: string; transcript: unknown[] } | null, clearedAt: { id: string; at: number } | null): number {
  return thread && clearedAt?.id === thread.id ? Math.min(clearedAt.at, thread.transcript.length) : 0;
}

/** A one-line `/command` or `!command` (Enter runs it; `//` and `!!` send text). */
export function isCommandLine(input: string): boolean {
  return /^\s*(\/(?!\/)|!(?!!))/.test(input) && !input.includes('\n');
}

/** The composer's placeholder text. */
export function composerPlaceholder(pending: boolean | 'question', running: boolean): string {
  if (pending === 'question') return 'Answer the question above first';
  return pending ? 'Answer the permission request first' : running ? 'The agent is working… (⌘↵ queues a message)' : 'Ask the agent… (/ for commands, ! to run a command)';
}

/** Header of the plan above the composer: `Plan: fix the limiter · 4 steps · waiting for approval`. */
export function planHeader(proposal: Pick<PlanProposal, 'title' | 'steps'>, waiting: boolean): string {
  const steps = `${proposal.steps.length} step${proposal.steps.length === 1 ? '' : 's'}`;
  return `Plan: ${proposal.title} · ${steps}${waiting ? ' · waiting for approval' : ''}`;
}

/** The message that starts the work after the user approved the plan. */
export const PLAN_APPROVED_MESSAGE = 'The plan is approved. Carry it out step by step, keep the todo list up to date, and verify as the plan says.';

/** The message approving `plan` sends (after the plan note, when the user changed it). */
export function approvalMessage(plan: PlanProposal | null | undefined): string {
  return PLAN_APPROVED_MESSAGE + (planParallel(plan) ? PLAN_PARALLEL_NOTE : '');
}

/** Added to the approval when some steps do not wait on each other. */
export const PLAN_PARALLEL_NOTE = ' Steps that do not wait on each other may run in parallel: hand each independent branch to a `delegate` child when it fits one component, else do them in order.';

/** True when a failed request says no model can run: a 503 `model unavailable` (no API key). */
export function noModelError(error: unknown): boolean {
  const text = String(error instanceof Error ? error.message : error);
  return /\b503\b/.test(text) && /model unavailable|API_KEY|no key/i.test(text);
}

/** The goal of the thread the panel makes at the repo root the first time. */
export const MAIN_GOAL = 'Main';

/** The main thread a browser with no stored one opens instead of making a new one: the
 * newest thread at the repo root with the goal `Main` that is not archived and is no
 * child of another thread. `null` = there is none, so one is made. */
export function reusableMain(threads: readonly Pick<AgentThreadHeader, 'id' | 'goal' | 'scope' | 'parent' | 'archived' | 'last_ms'>[]): string | null {
  const mains = threads.filter((t) => t.goal === MAIN_GOAL && (t.scope ?? '.') === '.' && !t.parent && !t.archived);
  mains.sort((a, b) => (b.last_ms ?? 0) - (a.last_ms ?? 0));
  return mains[0]?.id ?? null;
}


/** One suggested next step after a reply (Simple mode): show the change, or a message to send. */
export interface NextStep {
  id: 'changes' | 'tests' | 'explain';
  label: string;
  /** Put in the composer; none for a step that opens a view. */
  text: string | null;
}

/** Up to three next steps once the agent has replied and waits: only when the last line is
 *  its reply, nothing runs and nothing waits for an answer. "Show me the change" needs a
 *  worktree that exists. */
export function nextSteps(thread: { transcript: { kind: string }[]; pending?: unknown; worktree?: { exists: boolean } | null }, running: boolean): NextStep[] {
  if (running || thread.pending || thread.transcript.at(-1)?.kind !== 'assistant') return [];
  return [
    // A reply with no tool call changed nothing: no "Show me the change".
    ...(thread.worktree?.exists && thread.transcript.some((e) => e.kind === 'tool_call') ? [{ id: 'changes' as const, label: 'Show me the change', text: null }] : []),
    { id: 'tests', label: 'Run the tests', text: 'Run the tests and tell me in plain words if anything fails.' },
    { id: 'explain', label: 'Explain what you did', text: 'Explain in plain words what you changed and why.' },
  ];
}

/** Who did the work, under the last reply: the model and what the task cost so far. */
export function workLine(model: string, cost: { microUsd?: number | null; tokensReported?: boolean } | undefined): string {
  const name = model.split('/').pop() || model;
  if (!cost || !cost.tokensReported) return `${name} · included in your plan`;
  return cost.microUsd != null ? `${name} · ${dollars(cost.microUsd).replace('~', 'about ')} so far` : name;
}
