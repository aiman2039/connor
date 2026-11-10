import type { AgentModelChoice, AgentModels } from './types.js';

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
  models: Pick<AgentModels, 'default'> | null,
  current?: AgentModelChoice | null,
): AgentModelChoice | null {
  if (current) return { provider: current.provider, model: current.model };
  return models?.default ?? null;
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
