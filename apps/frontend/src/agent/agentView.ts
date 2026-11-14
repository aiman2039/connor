import { usageShort } from '../api/cost.js';
import { compactedNote, prunedNote } from '../commands/historyCommands.js';
import type { AgentEvent, AgentRunResponse, AgentThreadHeader, AgentThreadStatus, Approval, ChangeRequest, ChildProgress, FlowNode, PromptPreview, PromptWrapFields, RateLimit, TranscriptEntry } from '../api/types.js';

/** Scope folder for an agent thread opened on a node: folders scope to themselves, files to their folder. */
export function scopeForNode(node: Pick<FlowNode, 'kind' | 'folder'>): string {
  if (node.kind !== 'file') return node.folder || '.';
  const cut = node.folder.lastIndexOf('/');
  return cut > 0 ? node.folder.slice(0, cut) : '.';
}

/** One-line text for a permission request. */
export function describeApproval(approval: Approval): string {
  if (approval.kind === 'write') return `Write ${approval.path}: ${approval.reason}`;
  if (approval.kind === 'turn_gate')
    return `The turn-end gate holds this turn. Allow overrides it; deny sends the model back.\n${approval.reason}`;
  if (approval.kind === 'unsandboxed')
    return `The sandbox blocked a write by \`${approval.argv.join(' ')}\`. Run it without the sandbox?\n${approval.output}`;
  if (approval.kind === 'mcp')
    return `Call MCP tool \`${approval.tool}\` of server \`${approval.server}\` with ${clip(JSON.stringify(approval.input ?? {}), 400)}`;
  if (approval.kind === 'question') return `The agent asks: ${approval.question}`;
  return `Run \`${approval.argv.join(' ')}\` (not on the verify allowlist)`;
}

/** A permission request in plain words (Simple mode): what the agent wants, the command or
 *  file it is about, what allowing does, and the labels of the three answers. */
export function describeApprovalPlain(approval: Approval): { title: string; subject: string; effect: string; allow: string; always: string | null; deny: string } {
  switch (approval.kind) {
    case 'write':
      return { title: 'The agent wants to change a file outside its area', subject: approval.path, effect: approval.reason, allow: 'Allow once', always: 'Let it work there too', deny: "Don't change it" };
    case 'turn_gate':
      return { title: "The agent wants to finish, but the project's checks did not pass", subject: '', effect: approval.reason, allow: 'Finish anyway', always: null, deny: 'Let it fix them' };
    case 'unsandboxed':
      return {
        title: 'The agent wants to run a command outside the safety box',
        subject: approval.argv.join(' '),
        effect: 'The command tried to change files Connor protects. Allow only if you expected that.',
        allow: 'Allow once',
        always: 'Always allow this',
        deny: "Don't run",
      };
    case 'question':
      return { title: approval.question, subject: '', effect: 'The agent waits for your pick.', allow: 'Send answer', always: null, deny: 'Let the agent decide' };
    case 'mcp':
      return { title: `The agent wants to use ${approval.tool} (${approval.server})`, subject: clip(JSON.stringify(approval.input ?? {}), 200), effect: 'A tool from a connected service.', allow: 'Allow once', always: 'Always allow this tool', deny: "Don't use it" };
    default: {
      const line = approval.argv.join(' ');
      const checks = /\b(test|tests|vitest|jest|nextest|pytest|tsc|lint|eslint|clippy|check)\b/.test(line);
      return {
        title: checks ? 'The agent wants to run the tests' : 'The agent wants to run a command',
        subject: line,
        effect: checks ? "Checks the agent's change. Reads the project; changes nothing you keep." : 'It is not on the list of commands Connor runs without asking.',
        allow: 'Allow once',
        always: 'Always allow it in this task',
        deny: "Don't run",
      };
    }
  }
}

/** What "Allow always" does for this request. */
export function alwaysLabel(approval: Approval): string {
  if (approval.kind === 'write') return 'Widen scope';
  if (approval.kind === 'turn_gate') return 'Override';
  if (approval.kind === 'unsandboxed') return 'Always run unsandboxed';
  if (approval.kind === 'mcp') return 'Always allow this MCP tool';
  if (approval.kind === 'question') return 'Answer';
  return 'Allow in this thread';
}

