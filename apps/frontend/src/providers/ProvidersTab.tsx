import type { AgentModelChoice, AgentModels } from '../api/types.js';
import { initialModel, modelLabel, quotaText } from '../api/agentModels.js';
import { ModelPicker } from './ModelPicker.js';
import { ProvidersSection } from './ProvidersSection.js';

/** The thread the page picks a model for. */
export interface PickFor {
  title: string;
  current: AgentModelChoice;
  /** No pick now (a run, a pending request); the reason. */
  locked: string | null;
  onPick: (choice: AgentModelChoice) => void;
}

interface Props {
  /** `GET /api/agent/models`; null until it loads. */
  models: AgentModels | null;
  /** A key was set or forgotten: the model list changes. */
  onChanged: () => void;
  /** The open thread; null = browse only, the server default marked. */
  thread: PickFor | null;
  /** `/login` or `/providers <name>`: the provider row to show. */
  focus?: { provider: string | null; n: number } | null;
}

/** Providers and models: the keys, the CLI instances, and the model of the open thread
 * (provider first, then a model). The Providers page and the model chip show this same
 * page. */
export function ProvidersTab({ models, onChanged, thread, focus = null }: Props) {
  return (
    <div className="page">
      <div className="page-head">
        <h1>Providers and models</h1>
        {thread ? (
          <p>
            Model of <b>{thread.title}</b>: <span className="agent-model-chip">{modelLabel(thread.current)}</span>. Switch between turns; the history goes to the new
            model as it is.{thread.locked ? ` ${thread.locked}` : ''}
          </p>
        ) : (
          <p>No thread is open: the list shows what your keys and CLI instances open; the server default is marked.</p>
        )}
      </div>

      <div className="card">
        <h3>Model</h3>
        {(models?.locks ?? []).map((l) => (
          <p key={l.key} className="note">
            <span className="mono">
              {l.key} = {l.value}
            </span>
            : {l.reason}
          </p>
        ))}
        {thread ? (
          <ModelPicker current={thread.current} models={models} locked={!!thread.locked} onPick={thread.onPick} />
        ) : (
          <ModelPicker current={initialModel(models) ?? { provider: '', model: '' }} models={models} locked />
        )}
      </div>

      <div className="card">
        <ProvidersSection focus={focus} onChanged={onChanged} />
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
    </div>
  );
}
