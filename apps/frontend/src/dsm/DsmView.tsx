import { useMemo, useState } from 'react';

import { Select } from '../ui/Select.js';
import { hasLayers, layerModel } from '../layers/layers.js';
import type { CheckResponse, FlowEdge, FlowNode } from '../api/types.js';
import { buildDsm, cellKey, instabilityText, isDependency, legendKey, rowNames, stateCounts, type DsmCell, type DsmOrder, type LegendKey } from './dsm.js';

interface Props {
  /** Components graph (all components, not one drill level). */
  nodes: readonly FlowNode[];
  edges: readonly FlowEdge[];
  check: CheckResponse | null;
  checking: boolean;
  onRunCheck: () => void;
  onOpenFile: (path: string, line: number) => void;
  /** Leaves the matrix and selects the component on the chart. */
  onOpenOnChart: (folder: string) => void;
  onClose: () => void;
}

const STATE_TEXT: Record<LegendKey, string> = {
  ok: 'declared',
  undeclared: 'undeclared',
  unexposed: 'symbol not exposed',
  forbidden: 'forbidden',
  unused: 'declared, unused',
  cycle: 'in a cycle',
  excepted: 'allowed',
  invalid: 'invalid uses',
  unchecked: 'unchecked',
  code: 'code only',
  inferred: 'not counted by check',
};

const LEGEND: LegendKey[] = ['ok', 'undeclared', 'unexposed', 'forbidden', 'unused', 'cycle', 'excepted', 'invalid', 'unchecked', 'code', 'inferred'];

