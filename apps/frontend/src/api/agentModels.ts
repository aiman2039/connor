import type { AgentModelChoice, AgentModels, CliQuota, QuotaWindow } from './types.js';
import type { ModelCatalogReply } from './generated.js';

/** `provider · model`, as the model chip shows it. */
export function modelLabel(choice: AgentModelChoice): string {
  return `${choice.provider} · ${choice.model}`;
}

/** The server's model label without a repeated provider: `openai openai/x` is `openai/x`. */
export function serverModelLabel(label: string): string {
  const [provider, ...rest] = label.split(' ');
  const model = rest.join(' ');
  return provider && model.startsWith(`${provider}/`) ? model : label;
}

/** One string per choice, for Select values: `provider|model`. */
export function modelKey(choice: AgentModelChoice): string {
  return `${choice.provider}|${choice.model}`;
}

/** The choice behind a {@link modelKey}; null when it has no provider or model. */
export function parseModelKey(key: string): AgentModelChoice | null {
  const cut = key.indexOf('|');
  if (cut <= 0 || cut === key.length - 1) return null;
  return { provider: key.slice(0, cut), model: key.slice(cut + 1) };
}

export function sameModel(a: AgentModelChoice | null | undefined, b: AgentModelChoice | null | undefined): boolean {
  return !!a && !!b && a.provider === b.provider && a.model === b.model;
}

/** Providers with a key, then the named API instances with one (`openrouter:work`): the
 * groups of `available` that are not a provider. */
export function keyedProviders(models: Pick<AgentModels, 'providers' | 'available'> | null): string[] {
  const keyed: string[] = [...(models?.providers ?? [])];
  for (const m of models?.available ?? []) if (!keyed.includes(m.provider)) keyed.push(m.provider);
  return keyed;
}

export interface ModelGroup {
  provider: string;
  models: { model: string; label: string }[];
}

/** Available models grouped by provider, in server order. `extra` (e.g. the thread's
 * current model when it is not in the list) joins its provider's group first. */
export function groupModels(models: Pick<AgentModels, 'available'> | null, extra?: AgentModelChoice | null): ModelGroup[] {
  const groups: ModelGroup[] = [];
  const add = (provider: string, model: string, label: string, front = false) => {
    let group = groups.find((g) => g.provider === provider);
    if (!group) {
      group = { provider, models: [] };
      groups.push(group);
    }
    if (group.models.some((m) => m.model === model)) return;
    if (front) group.models.unshift({ model, label });
    else group.models.push({ model, label });
  };
  for (const m of models?.available ?? []) add(m.provider, m.model, m.label);
  if (extra && !(models?.available ?? []).some((m) => sameModel(m, extra))) {
    add(extra.provider, extra.model, `${extra.model} (current)`, true);
  }
  return groups;
}

/** Options for a model Select: `provider · label`, grouped order. */
export function modelOptions(
  models: Pick<AgentModels, 'available'> | null,
  current?: AgentModelChoice | null,
): { value: string; label: string; hint: string }[] {
  return groupModels(models, current).flatMap((g) =>
    g.models.map((m) => ({
      value: modelKey({ provider: g.provider, model: m.model }),
      label: `${g.provider} · ${m.label}`,
      hint: `${g.provider} model ${m.model}`,
    })),
  );
}

/** The model a new thread or fork starts with: the current thread's, else the server default. */
export function initialModel(
  models: (Pick<AgentModels, 'default' | 'defaultProvider' | 'instances'> & { available?: AgentModels['available'] }) | null,
  current?: AgentModelChoice | null,
): AgentModelChoice | null {
  if (current) return { provider: current.provider, model: current.model };
  const configured = models?.defaultProvider;
  if (configured?.startsWith('cli:')) {
    const instance = models?.instances?.find((i) => `cli:${i.id}` === configured);
    if (instance) return { provider: configured, model: instance.driver };
  }
  const fallback = models?.default;
  if (!fallback) {
    // No server default with a key: what the main thread starts on (a keyed model, else a
    // signed-in CLI), so a new thread does not fall back to a provider with no key.
    const start = models ? mainThreadStart({ ...models, available: models.available ?? [] }) : null;
    return start && (start.kind === 'pick' || start.kind === 'cli') ? start.choice : null;
  }
  const provider = fallback.instance ? `${fallback.provider}:${fallback.instance}` : fallback.provider;
  return { provider, model: fallback.model };
}

/** How this browser's main thread starts: on the server default (`default`), on a model
 *  of a provider with a key (`pick`), on a signed-in CLI when no model has a key (`cli`,
 *  with its name for the notice), or not at all (`none`: no usable provider). An
 *  unavailable CLI instance is never picked. */
export type MainStart =
  | { kind: 'default' }
  | { kind: 'pick'; choice: AgentModelChoice }
  | { kind: 'cli'; choice: AgentModelChoice; name: string }
  | { kind: 'none' };