/** Compact text for a tool call: `read_file {"path":"a.rs"}`, capped. */
export function describeToolCall(entry: Extract<TranscriptEntry, { kind: 'tool_call' }>, max = 160): string {
  return clip(`${entry.name} ${JSON.stringify(entry.input)}`, max);
}

export function clip(text: string, max: number): string {
  const flat = text.trim();
  return flat.length <= max ? flat : `${flat.slice(0, max)}…`;
}

/** The line a run event shows as; null = not a notice line (or malformed). The server logs
 * these events in the thread, so the transcript shows them live and after a reopen. */
export function eventNote(event: AgentEvent): string | null {
  if (event.type === 'notice') return typeof event.text === 'string' ? event.text : null;
  if (event.type === 'compacted') return compactedNote(event);
  if (event.type === 'pruned') return prunedNote(event);
  if (event.type === 'scope_changed') return typeof event.scope === 'string' ? `Scope widened to ${event.scope}` : null;
  if (event.type === 'hook' && typeof event.event === 'string' && typeof event.outcome === 'string')
    return `Hook ${event.event} (${String(event.command)}) ${event.outcome}${event.text ? `: ${String(event.text)}` : ''}`;
  if (event.type === 'check' && event.run && typeof event.run === 'object') {
    const run = event.run as { component: string; command: string; ok: boolean; output: string };
    return run.ok
      ? `Check passed: ${run.command} (${run.component})`
      : `Check failed: ${run.command} (${run.component}); the model sees it next turn: ${clip(run.output, 400)}`;
  }
  if (event.type === 'step_limit') return 'Stopped at the step limit. Send a message to continue.';
  if (event.type === 'delegated' && typeof event.component === 'string')
    return `Delegated to ${event.component} (thread ${String(event.child_thread)}): ${String(event.status)}`;
  if (event.type === 'done') {
    if (event.stop === 'max_tokens') return 'Stopped: the output token limit was reached.';
    const stop = event.stop as { refusal?: unknown } | null;
    if (stop && typeof stop === 'object' && typeof stop.refusal === 'string') return `Declined: ${stop.refusal}`;
  }
  return null;
}

/** `not attached: x (a folder)` for the `@path` skips the thread keeps no note of (the
 * transcript shows binary and too large files); null when there are none. */
export function unloggedSkips(skipped: readonly { path: string; reason: string }[]): string | null {
  const shown = skipped.filter((s) => s.reason !== 'binary' && s.reason !== 'too large');
  return shown.length ? `not attached: ${shown.map((s) => `${s.path} (${s.reason})`).join(', ')}` : null;
}

/** Lines worth showing from a run besides the transcript: the context receipt and a
 * blocked prompt. Notice events (see `eventNote`) are in the transcript. */
/** The reply of the model call in progress, as it streams (`message_delta`,
 * `reasoning_delta`). `settled`: the call ended, so the saved transcript has (or will
 * soon have) this text; the next piece starts a new reply. */
export interface LiveReply {
  text: string;
  reasoning: string;
  settled: boolean;
}

export const NO_LIVE_REPLY: LiveReply = { text: '', reasoning: '', settled: false };

/** The live reasoning shows at most this many characters (its end). */
const LIVE_REASONING_CHARS = 600;

/** True for the pieces of a model call that streams: shown live, never kept. */
export function isStreamPiece(event: AgentEvent): boolean {
  return event.type === 'message_delta' || event.type === 'reasoning_delta' || event.type === 'stream_reset';
}

/** The live reply after `event`. */
export function liveReplyStep(live: LiveReply, event: AgentEvent): LiveReply {
  const piece = 'text' in event && typeof event.text === 'string' ? event.text : '';
  const base = live.settled ? NO_LIVE_REPLY : live;
  switch (event.type) {
    case 'message_delta':
      return { ...base, text: base.text + piece };
    case 'reasoning_delta':
      return { ...base, reasoning: base.reasoning + piece };
    case 'stream_reset':
      return NO_LIVE_REPLY;
    // The full reply, a tool call or the end of the model call (a phase change).
    case 'message':
    case 'tool_call':
    case 'phase':
      return live.text || live.reasoning ? { ...live, settled: true } : live;
    default:
      return live;
  }
}

/** The live reply once the view shows a transcript read after the call ended. */
export function liveReplySaved(live: LiveReply): LiveReply {
  return live.settled ? NO_LIVE_REPLY : live;
}

