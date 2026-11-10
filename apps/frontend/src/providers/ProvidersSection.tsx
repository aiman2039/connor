import { useEffect, useRef, useState } from 'react';

import { accountApi, keySource, logoutNote, type ProvidersView } from '../commands/accountCommands.js';
import { modelLabel } from '../api/agentModels.js';
import { describeError } from '../ui/toasts.js';

interface Props {
  /** `/login <provider>` focuses that provider's key field; `/providers` scrolls here. `n` changes per request. */
  focus: { provider: string | null; n: number } | null;
  /** A key was set or forgotten: the model lists change. */
  onChanged: () => void;
}

/** The Providers part of the agent settings: key sources, and `/login` / `/logout` keys
 * for this server process. A typed key goes to the server once and is cleared here; the
 * server never sends it back. */
export function ProvidersSection({ focus, onChanged }: Props) {
  const [view, setView] = useState<ProvidersView | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [saving, setSaving] = useState('');
  const fields = useRef<Record<string, HTMLInputElement | null>>({});
  const section = useRef<HTMLElement | null>(null);

  useEffect(() => {
    accountApi
      .providers()
      .then(setView)
      .catch((e) => setMessage({ text: describeError(e), bad: true }));
  }, [focus?.n]);

  // `/login <provider>` focuses its field once the rows are drawn.
  useEffect(() => {
    if (!focus || !view) return;
    section.current?.scrollIntoView?.({ block: 'nearest' });
    if (focus.provider) fields.current[focus.provider]?.focus();
  }, [focus?.n, view === null]);

  async function save(provider: string) {
    const key = drafts[provider] ?? '';
    // The field is cleared at once, whatever the answer.
    setDrafts((d) => ({ ...d, [provider]: '' }));
    setSaving(provider);
    try {
      setView(await accountApi.setKey(provider, key));
      setMessage({ text: `${provider} key set for this Connor process (memory only).`, bad: false });
      onChanged();
    } catch (e) {
      setMessage({ text: describeError(e), bad: true });
    } finally {
      setSaving('');
    }
  }

  async function forget(provider: string) {
    setSaving(provider);
    try {
      const had = view?.providers.find((p) => p.provider === provider)?.sessionKey ?? false;
      const after = await accountApi.clearKey(provider);
      setView(after);
      setMessage({ text: logoutNote(provider, had, after), bad: false });
      onChanged();
    } catch (e) {
      setMessage({ text: describeError(e), bad: true });
    } finally {
      setSaving('');
    }
  }

  return (
    <section ref={section} aria-label="Providers">
      <h3>Providers</h3>
      {!view && !message && <p className="muted">Loading providers…</p>}
      {view && (
        <table className="agent-center-table providers-table">
          <tbody>
            {view.providers.map((p) => (
              <tr key={p.provider}>
                <td className="mono">
                  {p.provider}
                  {p.displayName && p.displayName !== p.provider ? <span className="muted"> · {p.displayName}</span> : null}
                  {p.isDefault ? <span className="muted"> · default</span> : null}
                </td>
                <td>{p.available ? <span className="key-ok">{keySource(p)}</span> : <span className="muted">{keySource(p)}</span>}</td>
                <td>
                  <form
                    className="row provider-key-form"
                    onSubmit={(e) => {
                      e.preventDefault();
                      if ((drafts[p.provider] ?? '').trim()) void save(p.provider);
                    }}
                  >
                    <input
                      ref={(el) => {
                        fields.current[p.provider] = el;
                      }}
                      type="password"
                      autoComplete="off"
                      spellCheck={false}
                      value={drafts[p.provider] ?? ''}
                      placeholder="API key (this session)"
                      title={p.keyVar ? `Replaces ${p.keyVar} for this Connor process` : `The ${p.provider} key for this Connor process`}
                      aria-label={`${p.provider} API key`}
                      onChange={(e) => setDrafts((d) => ({ ...d, [p.provider]: e.target.value }))}
                    />
                    <button type="submit" className="sm primary" disabled={!!saving || !(drafts[p.provider] ?? '').trim()}>
                      Set key
                    </button>
                    {p.sessionKey && (
                      <button type="button" className="sm" disabled={!!saving} onClick={() => void forget(p.provider)}>
                        Forget
                      </button>
                    )}
                  </form>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {message && (
        <p className={message.bad ? 'bad' : 'muted'} role="status">
          {message.text}
        </p>
      )}
      <p className="muted">
        {view?.note ?? 'A /login key is kept in memory for this Connor process only.'} Server default:{' '}
        {view?.default ? <span className="mono">{modelLabel(view.default)}</span> : 'none (its provider has no key)'} · set with CONNOR_PROVIDER and CONNOR_MODEL.
      </p>
    </section>
  );
}
