import { api } from '../api/api.js';
import type { ConnectedProvider, ModelDescriptor, PendingBrowserOAuth, PendingDeviceOAuth } from '../api/types.js';
import { serverModelLabel } from '../agent/agentModels.js';
import { ProviderSetupCard } from './ProviderSetupCard.js';

interface Props {
  modelLabel: string;
  models: ModelDescriptor[];
  providers: ConnectedProvider[];
  browserOAuth: PendingBrowserOAuth | null;
  setBrowserOAuth: (value: PendingBrowserOAuth | null) => void;
  browserPasteCode: string;
  setBrowserPasteCode: (value: string) => void;
  deviceOAuth: PendingDeviceOAuth | null;
  setDeviceOAuth: (value: PendingDeviceOAuth | null) => void;
  refreshUsageAndProviders: () => Promise<void>;
  notifyError: (e: unknown) => void;
}

/** The Providers page: sign-in, connected providers and the model catalog. */
export function ProvidersTab({
  modelLabel,
  models,
  providers,
  browserOAuth,
  setBrowserOAuth,
  browserPasteCode,
  setBrowserPasteCode,
  deviceOAuth,
  setDeviceOAuth,
  refreshUsageAndProviders,
  notifyError,
}: Props) {
  return (
    <div className="page">
      <div className="page-head">
        <h1>Providers</h1>
        <p>Connect a provider with a browser sign-in or an API key.</p>
      </div>

      <div className="grid-2">
        <ProviderSetupCard
          name="OpenAI"
          placeholder="OpenAI API key"
          actions={[
            { label: 'Sign in with browser', onClick: () => void api.startBrowserOAuth('openai').then(setBrowserOAuth).catch((e) => notifyError(e)) },
            { label: 'Use a device code', onClick: () => void api.startDeviceOAuth('openai').then(setDeviceOAuth).catch((e) => notifyError(e)) },
          ]}
          onSaveKey={(key) => void api.connectApiKey('openai', key).then(() => refreshUsageAndProviders()).catch((e) => notifyError(e))}
        />
        <ProviderSetupCard
          name="Anthropic"
          placeholder="Anthropic API key"
          actions={[
            { label: 'Sign in with browser', onClick: () => void api.startBrowserOAuth('anthropic').then(setBrowserOAuth).catch((e) => notifyError(e)) },
          ]}
          onSaveKey={(key) => void api.connectApiKey('anthropic', key).then(() => refreshUsageAndProviders()).catch((e) => notifyError(e))}
        />
      </div>

      {(browserOAuth || deviceOAuth) && (
        <div className="card">
          {browserOAuth && (
            <div className="callout">
              <button className="icon ghost callout-close" aria-label="Dismiss sign-in" onClick={() => setBrowserOAuth(null)}>×</button>
              <p className="note">Open the authorization URL:</p>
              <a href={browserOAuth.authorizeUrl} target="_blank" rel="noreferrer">
                {browserOAuth.authorizeUrl.slice(0, 64)}…
              </a>
              <div className="inline-form">
                <input
                  value={browserPasteCode}
                  placeholder="Paste code (or code#state for Claude)…"
                  onChange={(e) => setBrowserPasteCode(e.target.value)}
                />
                <button
                  className="primary"
                  onClick={() => {
                    void api
                      .completeBrowserOAuth(browserOAuth.sessionId, browserPasteCode)
                      .then(() => {
                        setBrowserOAuth(null);
                        setBrowserPasteCode('');
                        void refreshUsageAndProviders();
                      })
                      .catch((e) => notifyError(e));
                  }}
                >
                  Exchange
                </button>
              </div>
            </div>
          )}

          {deviceOAuth && (
            <div className="callout">
              <button className="icon ghost callout-close" aria-label="Dismiss sign-in" onClick={() => setDeviceOAuth(null)}>×</button>
              <p className="note">
                Visit{' '}
                <a href={deviceOAuth.verificationUri} target="_blank" rel="noreferrer">
                  {deviceOAuth.verificationUri}
                </a>{' '}
                and enter code <b>{deviceOAuth.userCode}</b>
              </p>
              <button
                onClick={() =>
                  api
                    .pollDeviceOAuth(deviceOAuth.sessionId)
                    .then((r) => {
                      if (r.status === 'authorized') {
                        setDeviceOAuth(null);
                        void refreshUsageAndProviders();
                      }
                    })
                    .catch((e) => notifyError(e))
                }
              >
                Poll approval
              </button>
            </div>
          )}
        </div>
      )}

      <div className="card">
        <h3>Connected providers</h3>
        <p className="note">
          Server model: <code>{serverModelLabel(modelLabel) || 'checking…'}</code>, set with CONNOR_PROVIDER and CONNOR_MODEL at startup
          {modelLabel && !models.some((m) => m.id === serverModelLabel(modelLabel)) ? '. It is not in the catalog below.' : '.'}
        </p>
        {providers.length === 0 ? (
          <p className="note">No custom credentials connected yet.</p>
        ) : (
          <table className="data-table">
            <thead>
              <tr>
                <th>Provider</th>
                <th>Endpoint</th>
                <th>Auth</th>
                <th>Account</th>
                <th>Status</th>
              </tr>
            </thead>
            <tbody>
              {providers.map((p) => (
                <tr key={p.id}>
                  <td>{p.provider}</td>
                  <td>{p.endpoint}</td>
                  <td>{p.authKind}</td>
                  <td>{p.accountId ?? '—'}</td>
                  <td>{p.status}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="card">
        <h3>Catalog models</h3>
        <table className="data-table">
          <thead>
            <tr>
              <th>Model</th>
              <th>Provider</th>
              <th>Name</th>
              <th>Context</th>
            </tr>
          </thead>
          <tbody>
            {models.map((m) => (
              <tr key={m.id}>
                <td>
                  <code>{m.id}</code>
                </td>
                <td>{m.provider}</td>
                <td>{m.name}</td>
                <td>{m.contextWindow.toLocaleString()} tokens</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}
