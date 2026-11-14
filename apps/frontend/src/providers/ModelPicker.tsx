import { useEffect, useMemo, useState } from 'react';

import { api } from '../api/api.js';
import { agoText, catalogRows, contextText, customModel, lockReason, sameModel } from '../api/agentModels.js';
import type { ModelCatalogReply } from '../api/generated.js';
import type { AgentModelChoice, AgentModels } from '../api/types.js';
import { accountApi, type ProviderView } from '../commands/accountCommands.js';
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
  /** Every API provider with its key state at first (tests); absent = loaded from the server. */
  accounts?: PickerAccount[];
  nowMs?: number;
  /** A dialog's picker: choosing a CLI provider also picks its CLI default, so the
   *  dialog's Start uses the provider that shows as chosen. */
  pickCli?: boolean;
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

/** What the picker needs of an API provider: its key variable and whether it has a key. */
export type PickerAccount = Pick<ProviderView, 'provider' | 'keyVar' | 'available'>;

/** How an API provider is paid for. */
function apiBilling(provider: string): string {
  return provider.startsWith('openrouter') ? 'OpenRouter API key, billed per token by OpenRouter' : `${provider.split(':')[0]} API key, billed per token`;
}

/** What to do to use an API provider that has no key. */
export function noKeyHelp(account: PickerAccount): string {
  const variable = account.keyVar ? `set ${account.keyVar} in the environment and start Connor again, or ` : '';
  return `No key. To use ${account.provider}: ${variable}enter a key under Providers on the Providers page (or \`/login ${account.provider}\`).`;
}

/** The providers to choose from: each API account with a key, then each API provider
 * without one (shown off, with what to do), then each CLI instance. */
export function pickerProviders(
  catalog: Pick<ModelCatalogReply, 'providers'> | null,
  models: Pick<AgentModels, 'instances'> | null,
  accounts: readonly PickerAccount[] = [],
): PickerProvider[] {
  const keyed = (catalog?.providers ?? []).filter((p) => !p.provider.startsWith('cli:')).map((p) => ({
    id: p.provider,
    label: p.provider,
    billing: apiBilling(p.provider),
    cli: false,
    off: null as string | null,
  }));
  const noKey = accounts
    .filter((a) => !a.available && !a.provider.startsWith('cli:') && !keyed.some((p) => p.id === a.provider))
    .map((a) => ({ id: a.provider, label: a.provider, billing: apiBilling(a.provider), cli: false, off: noKeyHelp(a) }));
  const api = [...keyed, ...noKey];
  const cli = (models?.instances ?? []).map((i) => ({
    id: `cli:${i.id}`,
    label: i.displayName,
    billing: `Your ${i.displayName} CLI login (its plan or subscription)`,
    cli: true,
    off: i.available ? null : `Unavailable: ${i.reason ?? ''}`,
  }));
  return [...api, ...cli];
}

/** What choosing CLI provider `p` picks in a dialog: its CLI default, unless it is off,
 *  already the current provider or locked away by the managed settings. */
export function cliDefaultPick(p: Pick<PickerProvider, 'id' | 'cli' | 'off'>, models: AgentModels | null, current: AgentModelChoice): AgentModelChoice | null {
  if (!p.cli || p.off || current.provider === p.id) return null;
  const instance = (models?.instances ?? []).find((i) => `cli:${i.id}` === p.id);
  if (!instance) return null;
  const choice = { provider: p.id, model: instance.driver };
  return lockReason(models, choice) ? null : choice;
}

/** Pick a provider first (how the model is paid for), then one of its models. A provider's
 * models come from its own list, cached a day by the server; an id the list lacks can be
 * typed. A CLI instance has no list: it runs the model its CLI is set to. */
