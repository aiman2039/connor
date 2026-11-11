import { useEffect, useMemo, useState } from 'react';

import { api } from '../api/api.js';
import { agoText, catalogRows, contextText, customModel, lockReason, sameModel } from '../api/agentModels.js';
import type { ModelCatalogReply } from '../api/generated.js';
import type { AgentModelChoice, AgentModels } from '../api/types.js';
import { describeError } from '../ui/toasts.js';

/** Rows drawn at once; a search narrows the rest. */
const MAX_ROWS = 150;

interface Props {
  current: AgentModelChoice;
  models: AgentModels | null;
  /** No pick now (a run, a pending request). */
  locked: boolean;
  /** Absent: browse only (the Providers page); `current` is the server default. */
  onPick?: (choice: AgentModelChoice) => void;
  /** The catalog at first (tests); absent = loaded from the server. */
  initial?: ModelCatalogReply;
  nowMs?: number;
}

/** A provider of the picker: an API account (billed per token with its key) or a CLI
 * instance (your own agent CLI and its login or subscription). */
export interface PickerProvider {
  id: string;
  label: string;
  /** How it is paid for. */
  billing: string;
  cli: boolean;
  /** Why it cannot be used now. */
  off: string | null;
}

/** The providers to choose from: each API account with a key, then each CLI instance. */
export function pickerProviders(catalog: Pick<ModelCatalogReply, 'providers'> | null, models: Pick<AgentModels, 'instances'> | null): PickerProvider[] {
  const api = (catalog?.providers ?? []).map((p) => ({
    id: p.provider,
    label: p.provider,
    billing: p.provider.startsWith('openrouter') ? 'OpenRouter API key, billed per token by OpenRouter' : `${p.provider.split(':')[0]} API key, billed per token`,
    cli: false,
    off: null,
  }));
  const cli = (models?.instances ?? []).map((i) => ({
    id: `cli:${i.id}`,
    label: i.displayName,
    billing: `Your ${i.displayName} CLI login (its plan or subscription)`,
    cli: true,
    off: i.available ? null : `Unavailable: ${i.reason ?? ''}`,
  }));
  return [...api, ...cli];
}

/** Pick a provider first (how the model is paid for), then one of its models. A provider's
 * models come from its own list, cached a day by the server; an id the list lacks can be
 * typed. A CLI instance has no list: it runs the model its CLI is set to. */