/** The end of the live reasoning, cut at a line start when there is one. */
export function liveReasoningTail(reasoning: string): string {
  const text = reasoning.trim();
  if (text.length <= LIVE_REASONING_CHARS) return text;
  const tail = text.slice(-LIVE_REASONING_CHARS);
  const line = tail.indexOf('\n');
  return `…${line >= 0 && line < tail.length - 1 ? tail.slice(line + 1) : tail}`;
}

export function runNotes(response: Pick<AgentRunResponse, 'end' | 'events'>): string[] {
  const notes: string[] = [];
  for (const event of response.events as AgentEvent[]) {
    if (event.type === 'context' && Array.isArray(event.items) && typeof event.total_tokens === 'number') {
      const items = event.items as { source: string; tokens: number }[];
      notes.push(`Context ~${event.total_tokens} tokens: ${items.map((i) => `${i.source} ${i.tokens}`).join(', ')}`);
    }
  }
  if (response.end === 'blocked') notes.push('A prompt hook blocked this message; nothing was sent.');
  return notes;
}

/** Readable name for a thread: its title (`/rename`), else its goal, else its first user
 * message (the list `preview`, or the transcript), clipped; else "Empty thread". Never the id. */
export function threadTitle(
  thread: { id?: string; title?: string | null; goal?: string | null; preview?: string | null; transcript?: TranscriptEntry[] },
  max = 60,
): string {
  const title = thread.title?.trim();
  if (title) return clip(title, max);
  const goal = thread.goal?.trim();
  if (goal) return clip(goal, max);
  const preview = thread.preview?.trim();
  if (preview) return clip(preview, max);
  for (const entry of thread.transcript ?? []) {
    if (entry.kind === 'user' && entry.text.trim() && !/^\[(hook|check|context)\]/.test(entry.text.trim()))
      return clip(entry.text.replace(/\s+/g, ' '), max);
  }
  return 'Empty thread';
}

/** How long ago `thenMs` was: `just now`, `5m ago`, `3h ago`, `2d ago`, `4mo ago`, `1y ago`. */
export function timeAgo(nowMs: number, thenMs: number): string {
  const minutes = Math.floor(Math.max(0, nowMs - thenMs) / 60_000);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (minutes === 0) return 'just now';
  if (hours === 0) return `${minutes}m ago`;
  if (days === 0) return `${hours}h ago`;
  if (days < 30) return `${days}d ago`;
  if (days < 365) return `${Math.floor(days / 30)}mo ago`;
  return `${Math.floor(days / 365)}y ago`;
}

/** Last activity of a listed thread (older backends: its creation time). */
export function lastActive(thread: Pick<AgentThreadHeader, 'created_ms' | 'last_ms'>): number {
  return thread.last_ms ?? thread.created_ms;
}

/** What a thread is called in pickers: `Main · you` for the main thread, `Main (earlier)`
 * for an older one (its goal is still `Main`), else {@link threadTitle}. */
export function threadName(thread: Parameters<typeof threadTitle>[0], mainId: string | null): string {
  if (thread.id !== undefined && thread.id === mainId) return 'Main · you';
  const title = threadTitle(thread);
  return title === 'Main' && !thread.title?.trim() ? 'Main (earlier)' : title;
}

/** A thread picker row: the readable name, and a muted part with the age, the scope when it
 * is not `scope` (the open thread's), delegated / archived marks, and the tokens with the
 * estimated cost (none for a CLI instance). */
export function threadLabel(
  thread: AgentThreadHeader & { transcript?: TranscriptEntry[] },
  context: { nowMs: number; scope: string | null; mainId: string | null },
): { label: string; detail: string } {
  const label = threadName(thread, context.mainId);
  const parts = [timeAgo(context.nowMs, lastActive(thread))];
  if (thread.stalled_secs !== undefined) parts.unshift(stalledText(thread.stalled_secs));
  if (interruptedWait(thread)) parts.unshift('interrupted wait');
  if (thread.status && thread.status !== 'idle') parts.unshift(thread.status);
  if (thread.scope && context.scope !== null && thread.scope !== context.scope) parts.push(thread.scope);
  if (thread.delegated_by_call) parts.push('delegated');
  if (thread.archived) parts.push('archived');
  const usage = usageShort(thread.usage, thread.cost);
  if (usage) parts.push(usage);
  return { label, detail: parts.join(' · ') };
}

