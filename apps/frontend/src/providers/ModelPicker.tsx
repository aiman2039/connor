import { useEffect, useMemo, useState } from 'react';

import { api } from '../api/api.js';
import { agoText, catalogRows, contextText, customModel, keyedProviders, lockReason, sameModel } from '../api/agentModels.js';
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

/** Every model of each provider with a key (the provider's own list, cached a day by the
 * server) and the CLI instances, in one searchable list. An id the list lacks can be typed. */
export function ModelPicker({ current, models, locked, onPick, initial, nowMs = Date.now() }: Props) {
  const [catalog, setCatalog] = useState<ModelCatalogReply | null>(initial ?? null);
  const [query, setQuery] = useState('');
  const [only, setOnly] = useState<string | null>(null);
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

  const keyed = keyedProviders(models);
  const providers = catalog?.providers.map((p) => p.provider) ?? keyed;
  const rows = useMemo(() => catalogRows(catalog, current, query, only), [catalog, current.provider, current.model, query, only]);
  const typedProvider = only ?? (providers.includes(current.provider) ? current.provider : providers[0]) ?? '';
  const browse = !onPick;
  const typed = !browse && query.trim() && !rows.some((r) => r.model === query.trim()) ? customModel(typedProvider, query) : null;
  const oldest = Math.min(...(catalog?.providers ?? []).map((p) => p.fetchedMs ?? nowMs));
  const failed = (catalog?.providers ?? []).filter((p) => p.error);
  const cli = (models?.instances ?? []).filter((i) => !query.trim() || `${i.displayName} ${i.id}`.toLowerCase().includes(query.trim().toLowerCase()));

  const row = (choice: AgentModelChoice, title: string, detail: string | null, extra: string | null, disabledWhy: string | null) => {
    const on = sameModel(choice, current);
    if (browse) {
      return (
        <div key={`${choice.provider}|${choice.model}`} role="option" aria-selected={on} className={`model-row browse${on ? ' on' : ''}`}>
          <span className="model-row-id">{title}</span>
          {detail && <span className="model-row-name">{detail}</span>}
          <span className="model-row-meta">{[on ? 'default' : null, extra].filter(Boolean).join(' · ')}</span>
          <span className="model-row-provider">{choice.provider}</span>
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
        title={disabledWhy ?? `Use ${choice.provider} · ${choice.model}`}
        onClick={() => onPick?.(choice)}
      >
        <span className="model-row-id">{title}</span>
        {detail && <span className="model-row-name">{detail}</span>}
        <span className="model-row-meta">{extra}</span>
        <span className="model-row-provider">{choice.provider}</span>
      </button>
    );
  };

  return (
    <div className="model-picker">
      <div className="model-picker-bar">
        <input
          className="model-search"
          value={query}
          placeholder={`Search ${rows.length > 0 && !query ? rows.length : ''} models${browse ? '' : ', or type an id'}`.replace('  ', ' ')}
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
      {providers.length > 1 && (
        <div className="model-filter" role="tablist" aria-label="Provider">
          {[null, ...providers].map((p) => (
            <button key={p ?? 'all'} role="tab" aria-selected={only === p} className={only === p ? 'active' : ''} onClick={() => setOnly(p)}>
              {p ?? 'All'}
            </button>
          ))}
        </div>
      )}
      <p className="note">
        {catalog ? `Lists from the providers, updated ${agoText(oldest, nowMs)}.` : loading ? 'Loading models…' : ''}
        {failed.map((p) => ` ${p.provider}: ${p.error}`).join('')}
        {error && ` ${error}`}
      </p>

      <div className={`model-list${providers.length <= 1 ? ' one-provider' : ''}`} role="listbox" aria-label="Models">
        {typed && row(typed, typed.model, `Use this id on ${typed.provider}`, null, lockReason(models, typed))}
        {rows.slice(0, MAX_ROWS).map((r) =>
          row({ provider: r.provider, model: r.model }, r.model, r.name ?? null, r.context ? contextText(r.context) : null, lockReason(models, r)),
        )}
        {rows.length > MAX_ROWS && <p className="note">{rows.length - MAX_ROWS} more: narrow the search.</p>}
        {catalog && rows.length === 0 && !typed && <p className="note">No model matches.</p>}
        {!only &&
          cli.map((i) =>
            row(
              { provider: `cli:${i.id}`, model: i.driver },
              i.displayName,
              'CLI instance: new session with a history handoff',
              null,
              lockReason(models, { provider: `cli:${i.id}`, model: i.driver }) ?? (i.available ? null : `Unavailable: ${i.reason ?? ''}`),
            ),
          )}
      </div>
    </div>
  );
}
