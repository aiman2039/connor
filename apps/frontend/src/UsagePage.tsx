import { serverModelLabel } from './agentModels.js';
import { displayScope } from './chartView.js';
import type { UsageLogEntry } from './types.js';

interface Props {
  totals: Record<string, number>;
  logs: readonly UsageLogEntry[];
}

const fmt = (n: number | undefined) => (n ?? 0).toLocaleString();

/** Token audit per scoped turn. All token figures are server estimates. */
export function UsagePage({ totals, logs }: Props) {
  const widest = Math.max(1, ...logs.map((l) => l.inputTokens));
  return (
    <div className="page">
      <div className="page-head page-head-row">
        <div>
          <h1>Usage</h1>
          <p>Tokens per scoped turn and the rules injected into each context.</p>
        </div>
        <span className="estimate-note" title="Input is the prompt length divided by 4. Cached is 75% of input. Output is a fixed value.">
          Figures are estimates
        </span>
      </div>

      <div className="usage-stats">
        <div>
          <span>Turns</span>
          <b>{fmt(totals.requests)}</b>
        </div>
        <div>
          <span>Input tokens</span>
          <b>~{fmt(totals.inputTokens)}</b>
        </div>
        <div>
          <span>Cached tokens</span>
          <b>~{fmt(totals.cachedTokens)}</b>
        </div>
        <div>
          <span>Output tokens</span>
          <b>~{fmt(totals.outputTokens)}</b>
        </div>
      </div>

      <div className="usage-table-wrap">
        <div className="usage-key">
          <span><i className="usage-cached" />Cached</span>
          <span><i className="usage-new" />New input</span>
        </div>
        <table className="data-table usage-table">
          <thead>
            <tr>
              <th>Scope</th>
              <th>Model</th>
              <th>Injected</th>
              <th>Input</th>
              <th className="num">Input</th>
              <th className="num">Cached</th>
              <th className="num">Output</th>
            </tr>
          </thead>
          <tbody>
            {logs.map((log) => {
              const cachedShare = log.inputTokens ? (log.cachedTokens / log.inputTokens) * 100 : 0;
              return (
                <tr key={log.id}>
                  <td>{displayScope(log.scopeFolder)}</td>
                  <td title={`Source: ${log.source}`}>
                    {log.model === 'unavailable' ? <span className="usage-no-model">Model unavailable</span> : <code>{serverModelLabel(log.model)}</code>}
                  </td>
                  <td className="mono">{log.injectedAgentsFiles.length > 0 ? log.injectedAgentsFiles.join(' → ') : 'root rules only'}</td>
                  <td className="usage-bar-cell">
                    <div className="usage-bar" style={{ width: `${(log.inputTokens / widest) * 100}%` }}>
                      <i className="usage-cached" style={{ width: `${cachedShare}%` }} />
                      <i className="usage-new" style={{ width: `${100 - cachedShare}%` }} />
                    </div>
                  </td>
                  <td className="num">{fmt(log.inputTokens)}</td>
                  <td className="num">{fmt(log.cachedTokens)}</td>
                  <td className="num">{fmt(log.outputTokens)}</td>
                </tr>
              );
            })}
            {logs.length === 0 && (
              <tr>
                <td colSpan={7} className="note">
                  No turns recorded yet. Run a scoped chat turn to fill this log.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