/** Which CLI drivers come first: Claude, then Codex, then any other. */
const CLI_ORDER = ['claude-cli', 'codex-cli'];

export function mainThreadStart(models: Pick<AgentModels, 'default' | 'available' | 'defaultProvider' | 'instances'> | null): MainStart {
  if (!models || models.default) return { kind: 'default' };
  const keyed = models.available[0];
  if (keyed) return { kind: 'pick', choice: { provider: keyed.provider, model: keyed.model } };
  const ready = (models.instances ?? []).filter((i) => i.available);
  const rank = (driver: string) => (CLI_ORDER.includes(driver) ? CLI_ORDER.indexOf(driver) : CLI_ORDER.length);
  const configured = ready.find((i) => `cli:${i.id}` === models.defaultProvider);
  const instance = configured ?? [...ready].sort((a, b) => rank(a.driver) - rank(b.driver))[0];
  if (!instance) return { kind: 'none' };
  return { kind: 'cli', choice: { provider: `cli:${instance.id}`, model: instance.driver }, name: instance.displayName };
}

/** `5-hour: 0.82 used (allowed_warning), resets … · weekly: n/a`: only what the adapter
 * reported; a window it never sent is n/a. */
export function quotaText(quota: CliQuota | null | undefined): string {
  const one = (w: QuotaWindow | null | undefined) => {
    if (!w) return 'n/a';
    const parts = [w.utilization === undefined ? 'n/a used' : `${w.utilization} used`];
    if (w.status) parts[0] += ` (${w.status})`;
    if (w.resetsAtMs !== undefined) parts.push(`resets ${new Date(w.resetsAtMs).toISOString().slice(0, 16).replace('T', ' ')} UTC`);
    return parts.join(', ');
  };
  return `5-hour: ${one(quota?.fiveHour)} · weekly: ${one(quota?.weekly)}`;
}

/** A free-text model id for `provider`, or null when it is empty or has spaces. */
/** Why the managed settings refuse `choice` (its provider or model id differs from a
 * locked `model.provider` / `model.name`); null when it is free. */
export function lockReason(models: Pick<AgentModels, 'locks'> | null, choice: AgentModelChoice): string | null {
  const wanted: Record<string, string> = { 'model.provider': choice.provider, 'model.name': choice.model };
  const lock = (models?.locks ?? []).find((l) => l.key in wanted && wanted[l.key] !== l.value);
  return lock ? `${lock.key} is ${lock.value}: ${lock.reason}` : null;
}

export function customModel(provider: string, raw: string): AgentModelChoice | null {
  const model = raw.trim();
  if (!provider || !model || /\s/.test(model)) return null;
  return { provider, model };
}

/** Chip text for pending selection context, or null when there is none. */
export function contextChip(pending: string | null | undefined): string | null {
  const text = pending?.trim();
  if (!text) return null;
  const lines = text.split('\n').filter((l) => l.trim()).length;
  return `Context attached · ${lines} line${lines === 1 ? '' : 's'}`;
}

/** One row of the model picker. */
export interface CatalogRow {
  provider: string;
  model: string;
  name?: string;
  context?: number;
}

/** The catalog's models of the keyed providers (`only`: one provider), matching every word
 * of `query` in the id or name, the current model first. */
export function catalogRows(
  catalog: Pick<ModelCatalogReply, 'providers'> | null,
  current: AgentModelChoice | null,
  query: string,
  only: string | null,
): CatalogRow[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (row: CatalogRow) => {
    const text = `${row.provider} ${row.model} ${row.name ?? ''}`.toLowerCase();
    return words.every((w) => text.includes(w));
  };
  const rows: CatalogRow[] = [];
  for (const p of catalog?.providers ?? []) {
    if (only && p.provider !== only) continue;
    for (const m of p.models) {
      rows.push({ provider: p.provider, model: m.id, ...(m.name ? { name: m.name } : {}), ...(m.context ? { context: m.context } : {}) });
    }
  }
  if (current && !current.provider.startsWith('cli:') && (!only || only === current.provider) && !rows.some((r) => sameModel(r, current))) {
    rows.unshift({ provider: current.provider, model: current.model });
  }
  const shown = rows.filter(matches);
  const at = current ? shown.findIndex((r) => sameModel(r, current)) : -1;
  if (at > 0) shown.unshift(...shown.splice(at, 1));
  return shown;
}

/** `128k`, `1M`: a context window in tokens. */
export function contextText(tokens: number): string {
  if (tokens >= 1_000_000) return `${+(tokens / 1_000_000).toFixed(1)}M`;
  return `${Math.round(tokens / 1000)}k`;
}

/** `just now`, `5 min ago`, `3 h ago`, `2 d ago`. */
export function agoText(ms: number, nowMs: number): string {
  const min = Math.max(0, Math.round((nowMs - ms) / 60_000));
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  const h = Math.round(min / 60);
  return h < 48 ? `${h} h ago` : `${Math.round(h / 24)} d ago`;
}