export function ModelPicker({ current, models, locked, onPick, initial, nowMs = Date.now() }: Props) {
  const [catalog, setCatalog] = useState<ModelCatalogReply | null>(initial ?? null);
  const [query, setQuery] = useState('');
  const [chosen, setChosen] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');

  const load = async (refresh: boolean) => {
    setLoading(true);
    setError('');
    try {
      setCatalog(await api.modelCatalog(refresh));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setLoading(false);
    }
  };
  useEffect(() => {
    if (!initial) void load(false);
    // Loads once; Refresh fetches again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const browse = !onPick;
  const providers = pickerProviders(catalog, models);
  const provider = providers.find((p) => p.id === (chosen ?? current.provider)) ?? providers[0] ?? null;
  const rows = useMemo(
    () => (provider && !provider.cli ? catalogRows(catalog, current.provider === provider.id ? current : null, query, provider.id) : []),
    [catalog, current.provider, current.model, query, provider?.id],
  );
  const typed = !browse && provider && !provider.cli && query.trim() && !rows.some((r) => r.model === query.trim()) ? customModel(provider.id, query) : null;
  const entry = catalog?.providers.find((p) => p.provider === provider?.id);
  const instance = provider?.cli ? (models?.instances ?? []).find((i) => `cli:${i.id}` === provider.id) : undefined;

  const row = (choice: AgentModelChoice, title: string, detail: string | null, extra: string | null, disabledWhy: string | null) => {
    const on = sameModel(choice, current);
    if (browse) {
      return (
        <div key={`${choice.provider}|${choice.model}`} role="option" aria-selected={on} className={`model-row browse${on ? ' on' : ''}`}>
          <span className="model-row-id">{title}</span>
          {detail && <span className="model-row-name">{detail}</span>}
          <span className="model-row-meta">{[on ? 'default' : null, extra].filter(Boolean).join(' · ')}</span>
        </div>
      );
    }
    return (
      <button
        key={`${choice.provider}|${choice.model}`}
        role="option"
        aria-selected={on}
        className={`model-row${on ? ' on' : ''}`}
        disabled={locked || on || !!disabledWhy}
        title={disabledWhy ?? `Use ${choice.model} through ${choice.provider}`}
        onClick={() => onPick?.(choice)}
      >
        <span className="model-row-id">{title}</span>
        {detail && <span className="model-row-name">{detail}</span>}
        <span className="model-row-meta">{extra}</span>
      </button>
    );
  };

  return (
    <div className="model-picker">
      <div className="model-step">1 · Provider</div>
      <div className="model-providers" role="radiogroup" aria-label="Provider">
        {providers.map((p) => {
          const on = p.id === provider?.id;
          return (
            <button
              key={p.id}
              role="radio"
              aria-checked={on}
              className={`model-provider${on ? ' on' : ''}${p.off ? ' off' : ''}`}
              title={p.off ?? p.billing}
              onClick={() => {
                setChosen(p.id);
                setQuery('');
              }}
            >
              <span className="model-provider-name">{p.label}</span>
              <span className="model-provider-billing">{p.off ? 'Unavailable: hover for why' : p.billing}</span>
            </button>
          );
        })}
        {providers.length === 0 && <p className="note">{loading ? 'Loading providers…' : 'No provider has a key or a CLI instance.'}</p>}
      </div>

      {provider && !provider.cli && (
        <>
          <div className="model-step">2 · Model on {provider.label}</div>
          <div className="model-picker-bar">
            <input
              className="model-search"
              value={query}
              placeholder={`Search ${entry?.models.length ?? ''} ${provider.label} models${browse ? '' : ', or type an id'}`.replace('  ', ' ')}
              aria-label="Search models"
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && typed && !locked) onPick?.(typed);
              }}
            />
            <button className="sm ghost" disabled={loading} title="Fetch the providers' model lists again" onClick={() => void load(true)}>
              {loading ? 'Fetching…' : '↻'}
            </button>
          </div>
          <p className="note">
            {entry?.fetchedMs !== undefined ? `From ${provider.label}'s list, updated ${agoText(entry.fetchedMs, nowMs)}.` : entry ? 'Curated ids: the list could not be fetched.' : ''}
            {entry?.error && ` ${entry.error}`}
            {error && ` ${error}`}
          </p>
          <div className="model-list" role="listbox" aria-label={`${provider.label} models`}>
            {typed && row(typed, typed.model, `Use this id on ${typed.provider}`, null, lockReason(models, typed))}
            {rows.slice(0, MAX_ROWS).map((r) =>
              row({ provider: r.provider, model: r.model }, r.model, r.name ?? null, r.context ? contextText(r.context) : null, lockReason(models, r)),
            )}
            {rows.length > MAX_ROWS && <p className="note">{rows.length - MAX_ROWS} more: narrow the search.</p>}
            {catalog && rows.length === 0 && !typed && <p className="note">No model matches.</p>}
          </div>
        </>
      )}

      {provider?.cli && instance && (
        <>
          <div className="model-step">2 · Use it</div>
          {provider.off && <p className="note bad">{provider.off}</p>}
          <p className="note">It runs the model your {instance.displayName} CLI is set to. A thread with history starts a new session there, seeded with a short handoff.</p>
          {!browse && (
            <div>
              {(() => {
                const choice = { provider: provider.id, model: instance.driver };
                const on = sameModel(choice, current);
                const why = lockReason(models, choice) ?? provider.off;
                return (
                  <button className="primary sm" disabled={locked || on || !!why} title={why ?? `Use ${instance.displayName}`} onClick={() => onPick?.(choice)}>
                    {on ? `Using ${instance.displayName}` : `Use ${instance.displayName}`}
                  </button>
                );
              })()}
            </div>
          )}
        </>
      )}
    </div>
  );
}