/** Chip text for the composer: which prompt wraps apply, or null when none do. */
export function wrapChip(preview: Pick<PromptPreview, 'wraps'> | null): string | null {
  if (!preview) return null;
  const has = (k: keyof PromptWrapFields) => preview.wraps.some((w) => (w.prompt[k] ?? '').trim() !== '');
  const parts = [
    (has('userPrefix') || has('systemPrefix')) && 'prefix',
    (has('userSuffix') || has('systemSuffix')) && 'suffix',
  ].filter(Boolean);
  return parts.length === 0 ? null : `${parts.join(' + ')} active`;
}

/** Tokens the rules (AGENTS.md, rule toggles, wraps) add to every model call. */
export function ruleTokens(preview: Pick<PromptPreview, 'items'>): number {
  return preview.items.filter((i) => i.rule && !i.off).reduce((sum, i) => sum + i.tokens, 0);
}

/** True when the user may turn the part off for a thread (#728): rules and pack sections
 * (the server's `PromptParts::toggleable`). */
export function toggleable(item: Pick<PromptPreview['items'][number], 'rule' | 'pack'>): boolean {
  return item.rule || item.pack;
}

/** The `off` list after turning `source` on or off. */
export function togglePart(off: readonly string[], source: string): string[] {
  return off.includes(source) ? off.filter((s) => s !== source) : [...off, source];
}

/** Tokens of the scope context pack (#724) in the system prompt. */
export function packTokens(preview: Pick<PromptPreview, 'items'>): number {
  return preview.items.filter((i) => i.pack && !i.off).reduce((sum, i) => sum + i.tokens, 0);
}

/** The rules budget of the server (`RULES_BUDGET_TOKENS` in `agent/runner.rs`): rules above
 * it get a warning, since they are re-sent on every model call. */
export const RULES_BUDGET_TOKENS = 32_000;

/** The composer's prompt warning: a prefix or suffix wraps the prompt, or the rules are over
 * budget. Its `tab` is the context view that shows why; null when all is plain. */
export function promptWarning(preview: Pick<PromptPreview, 'items' | 'wraps'> | null): { tab: 'wraps' | 'rules'; label: string; title: string } | null {
  if (!preview) return null;
  const rules = ruleTokens(preview);
  if (rules > RULES_BUDGET_TOKENS) {
    return { tab: 'rules', label: `rules ~${Math.round(rules / 1000)}k`, title: `Rules use about ${rules} tokens, over the budget of ${RULES_BUDGET_TOKENS}; they are re-sent on every call` };
  }
  const wraps = wrapChip(preview);
  return wraps ? { tab: 'wraps', label: wraps, title: 'A .connor.jsonc puts text around the system prompt or your messages' } : null;
}

/** Place in thread lists: blocked first, idle last (same order as the server's
 * `ThreadRunStatus::rank`). */
const ATTENTION_RANK: Record<AgentThreadStatus, number> = { blocked: 0, error: 1, done: 2, working: 3, idle: 4 };

/** Each thread's best rank over itself and the threads below it, so a root comes first
 * when anything under it waits for the user. */
function subtreeRanks(threads: readonly AgentThreadHeader[]): Map<string, number> {
  const byId = new Map(threads.map((t) => [t.id, t]));
  const ranks = new Map(threads.map((t) => [t.id, ATTENTION_RANK[t.status ?? 'idle']]));
  for (const t of threads) {
    const rank = ATTENTION_RANK[t.status ?? 'idle'];
    const visited = new Set([t.id]);
    let parent = t.parent ? byId.get(t.parent) : undefined;
    while (parent && !visited.has(parent.id)) {
      visited.add(parent.id);
      ranks.set(parent.id, Math.min(ranks.get(parent.id) ?? rank, rank));
      parent = parent.parent ? byId.get(parent.parent) : undefined;
    }
  }
  return ranks;
}

/** A lead whose `wait_threads` a server restart interrupted (#657) and no run follows now. */
export function interruptedWait(thread: Pick<AgentThreadHeader, 'status' | 'interrupted_wait'>): boolean {
  return !!thread.interrupted_wait && thread.status !== 'working';
}

/** `blocked · ` and the like before a list row's details; empty for an idle thread. A
 * stalled run says how long it has been quiet; a rate-limited thread says when the limit
 * resets, in local time. A lead's interrupted wait says so (#657). */