/** Dependency structure matrix: row uses column. Counts are symbols that cross. */
export function DsmView({ nodes, edges, check, checking, onRunCheck, onOpenFile, onOpenOnChart, onClose }: Props) {
  const [order, setOrder] = useState<DsmOrder>('topological');
  const [picked, setPicked] = useState<string | null>(null);
  const [hover, setHover] = useState<{ row: number; col: number } | null>(null);
  const dsm = useMemo(() => buildDsm(nodes, edges, check, order), [nodes, edges, check, order]);
  const counts = useMemo(() => stateCounts(dsm), [dsm]);
  const names = useMemo(() => rowNames(dsm.folders), [dsm]);
  const pickedCell = picked ? (dsm.cells.get(picked) ?? null) : null;
  const index = new Map(dsm.folders.map((f, i) => [f, i]));

  return (
    <div className="dsm" data-testid="dsm-view">
      <div className="dsm-bar">
        <button className="icon ghost" title="Back to the chart" aria-label="Close matrix" onClick={onClose}>
          ✕
        </button>
        <strong>Dependency matrix</strong>
        <span className="muted">{dsm.folders.length} components · row uses column</span>
        <Select<DsmOrder>
          value={order}
          aria-label="Row order"
          title="Row order"
          options={[
            { value: 'topological', label: 'Order: dependencies first', hint: 'Edges above the diagonal show cycles' },
            { value: 'layer', label: 'Order: layer', hint: 'Bottom layer first, from the spec layers; a cell above the diagonal goes up', disabled: !hasLayers(layerModel(check?.specs ?? [])) },
            { value: 'name', label: 'Order: name' },
            { value: 'instability', label: 'Order: instability' },
          ]}
          onChange={setOrder}
        />
        {!check && (
          <button onClick={onRunCheck} disabled={checking} title="Run connor check to color cells by the spec">
            {checking ? 'Checking…' : 'Color by spec'}
          </button>
        )}
        <span className="dsm-legend">
          {LEGEND.filter((s) => counts.has(s)).map((s) => (
            <span key={s} className={`dsm-key ${s === 'inferred' ? 'dsm-code dsm-inferred' : `dsm-${s}`}`}>
              {STATE_TEXT[s]} {counts.get(s)}
            </span>
          ))}
        </span>
      </div>
      <div className="dsm-scroll">
        <table className="dsm-table">
          <thead>
            <tr>
              <th className="dsm-corner" scope="col">
                #
              </th>
              <th className="dsm-corner dsm-name" scope="col">
                Component
              </th>
              {dsm.folders.map((f, i) => (
                <th key={f} scope="col" className={`dsm-col${hover?.col === i ? ' dsm-hot' : ''}`} title={f}>
                  {i + 1}
                </th>
              ))}
              <th scope="col" className="dsm-metric" title="Components that use this one">
                In
              </th>
              <th scope="col" className="dsm-metric" title="Components this one uses">
                Out
              </th>
              <th scope="col" className="dsm-metric" title="Instability: Out / (In + Out)">
                I
              </th>
            </tr>
          </thead>
          <tbody>
            {dsm.folders.map((from, row) => {
              const m = dsm.metrics.get(from)!;
              return (
                <tr key={from} className={hover?.row === row ? 'dsm-hot' : ''}>
                  <th scope="row" className="dsm-num">
                    {row + 1}
                  </th>
                  <th scope="row" className={`dsm-name${dsm.cyclic.has(from) ? ' dsm-cyclic' : ''}`} title={from}>
                    <button className="linkish" onClick={() => onOpenOnChart(from)} title={`Show ${from} on the chart`}>
                      {names.get(from)}
                    </button>
                  </th>
                  {dsm.folders.map((to, col) => {
                    const key = cellKey(from, to);
                    const c = dsm.cells.get(key);
                    if (row === col) return <td key={to} className="dsm-diag" />;
                    if (!c) return <td key={to} onMouseEnter={() => setHover({ row, col })} onMouseLeave={() => setHover(null)} />;
                    const up = (order === 'topological' || order === 'layer') && col > row && isDependency(c);
                    return (
                      <td
                        key={to}
                        className={`dsm-cell dsm-${c.state}${up ? ' dsm-up' : ''}${c.inferred ? ' dsm-inferred' : ''}${picked === key ? ' dsm-picked' : ''}`}
                        title={cellTitle(c)}
                        onMouseEnter={() => setHover({ row, col })}
                        onMouseLeave={() => setHover(null)}
                        onClick={() => setPicked(picked === key ? null : key)}
                      >
                        {c.count > 0 ? c.count : '·'}
                      </td>
                    );
                  })}
                  <td className="dsm-metric">{m.fanIn}</td>
                  <td className="dsm-metric">{m.fanOut}</td>
                  <td className="dsm-metric">{instabilityText(m)}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {pickedCell && (
        <div className="dsm-detail" role="region" aria-label="Cell details">
          <span className={`status overlay-${pickedCell.state === 'code' ? 'used' : pickedCell.state}`}>{stateText(pickedCell)}</span>
          <span>
            <strong>{index.get(pickedCell.from)! + 1}</strong> {pickedCell.from} → <strong>{index.get(pickedCell.to)! + 1}</strong> {pickedCell.to}
          </span>
          <span className="muted">{pickedCell.count > 0 ? `${pickedCell.count} symbol(s): ${pickedCell.labels.join('; ')}` : 'no direct code reference'}</span>
          {pickedCell.evidence && (
            <button className="linkish" onClick={() => openEvidence(pickedCell.evidence!, onOpenFile)}>
              {pickedCell.evidence}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/** An import-name or HTTP match is not a checked dependency; say so. */
function stateText(c: DsmCell): string {
  return STATE_TEXT[legendKey(c)];
}

function cellTitle(c: DsmCell): string {
  const head = `${c.from} → ${c.to}: ${stateText(c)}`;
  return c.count > 0 ? `${head}, ${c.count} symbol(s)\n${c.labels.join('\n')}` : head;
}

/** Opens `path:line` evidence. */
function openEvidence(evidence: string, open: (path: string, line: number) => void) {
  const at = evidence.lastIndexOf(':');
  const line = Number(evidence.slice(at + 1));
  if (at > 0 && Number.isFinite(line)) open(evidence.slice(0, at), line);
  else open(evidence, 1);
}