export function ModelPicker({ current, models, locked, onPick, initial, accounts: initialAccounts, nowMs = Date.now(), pickCli = false }: Props) {
  const [catalog, setCatalog] = useState<ModelCatalogReply | null>(initial ?? null);
  const [accounts, setAccounts] = useState<PickerAccount[]>(initialAccounts ?? []);
  const [query, setQuery] = useState('');
  const [chosen, setChosen] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  /** The CLI instance whose models are being read. */
  const [probing, setProbing] = useState<string | null>(null);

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
  /** Starts the CLI's adapter once to read the models it offers (no prompt is sent). */
  const probe = async (providerId: string) => {
    setProbing(providerId);
    setError('');
    try {
      const entry = await api.refreshCliModels(providerId.slice('cli:'.length));
      setCatalog((c) => ({ providers: [...(c?.providers ?? []).filter((p) => p.provider !== entry.provider), entry] }));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setProbing(null);
    }
  };
  useEffect(() => {
    if (!initial) void load(false);
    // Loads once; Refresh fetches again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // A key set or forgotten changes `models`: read the key states and the lists again.
  const keyed = (models?.providers ?? []).join(',');
  useEffect(() => {
    if (initial) return;
    let live = true;
    accountApi
      .providers()
      .then((view) => {
        if (live) setAccounts(view.providers);
      })
      .catch(() => undefined);
    if (catalog) void load(false);
    return () => {
      live = false;
    };
    // `catalog` and `load` are not dependencies: only a change of the keyed providers reloads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [keyed]);

  const browse = !onPick;
  const providers = pickerProviders(catalog, models, accounts);
  const provider = providers.find((p) => p.id === (chosen ?? current.provider)) ?? providers[0] ?? null;
  const entry = catalog?.providers.find((p) => p.provider === provider?.id);
  const instance = provider?.cli ? (models?.instances ?? []).find((i) => `cli:${i.id}` === provider.id) : undefined;
  const cliDriver = instance?.driver;
  const rows = useMemo(
    () => (provider ? catalogRows(catalog, current.provider === provider.id && !(provider.cli && current.model === cliDriver) ? current : null, query, provider.id) : []),
    [catalog, current.provider, current.model, query, provider?.id, cliDriver],
  );
  const typed = !browse && provider && !provider.cli && query.trim() && !rows.some((r) => r.model === query.trim()) ? customModel(provider.id, query) : null;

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
                const choice = pickCli && !locked ? cliDefaultPick(p, models, current) : null;
                if (choice) onPick?.(choice);
              }}
            >
              <span className="model-provider-name">{p.label}</span>
              <span className="model-provider-billing">{p.off ? (p.cli ? 'Unavailable: hover for why' : 'No key: select to see how to add one') : p.billing}</span>
            </button>
          );
        })}
        {providers.length === 0 && <p className="note">{loading ? 'Loading providers…' : 'No provider has a key or a CLI instance.'}</p>}
      </div>

      {provider && !provider.cli && provider.off && (
        <>
          <div className="model-step">2 · Add a key for {provider.label}</div>
          <p className="note bad">{provider.off}</p>
        </>
      )}

      {provider && !provider.cli && !provider.off && (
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
          <div className="model-step">2 · Model on {provider.label}</div>
          {provider.off && <p className="note bad">{provider.off}</p>}
          <div className="model-picker-bar">
            {entry && entry.models.length > 0 && (
              <input className="model-search" value={query} placeholder={`Search ${entry.models.length} ${provider.label} models`} aria-label="Search models" onChange={(e) => setQuery(e.target.value)} />
            )}
            <button className="sm" disabled={!!probing || !!provider.off} title="Start the CLI once to read the models it offers (no prompt is sent)" onClick={() => void probe(provider.id)}>
              {probing === provider.id ? 'Reading models…' : entry ? '↻ Refresh models' : 'Load models'}
            </button>
          </div>
          <p className="note">
            {entry?.fetchedMs !== undefined ? `Read from ${provider.label}, ${agoText(entry.fetchedMs, nowMs)}. ` : 'Load models asks the CLI which models it offers. '}
            A thread with history starts a new session there, seeded with a short handoff.
            {error && ` ${error}`}
          </p>
          <div className="model-list" role="listbox" aria-label={`${provider.label} models`}>
            {row({ provider: provider.id, model: instance.driver }, 'CLI default', 'Whatever model the CLI is set to', null, lockReason(models, { provider: provider.id, model: instance.driver }) ?? provider.off)}
            {rows.slice(0, MAX_ROWS).map((r) => row({ provider: r.provider, model: r.model }, r.model, r.name ?? null, null, lockReason(models, r) ?? provider.off))}
            {entry && entry.models.length > 0 && rows.length === 0 && <p className="note">No model matches.</p>}
          </div>
        </>
      )}
    </div>
  );
}