export function statusPrefix(thread: Pick<AgentThreadHeader, 'status' | 'rate_limit' | 'stalled_secs' | 'interrupted_wait'>): string {
  const status = (thread.status && thread.status !== 'idle' ? `${thread.status} · ` : '') + (interruptedWait(thread) ? 'interrupted wait · ' : '');
  const stalled = thread.stalled_secs === undefined ? '' : `${stalledText(thread.stalled_secs)} · `;
  return status + stalled + rateLimitText(thread.rate_limit);
}

/** `stalled 3 min`: a working run that has sent no event for that long. */
export function stalledText(secs: number): string {
  return secs < 60 ? `stalled ${secs} s` : `stalled ${Math.ceil(secs / 60)} min`;
}

/** `rate limit, resets 14:05 · `; empty without a limit. */
export function rateLimitText(limit: RateLimit | undefined): string {
  if (!limit) return '';
  if (limit.reset_ms === undefined) return 'rate limit · ';
  const at = new Date(limit.reset_ms);
  const sameDay = at.toDateString() === new Date().toDateString();
  const time = at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  return `rate limit, resets ${sameDay ? time : `${at.toLocaleDateString()} ${time}`} · `;
}

/** A flat thread list (the sidebar) by attention, then last activity, newest first. */
export function byAttention<T extends AgentThreadHeader>(threads: readonly T[]): T[] {
  const rank = (t: AgentThreadHeader) => ATTENTION_RANK[t.status ?? 'idle'];
  return [...threads].sort((a, b) => rank(a) - rank(b) || lastActive(b) - lastActive(a));
}

/** Threads as a tree for the picker, each followed by its forks (depth = nesting).
 * Siblings come by attention (blocked, error, done, working, idle), then the main thread,
 * then by last activity, newest first. A thread whose parent is gone counts as a root. */
export function threadTree(
  threads: readonly AgentThreadHeader[],
  mainId: string | null,
): { thread: AgentThreadHeader; depth: number }[] {
  const ids = new Set(threads.map((t) => t.id));
  const children = new Map<string, AgentThreadHeader[]>();
  const roots: AgentThreadHeader[] = [];
  for (const t of threads) {
    if (t.parent && ids.has(t.parent) && t.parent !== t.id) {
      children.set(t.parent, [...(children.get(t.parent) ?? []), t]);
    } else {
      roots.push(t);
    }
  }
  const ranks = subtreeRanks(threads);
  const rank = (t: AgentThreadHeader) => ranks.get(t.id) ?? ATTENTION_RANK.idle;
  const newest = (a: AgentThreadHeader, b: AgentThreadHeader) => rank(a) - rank(b) || lastActive(b) - lastActive(a);
  roots.sort((a, b) => rank(a) - rank(b) || (a.id === mainId ? -1 : b.id === mainId ? 1 : newest(a, b)));
  const out: { thread: AgentThreadHeader; depth: number }[] = [];
  const seen = new Set<string>();
  const walk = (t: AgentThreadHeader, depth: number) => {
    if (seen.has(t.id)) return;
    seen.add(t.id);
    out.push({ thread: t, depth });
    for (const c of [...(children.get(t.id) ?? [])].sort(newest)) walk(c, depth + 1);
  };
  for (const r of roots) walk(r, 0);
  return out;
}

/** A `delegate` call in a transcript: the child component, the child thread (from the
 * thread list), and the outcome once its result is in. */
export interface Delegation {
  component: string;
  child: AgentThreadHeader | null;
  /** `running` while the call has no result (also when it waits for approval). */
  outcome: 'running' | 'ok' | 'failed';
}

export function delegationOf(
  entry: Extract<TranscriptEntry, { kind: 'tool_call' }>,
  transcript: readonly TranscriptEntry[],
  threads: readonly AgentThreadHeader[],
  parentId: string,
): Delegation | null {
  if (entry.name !== 'delegate') return null;
  const input = (entry.input ?? {}) as { component?: unknown };
  const result = transcript.find((e) => e.kind === 'tool_result' && e.id === entry.id);
  return {
    component: typeof input.component === 'string' ? input.component : '?',
    child: threads.find((t) => t.parent === parentId && t.delegated_by_call === entry.id) ?? null,
    outcome: result && result.kind === 'tool_result' ? (result.is_error ? 'failed' : 'ok') : 'running',
  };
}

