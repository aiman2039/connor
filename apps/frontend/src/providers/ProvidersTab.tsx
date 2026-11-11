import type { AgentModels } from '../api/types.js';
import { initialModel, quotaText } from '../api/agentModels.js';
import { ModelPicker } from './ModelPicker.js';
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
        <h3>Models</h3>
        <p className="note">Every model your keys open, from each provider's own list. A thread picks one with its model chip.</p>
        <ModelPicker current={initialModel(models) ?? { provider: '', model: '' }} models={models} locked />
      </div>
    </div>
  );
}
