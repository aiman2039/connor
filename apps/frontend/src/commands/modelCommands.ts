import type { AgentModelChoice, ThreadStatus } from '../api/types.js';

/** Providers whose name may start a `/model` argument (as `ModelChoice::parse` in the backend). */
const PROVIDERS = ['anthropic', 'openai', 'openrouter'];

/**
 * `/model <arg>`: `provider/model`, or a bare model id of `current`. The first `/` splits
 * only when the part before it is a provider, so `meta-llama/llama-4` stays a model id.
 */
export function parseModelArg(raw: string, current: string): AgentModelChoice | { error: string } {
  const text = raw.trim();
  if (!text || /\s/.test(text)) return { error: `\`${text}\` is not a model; use provider/model or a model id` };
  const cut = text.indexOf('/');
  const head = cut > 0 ? text.slice(0, cut).toLowerCase() : '';
  const rest = cut > 0 ? text.slice(cut + 1) : '';
  if (PROVIDERS.includes(head) && rest) return { provider: head, model: rest };
  return { provider: current, model: text };
}

/** `1234567` → `1,234,567`. */
export function formatTokens(n: number): string {
  return Math.round(n).toLocaleString('en-US');
}

/** `/effort` without an argument: the line that says what the thread uses. */
export function effortLine(status: Pick<ThreadStatus, 'provider' | 'effort' | 'effortSet'>): string {
  if (!status.effort) return `The ${status.provider} provider has no reasoning effort setting.`;
  return `Effort: ${status.effort} (${status.effortSet ? 'this thread' : 'default'}). Set it with /effort <low|medium|high|xhigh|max>.`;
}

/** Rows of the status view as [label, value]. */
export function statusRows(s: ThreadStatus): [string, string][] {
  const u = s.usage;
  const rows: [string, string][] = [
    ['Thread', s.threadId],
    ['Goal', s.goal.trim() || '(none)'],
    ['Scope', s.scope === '.' ? 'repo root' : s.scope],
    ['Worktree', s.worktree ? `${s.worktree.path} (branch ${s.worktree.branch})` : 'none (main tree)'],
    ['Model', `${s.provider}/${s.model}`],
  ];
  if (s.missingKey) rows.push(['Key', `missing; set ${s.missingKey}`]);
  rows.push(['Effort', s.effort ? `${s.effort} (${s.effortSet ? 'this thread' : 'default'})` : `not used by ${s.provider}`]);
  const compact = s.compactAtTokens > 0 ? `compacts above ${formatTokens(s.compactAtTokens)}` : 'never compacts automatically';
  rows.push(['Context', `${formatTokens(s.contextTokens)} on the last call; ${compact}`]);
  rows.push([
    'Tokens',
    `in ${formatTokens(u.input_tokens)} (cache read ${formatTokens(u.cache_read_tokens)}, cache write ${formatTokens(u.cache_write_tokens)}) · out ${formatTokens(u.output_tokens)}`,
  ]);
  rows.push(['Cost', 'not shown: Connor has no price table']);
  rows.push(['Sandbox', s.sandbox]);
  rows.push(['MCP', s.mcp.length === 0 ? 'none configured' : s.mcp.map((m) => `${m.name}: ${m.state}`).join(', ')]);
  return rows;
}
