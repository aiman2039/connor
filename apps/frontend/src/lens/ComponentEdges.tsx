import { useState, type ReactNode } from 'react';

import type { EdgeMark, FlowEdge } from '../api/types.js';
import { MARKS, neighborEdges, notInSpec, runtimePairs, type NeighborEdge } from './marks.js';

/** Short chip names of the marks. */
const CHIP: Record<EdgeMark, string> = { declared: 'spec', code: 'code', runtime: 'runtime' };

interface Props {
  /** The selected component card. */
  id: string;
  /** Code edges plus the declared `uses` and flow steps. */
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'marks'>[];
  /** The imported runtime trace; null when none is loaded. */
  runtimeSeen: readonly { from: string; to: string }[] | null;
  titleOf: (id: string) => string;
  folderOf: (id: string) => string | undefined;
  /** The cards on screen, so a pair seen only at runtime is listed too. */
  cards?: readonly string[];
  onSelectEdge: (from: string, to: string) => void;
  /** The action that declares `from uses to` (a reviewed diff); none outside the app. */
  declare?: (from: string, to: string) => ReactNode;
  /** The calls behind an edge in code (`Show calls`); none outside the app. */
  calls?: (from: string, to: string) => ReactNode;
}

function Chips({ marks }: { marks: ReadonlySet<EdgeMark> }) {
  return (
    <span className="edge-mark-list">
      {MARKS.filter(({ mark }) => marks.has(mark)).map(({ mark, hint }) => (
        <span key={mark} className="status edge-mark mark-on" title={hint}>
          {CHIP[mark]}
        </span>
      ))}
    </span>
  );
}

function EdgeRows({ title, list, out, props }: { title: string; list: NeighborEdge[]; out: boolean; props: Props }) {
  if (list.length === 0) return null;
  return (
    <div className="component-edge-group">
      <h5>
        {title} <span className="muted">{list.length}</span>
      </h5>
      <ul className="component-edge-list">
        {list.map((n) => (
          <li key={n.other}>
            <button className="linkish" onClick={() => (out ? props.onSelectEdge(props.id, n.other) : props.onSelectEdge(n.other, props.id))}>
              {props.titleOf(n.other)}
            </button>
            <Chips marks={n.marks} />
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Component inspector section: the edges out of and into the card with where each is
 *  known from, and the edges not in the spec with `Declare`. Amber, never red: a mark is
 *  not a finding. Nothing for a card with no marked edges. */
export function ComponentEdges(props: Props) {
  const [shown, setShown] = useState<string | null>(null);
  const { dependsOn, usedBy } = neighborEdges(props.edges, props.id, runtimePairs(props.runtimeSeen), props.folderOf, props.cards);
  if (dependsOn.length === 0 && usedBy.length === 0) return null;
  const gaps = [...notInSpec(dependsOn).map((n) => ({ from: props.id, to: n.other, n })), ...notInSpec(usedBy).map((n) => ({ from: n.other, to: props.id, n }))];
  return (
    <div className="inspector-section component-edges">
      <h4>Dependencies</h4>
      {gaps.length > 0 && (
        <div className="not-in-spec">
          <b>
            {gaps.length} edge{gaps.length === 1 ? '' : 's'} not in the spec
          </b>
          <ul>
            {gaps.map(({ from, to, n }) => {
              const fromFolder = props.folderOf(from);
              const toFolder = props.folderOf(to);
              const key = `${from}→${to}`;
              const inCode = n.marks.has('code');
              return (
                <li key={key}>
                  <div className="not-in-spec-row">
                    <span>
                      {props.titleOf(from)} → {props.titleOf(to)}
                      <span className="muted"> · {inCode ? 'in code' : 'seen at runtime only'}</span>
                    </span>
                    <span className="row">
                      {props.calls && inCode && (
                        <button aria-expanded={shown === key} onClick={() => setShown((k) => (k === key ? null : key))}>
                          {shown === key ? 'Hide calls' : 'Show calls'}
                        </button>
                      )}
                      {props.declare && fromFolder && toFolder && props.declare(fromFolder, toFolder)}
                    </span>
                  </div>
                  {props.calls && inCode && shown === key && props.calls(from, to)}
                </li>
              );
            })}
          </ul>
        </div>
      )}
      <EdgeRows title="Depends on" list={dependsOn} out props={props} />
      <EdgeRows title="Used by" list={usedBy} out={false} props={props} />
    </div>
  );
}