/** One line for a delegation: `→ delegated to a/c (thread abc) ✓`. */
export function delegationLine(d: Delegation): string {
  const mark = { running: '…', ok: '✓', failed: '✗' }[d.outcome];
  return `→ delegated to ${d.component}${d.child ? ` (thread ${d.child.id})` : ''} ${mark}`;
}

/** The live status line of a running `delegate` call's child:
 * `⇢ a/c (thread abc): step 3 · read_file · todo 2/5`. */
export function childProgressLine(event: { component: string; child_thread: string; progress: ChildProgress }): string {
  const p = event.progress;
  const doing = p.tool ?? { idle: 'starting', calling_model: 'thinking', running_tools: 'running tools', paused: 'waiting for approval', ended: 'ended' }[p.phase];
  const todos = p.todos_total > 0 ? ` · todo ${p.todos_done}/${p.todos_total}` : '';
  return `⇢ ${event.component} (thread ${event.child_thread}): step ${p.steps} · ${doing}${todos}`;
}

/** The status line of a lead's `wait_threads` call (#657). */
export function waitingLine(threads: number): string {
  return `⏳ waiting on ${threads} thread${threads === 1 ? '' : 's'}`;
}

/** The child status line after `event`: a progress event sets it; the delegation's own
 * events (started, paused, done, failed) clear it. A lead's `wait_threads` sets it too,
 * until a tool result. */
export function childLineStep(line: string | null, event: AgentEvent): string | null {
  if (event.type === 'delegated') return null;
  if (event.type === 'threads_waiting') {
    const e = event as Extract<AgentEvent, { type: 'threads_waiting' }>;
    return typeof e.threads === 'number' ? waitingLine(e.threads) : line;
  }
  if (event.type === 'tool_result' && line?.startsWith('⏳')) return null;
  if (event.type !== 'delegate_progress') return line;
  const e = event as Extract<AgentEvent, { type: 'delegate_progress' }>;
  return e.progress && typeof e.progress === 'object' && typeof e.component === 'string' ? childProgressLine(e) : line;
}

/** CSS class per unified-diff line, for colouring the worktree diff. */
export function diffLineClass(line: string): 'add' | 'del' | 'hunk' | 'file' | '' {
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff --git')) return 'file';
  if (line.startsWith('@@')) return 'hunk';
  if (line.startsWith('+')) return 'add';
  if (line.startsWith('-')) return 'del';
  return '';
}

/** Label for the meta-row button, or null when no request is open. */
export function requestsLabel(requests: readonly Pick<ChangeRequest, 'status'>[]): string | null {
  const open = requests.filter((r) => r.status === 'open').length;
  return open === 0 ? null : `Requests (${open})`;
}

/** Where a request came from: `from <scope> · thread <id>`. */
export function requestOrigin(request: Pick<ChangeRequest, 'from_scope' | 'from_thread'>): string {
  const scope = request.from_scope === '.' ? 'repo root' : request.from_scope;
  return `from ${scope} · thread ${request.from_thread}`;
}

/** The command that brings a thread's work into the current branch. */
export function mergeCommand(branch: string): string {
  return `git merge ${branch}`;
}

export type ContextTab = 'message' | 'system' | 'pack' | 'wraps' | 'rules' | 'tools' | 'history';

/** Labels for the composer's context buttons, with sizes (tokens, counts). */
export function contextTabs(
  preview: (Pick<PromptPreview, 'items' | 'wraps' | 'totalTokens'> & Partial<Pick<PromptPreview, 'tools' | 'toolsTokens'>>) | null,
  history: { messages: number; contextTokens: number; summary: string | null },
): { id: ContextTab; label: string; title: string }[] {
  const wraps = preview ? wrapChip(preview) : null;
  return [
    { id: 'message', label: 'Message', title: 'The message exactly as it will be sent' },
    {
      id: 'system',
      label: preview ? `System ~${preview.totalTokens}` : 'System',
      title: 'Every part of the system prompt, with token estimates',
    },
    {
      id: 'pack',
      label: preview && packTokens(preview) > 0 ? `Pack ~${packTokens(preview)}` : 'Pack',
      title: 'Scope context pack: spec, child components, edges, public API and findings of the scope, built when the thread started',
    },
    {
      id: 'wraps',
      label: wraps ? `Prefix/suffix · ${preview!.wraps.length}` : 'Prefix/suffix',
      title: 'Text that .connor.jsonc files put around the system prompt and your messages',
    },
    {
      id: 'rules',
      label: preview ? `Rules ~${ruleTokens(preview)}` : 'Rules',
      title: 'AGENTS.md files and rule toggles re-sent on every model call',
    },
    {
      id: 'tools',
      label: preview?.tools?.length ? `Tools ~${preview.toolsTokens ?? 0}` : 'Tools',
      title: 'The tool definitions (name, description, input schema) sent with every model call',
    },
    {
      id: 'history',
      label: history.messages || history.summary ? `History · ${history.messages}${history.summary ? ' + summary' : ''}` : 'History',
      title: `Conversation so far; the last call used ~${Math.round(history.contextTokens / 1000)}k tokens`,
    },
  ];
}

