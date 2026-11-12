// Permissions (#848): calls and pure helpers for Settings > Permissions and the approval prompt.
import { get, put } from '../api/http.js';
import type { Approval, CommandRule, PermissionsBody, PermissionsView, RuleAction } from '../api/generated.js';

export const permissionsApi = {
  get: () => get<PermissionsView>('/api/agent/permissions'),
  /** An absent field keeps its saved value. */
  save: (body: PermissionsBody) => put<PermissionsView>('/api/agent/permissions', body),
};

/** Plain words for each action, for people who do not read argv. */
export const ACTION_LABELS: Record<RuleAction, string> = {
  allow: 'Run without asking',
  ask: 'Ask me first',
  deny: 'Never run',
};

/** Shell words that join commands or redirect output: a rule never matches such a line. */
const SHELL_TOKENS = new Set(['&&', '||', '|', ';', '&', '>', '>>', '<', '<<']);

/** One argv word as the server splits it back (POSIX quoting). */
export function quoteWord(word: string): string {
  if (/^[A-Za-z0-9_@%+=:,./-]+$/.test(word)) return word;
  return `'${word.replace(/'/g, `'"'"'`)}'`;
}

/** The rule `match` for a whole argv. */
export function matchOf(argv: readonly string[]): string {
  return argv.map(quoteWord).join(' ');
}

/** The rule text an approval can save, or `null` when "Always allow/deny" does not fit:
 *  not a command, or a CLI shell line that joins commands. */
export function ruleMatchFor(approval: Approval): string | null {
  if (approval.kind !== 'command' || approval.argv.length === 0) return null;
  if (approval.argv.some((word) => SHELL_TOKENS.has(word))) return null;
  return matchOf(approval.argv);
}

/** `rules` with `rule` first; an older rule with the same `match` goes away. */
export function withRule(rules: readonly CommandRule[], rule: CommandRule): CommandRule[] {
  const text = rule.match.trim();
  return [{ match: text, action: rule.action }, ...rules.filter((r) => r.match.trim() !== text)];
}

/** Saves `rule` first in the user's list (first match wins), keeping the mode. */
export async function addRule(rule: CommandRule): Promise<PermissionsView> {
  const view = await permissionsApi.get();
  return permissionsApi.save({ rules: withRule(view.rules, rule) });
}

/** `rules` with the rule at `index` moved by `by` (-1 up, +1 down); unchanged at an end. */
export function moveRule(rules: readonly CommandRule[], index: number, by: -1 | 1): CommandRule[] {
  const to = index + by;
  if (index < 0 || index >= rules.length || to < 0 || to >= rules.length) return [...rules];
  const out = [...rules];
  [out[index], out[to]] = [out[to], out[index]];
  return out;
}

/** `rules` with the rule at `index` replaced (`null` removes it). */
export function replaceRule(rules: readonly CommandRule[], index: number, rule: CommandRule | null): CommandRule[] {
  return rules.flatMap((r, i) => (i !== index ? [r] : rule ? [rule] : []));
}

/** Why a typed rule cannot be saved, or `null` when it can. */
export function ruleProblem(rules: readonly CommandRule[], match: string, index: number | null): string | null {
  const text = match.trim();
  if (!text) return 'Type a command, such as git push.';
  if ((text.match(/'/g) ?? []).length % 2 === 1 || (text.match(/"/g) ?? []).length % 2 === 1) return 'A quote is not closed.';
  if (rules.some((r, i) => i !== index && r.match.trim() === text)) return 'There is already a rule for this command.';
  return null;
}

/** Where the default comes from, in words. */
export function modeSourceText(view: PermissionsView): string {
  switch (view.modeSource) {
    case 'managed':
      return `Locked by your organization (${view.modeDetail}).`;
    case 'env':
      return `Set by ${view.modeDetail} when the server started.`;
    case 'file':
      return 'Saved here.';
    case 'settings':
      return `From ${view.modeDetail}.`;
    case 'default':
      return 'The default.';
  }
}
