import { get, put } from '../api/http.js';
import type { AgentSettings, AgentSettingsReply, ComponentCheck, HookEntry, HookEvent, McpServerConfig, PromptWrapFields } from '../api/generated.js';

/** `GET`/`PUT /api/agent-settings`: a component's `.connor.jsonc` agent keys. */
export const agentSettingsApi = {
  load: (folder: string) => get<AgentSettingsReply>(`/api/agent-settings?folder=${encodeURIComponent(folder)}`),
  save: (folder: string, settings: AgentSettings) => put<AgentSettingsReply>('/api/agent-settings', { folder, settings }),
};

export const HOOK_EVENTS: { value: HookEvent; label: string; hint: string }[] = [
  { value: 'user_prompt_submit', label: 'Before a message', hint: 'Runs before your message is sent; it can block it or add context.' },
  { value: 'pre_tool', label: 'Before a tool', hint: 'Runs before a tool call; it can block it (the model sees why).' },
  { value: 'post_tool', label: 'After a tool', hint: 'Runs after a tool call; it can add context to the result.' },
  { value: 'turn_end', label: 'Turn end', hint: 'Runs when the model ends its turn; it can send it back to work.' },
];

export const PROMPT_FIELDS: { key: keyof PromptWrapFields; label: string }[] = [
  { key: 'systemPrefix', label: 'System prefix' },
  { key: 'systemSuffix', label: 'System suffix' },
  { key: 'userPrefix', label: 'Message prefix' },
  { key: 'userSuffix', label: 'Message suffix' },
];

/** The editor's form: the settings with every list present. */
export interface Draft {
  rules: string[];
  prompt: PromptWrapFields;
  hooks: HookEntry[];
  checks: ComponentCheck[];
  /** MCP servers as rows, so a name can be edited. */
  mcp: { name: string; server: McpServerConfig }[];
}

export function draftOf(s: AgentSettings): Draft {
  return {
    rules: [...(s.rules ?? [])],
    prompt: { ...(s.prompt ?? {}) },
    hooks: (s.hooks ?? []).map((h) => ({ ...h })),
    checks: (s.checks ?? []).map((c) => ({ ...c })),
    mcp: Object.entries(s.mcp ?? {}).map(([name, server]) => ({ name, server: { ...server } })),
  };
}

export function settingsOf(d: Draft): AgentSettings {
  const prompt: PromptWrapFields = {};
  for (const { key } of PROMPT_FIELDS) if (d.prompt[key]?.trim()) prompt[key] = d.prompt[key];
  return {
    rules: d.rules.map((r) => r.trim()).filter(Boolean),
    prompt,
    hooks: d.hooks,
    checks: d.checks,
    mcp: Object.fromEntries(d.mcp.map((m) => [m.name.trim(), m.server])),
  };
}

/** Splits a command line into argv: whitespace separates, '…' and "…" group. */
export function parseArgv(line: string): string[] {
  const out: string[] = [];
  let cur = '';
  let quote: string | null = null;
  let has = false;
  for (const ch of line) {
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      has = true;
    } else if (/\s/.test(ch)) {
      if (has || cur) out.push(cur);
      cur = '';
      has = false;
    } else {
      cur += ch;
      has = true;
    }
  }
  if (has || cur) out.push(cur);
  return out;
}

/** The argv as one line; an argument with a space or quote is quoted. */
export function formatArgv(argv: readonly string[]): string {
  return argv.map((a) => (a === '' || /[\s"']/.test(a) ? (a.includes('"') ? `'${a}'` : `"${a}"`) : a)).join(' ');
}

/** A comma list ("a, b") as names. */
export const parseList = (text: string): string[] =>
  text
    .split(',')
    .map((t) => t.trim())
    .filter(Boolean);

/** One line about a folder's settings: "2 rules · 1 hook · prompt". */
export function summary(s: AgentSettings): string {
  const n = (count: number, one: string) => (count ? `${count} ${one}${count === 1 ? '' : 's'}` : '');
  const parts = [
    n(s.rules?.length ?? 0, 'rule'),
    Object.values(s.prompt ?? {}).some((v) => v) ? 'prompt' : '',
    n(s.hooks?.length ?? 0, 'hook'),
    n(s.checks?.length ?? 0, 'check'),
    n(Object.keys(s.mcp ?? {}).length, 'MCP server'),
  ].filter(Boolean);
  return parts.length ? parts.join(' · ') : 'nothing';
}
