import { costDetail } from '../api/cost.js';
import type { AgentModelChoice, ThreadStatus } from '../api/types.js';
import { isProviderName } from './accountCommands.js';

/**
 * `/model <arg>`: `provider/model`, `provider:instance/model` (a named API instance), or a
 * bare model id of `current`. The first `/` splits only when the part before it is a
 * provider or an instance, so `meta-llama/llama-4` stays a model id (as
 * `ModelChoice::parse` in the backend).
 */
export function parseModelArg(raw: string, current: string): AgentModelChoice | { error: string } {
  const text = raw.trim();
  if (!text || /\s/.test(text)) return { error: `\`${text}\` is not a model; use provider/model or a model id` };
  const cut = text.indexOf('/');
  const head = cut > 0 ? text.slice(0, cut).toLowerCase() : '';
  const rest = cut > 0 ? text.slice(cut + 1) : '';
  if (isProviderName(head) && rest) return { provider: head, model: rest };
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
/** What to do when the turn-end gate is off, for each reason the server sends. */
export function gateOffHelp(reason: string): string {
  if (reason === 'repo not trusted') {
    return 'Connor runs no `connor check` in an untrusted repo, so agent turns end without the gate. Run `connor tui` or `connor check` in a terminal and answer the trust prompt, or start the server with `--trust` or CONNOR_TRUST_REPO=1.';
  }
  if (reason === 'CONNOR_TURN_GATE=off') return 'The server runs with CONNOR_TURN_GATE=off. Start it without that variable to turn the gate on.';
  if (reason === 'no components') return 'The repo has no `.connor.jsonc` components to check. Run `connor init` to add them.';
  return `The turn-end gate is off: ${reason}.`;
}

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
    s.cost.tokensReported
      ? `in ${formatTokens(u.input_tokens)} (cache read ${formatTokens(u.cache_read_tokens)}, cache write ${formatTokens(u.cache_write_tokens)}) · out ${formatTokens(u.output_tokens)}`
      : 'n/a (the CLI instance reports none)',
  ]);
  rows.push(['Cost', costDetail(s.cost, s.model)]);
  rows.push(['Sandbox', s.sandbox]);
  rows.push(['Turn gate', s.turnGate.on ? 'on' : `off: ${s.turnGate.reason ?? 'unknown'}`]);
  if (!s.turnGate.on && s.turnGate.reason) rows.push(['Gate help', gateOffHelp(s.turnGate.reason)]);
  rows.push(['MCP', s.mcp.length === 0 ? 'none configured' : s.mcp.map((m) => `${m.name}: ${m.state}`).join(', ')]);
  return rows;
}