/** The panel's activity: one operation or a run, never both at once. */
export type RunState = { kind: 'idle' } | { kind: 'op'; label: string } | { kind: 'running'; label: string };
export type RunAction = { type: 'op'; label: string } | { type: 'op-end' } | { type: 'run'; label: string } | { type: 'run-end' };

export const IDLE_RUN: RunState = { kind: 'idle' };

/** A short operation cannot overwrite or end a run's state. */
export function runStateReducer(state: RunState, action: RunAction): RunState {
  switch (action.type) {
    case 'run':
      return { kind: 'running', label: action.label };
    case 'run-end':
      return state.kind === 'running' ? IDLE_RUN : state;
    case 'op':
      return state.kind === 'running' ? state : { kind: 'op', label: action.label };
    case 'op-end':
      return state.kind === 'running' ? state : IDLE_RUN;
  }
}

/** What the agent shows in the center pane: its `/diff` view, the `/review` view, or another agent view (context, settings, `/check`, `/mcp`, `/init` …). */
export type AgentCenterKind = 'diff' | 'review' | 'agent';

/** The app asks the agent panel to show its diff or review in the center pane, or to close its center views. `nonce` makes each ask run once. */
export interface AgentCenterRequest {
  view: 'diff' | 'review' | 'close';
  nonce: number;
}

/** The kind of agent view in the center pane, or null when it shows none (also without a thread). */
export function agentCenterKind(v: { hasThread: boolean; center: unknown; diff: boolean; connor: { kind: string } | null; inspect: boolean; init: boolean }): AgentCenterKind | null {
  if (!v.hasThread) return null;
  // A context tab covers the other views (they render only without it).
  if (v.center) return 'agent';
  if (v.diff) return 'diff';
  if (v.connor?.kind === 'review') return 'review';
  return v.connor || v.inspect || v.init ? 'agent' : null;
}

/** The header's thread switcher rows: the thread tree, the open thread marked, and threads
 * with nothing in them (no title, goal or message, no forks) folded into one disabled row
 * at the end, so they do not crowd the list. The Threads drawer still lists them. */
export function switcherOptions(
  rows: readonly { thread: AgentThreadHeader & { transcript?: TranscriptEntry[] }; depth: number }[],
  openId: string | null,
  context: { nowMs: number; scope: string | null; mainId: string | null },
): SwitcherOption[] {
  const parents = new Set(rows.map((r) => r.thread.parent).filter((p): p is string => !!p));
  const empty = (t: AgentThreadHeader) => t.id !== openId && t.id !== context.mainId && !parents.has(t.id) && threadTitle(t) === 'Empty thread';
  const shown = rows.filter((r) => !empty(r.thread));
  const hidden = rows.length - shown.length;
  const options: SwitcherOption[] = shown.map(({ thread: t, depth }) => {
    const row = threadLabel(t, context);
    return { value: t.id, label: `${'\u2003'.repeat(depth)}${depth ? '└ ' : ''}${row.label}`, detail: row.detail, hint: `${t.id} · ${t.model}` };
  });
  if (hidden > 0) options.push({ value: '', label: `${hidden} empty thread${hidden === 1 ? '' : 's'} (in the Threads drawer)`, hint: 'Threads with no message yet', disabled: true });
  return options;
}

/** One row of {@link switcherOptions} (the themed Select's option shape). */
export interface SwitcherOption {
  value: string;
  label: string;
  detail?: string;
  hint?: string;
  disabled?: boolean;
}
