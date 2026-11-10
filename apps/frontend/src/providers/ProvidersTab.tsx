import type { AgentModels } from '../api/types.js';
import { quotaText, sameModel } from '../api/agentModels.js';
import { ProvidersSection } from './ProvidersSection.js';

interface Props {
  /** `GET /api/agent/models`; null until it loads. */
  models: AgentModels | null;
  /** A key was set or forgotten: the model list changes. */
  onChanged: () => void;
}

/** The Providers page: where each key comes from and the models those keys open. */
export function ProvidersTab({ models, onChanged }: Props) {
  return (
    <div className="page">
      <div className="page-head">
        <h1>Providers</h1>
        <p>Agent models use a key from the environment or a /login key set here.</p>
      </div>

      <div className="card">
        <ProvidersSection focus={null} onChanged={onChanged} />
      </div>

      {models?.defaultError && <p className="note">Default provider: {models.defaultError}</p>}
      {models?.instances && models.instances.length > 0 && (
        <div className="card">
          <h3>CLI instances</h3>
          <table className="data-table">
            <thead>
              <tr>
                <th>Instance</th>
                <th>Quota (as the adapter reported it)</th>
              </tr>
            </thead>
            <tbody>
              {models.instances.map((i) => (
                <tr key={i.id}>
                  <td>
                    <code>cli:{i.id}</code>
                    {models.defaultProvider === `cli:${i.id}` ? <span className="note"> · default</span> : null}
                  </td>
                  <td>{quotaText(i.quota)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <div className="card">
        <h3>Available models</h3>
        {!models && <p className="note">Loading models…</p>}
        {models && models.available.length === 0 && <p className="note">No provider has a key, so no model is available.</p>}
        {models && models.available.length > 0 && (
          <table className="data-table">
            <thead>
              <tr>
                <th>Provider</th>
                <th>Model</th>
              </tr>
            </thead>
            <tbody>
              {models.available.map((m) => (
                <tr key={`${m.provider}|${m.model}`}>
                  <td>{m.provider}</td>
                  <td>
                    <code>{m.model}</code>
                    {sameModel(m, models.default) ? <span className="note"> · default</span> : null}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
