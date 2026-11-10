import { useEffect, useMemo, useState } from 'react';
import { BaseEdge, EdgeLabelRenderer, Handle, MarkerType, Position, ReactFlow, type Edge, type EdgeProps, type Node, type NodeProps } from '@xyflow/react';

import { api } from '../api/api.js';
import type { CheckResponse, SpecMachine } from '../api/types.js';
import { layoutBoxes } from '../chart/layout.js';
import { roundedPath, type Point } from '../chart/overviewLayout.js';
import { publishPhase, useLivePhase } from './livePhase.js';
import { liveMarks, machineModel, machineSummary, type MachineEvent, type MachineState, type TransitionVerdict } from './machineView.js';

interface Props {
  component: string;
  machine: SpecMachine;
  check: CheckResponse;
  onOpenFile: (path: string, line: number) => void;
  onClose: () => void;
}

const VERDICT_TEXT: Record<TransitionVerdict, string> = {
  proven: 'in the code table',
  violated: 'differs from the code (C0016)',
  open: 'open',
  excepted: 'allowed',
  unchecked: 'not checked',
};

const STATE_HEIGHT = 40;
const stateWidth = (id: string) => Math.max(110, id.length * 8 + 40);
const LINE_HEIGHT = 16;
const labelSize = (events: readonly MachineEvent[]) => ({
  text: events.map((e) => e.event).join('\n'),
  width: Math.max(...events.map((e) => e.event.length * 7 + 14)),
  height: events.length * LINE_HEIGHT + 6,
});

interface StateData {
  state: MachineState;
  live: boolean;
  [key: string]: unknown;
}

function StateNode({ data }: NodeProps) {
  const { state, live } = data as StateData;
  return (
    <div
      className={`machine-state${state.terminal ? ' terminal' : ''}${live ? ' live' : ''}`}
      style={{ width: stateWidth(state.id), height: STATE_HEIGHT }}
      title={`${state.id}${state.initial ? ' (initial)' : ''}${state.terminal ? ' (terminal)' : ''}${live ? ' · current phase of the open thread' : ''}`}
    >
      <Handle type="target" position={Position.Left} />
      {state.initial && <span className="machine-start" aria-label="initial state" />}
      <span>{state.id}</span>
      <Handle type="source" position={Position.Right} />
    </div>
  );
}

interface EdgeData {
  points: Point[];
  label: Point | null;
  events: MachineEvent[];
  verdict: TransitionVerdict;
  live: boolean;
  open: (line: number) => void;
  [key: string]: unknown;
}

function TransitionEdge({ data, markerEnd, style }: EdgeProps) {
  const d = data as EdgeData;
  return (
    <>
      <BaseEdge path={roundedPath(d.points)} markerEnd={markerEnd} style={style} />
      {d.label && (
        <EdgeLabelRenderer>
          <div
            className={`machine-label verdict-${d.verdict}${d.live ? ' live' : ''}`}
            style={{ transform: `translate(-50%, -50%) translate(${d.label.x}px, ${d.label.y}px)` }}
          >
            {d.events.map((e) => (
              <button
                key={e.line}
                className={`linkish verdict-${e.verdict}`}
                title={`${e.event}: ${VERDICT_TEXT[e.verdict]}${e.detail ? `: ${e.detail}` : ''} · open .connor.md:${e.line}`}
                onClick={() => d.open(e.line)}
              >
                {e.event}
              </button>
            ))}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
}

const NODE_TYPES = { state: StateNode };
const EDGE_TYPES = { transition: TransitionEdge };
const COLOR: Record<TransitionVerdict, string> = {
  proven: 'var(--ok)',
  violated: 'var(--danger)',
  open: 'var(--warn)',
  excepted: 'var(--warn)',
  unchecked: 'var(--faint)',
};

type Layout = Awaited<ReturnType<typeof layoutBoxes>>;

/** One `machine` block as a state diagram: transitions colored by their verdict, the
 *  invariants with their C0017 result, and the live phase of the open thread. */
export function MachineDiagram({ component, machine, check, onOpenFile, onClose }: Props) {
  const model = useMemo(
    () => machineModel(component, machine, check.claims, check.diagnostics, check.exceptions),
    [component, machine, check],
  );
  const [layout, setLayout] = useState<Layout | null>(null);
  const live = useLivePhase();
  const marks = liveMarks(model, live.view);
  const specFile = component === '.' ? '.connor.md' : `${component}/.connor.md`;

  useEffect(() => {
    let stale = false;
    void layoutBoxes(
      model.states.map((s) => ({ id: s.id, width: stateWidth(s.id), height: STATE_HEIGHT })),
      model.edges.map((e) => ({ id: e.id, from: e.from, to: e.to, label: labelSize(e.events) })),
    ).then((next) => {
      if (!stale) setLayout(next);
    });
    return () => {
      stale = true;
    };
  }, [model]);

  // The open thread's saved phase, until its run sends `phase` events.
  useEffect(() => {
    const id = live.threadId;
    if (!id || live.view) return;
    void api
      .agentStatus(id)
      .then((status) => publishPhase(id, status.run))
      .catch(() => undefined);
  }, [live.threadId, live.view]);

  const nodes: Node[] = model.states.map((state) => ({
    id: state.id,
    type: 'state',
    position: layout?.positions.get(state.id) ?? { x: 0, y: 0 },
    data: { state, live: marks.state === state.id } satisfies StateData,
    draggable: false,
  }));
  const edges: Edge[] = model.edges.flatMap((e) => {
    const points = layout?.routes.get(e.id);
    if (!points) return [];
    const isLive = marks.edge === e.id;
    const color = isLive ? 'var(--select)' : COLOR[e.verdict];
    return [
      {
        id: e.id,
        source: e.from,
        target: e.to,
        type: 'transition',
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color },
        style: {
          stroke: color,
          strokeWidth: isLive || e.verdict === 'violated' ? 2.5 : 1.5,
          strokeDasharray: e.verdict === 'unchecked' ? '4 4' : e.verdict === 'excepted' ? '2 4' : undefined,
        },
        data: {
          points,
          label: layout?.labels.get(e.id) ?? null,
          events: e.events,
          verdict: e.verdict,
          live: isLive,
          open: (line: number) => onOpenFile(specFile, line),
        } satisfies EdgeData,
      },
    ];
  });

  return (
    <div className="dsm machine-view" data-testid="machine-view">
      <div className="dsm-bar">
        <button className="icon ghost" title="Back to the chart" aria-label="Close state machine" onClick={onClose}>
          ✕
        </button>
        <strong>machine {machine.name}</strong>
        <span className="muted">
          {component} · {model.states.length} states · {model.edges.reduce((n, e) => n + e.events.length, 0)} transitions · {machineSummary(model)}
        </span>
        <button className="linkish" title="Open the machine in .connor.md" onClick={() => onOpenFile(specFile, machine.line)}>
          .connor.md:{machine.line}
        </button>
        <span className="machine-legend muted">
          <span><i className="machine-key" style={{ background: COLOR.proven }} />in the code</span>
          <span><i className="machine-key" style={{ background: COLOR.violated }} />differs (C0016)</span>
          <span><i className="machine-key" style={{ background: COLOR.unchecked }} />not checked</span>
          <span><i className="machine-key" style={{ background: 'var(--select)' }} />live phase</span>
        </span>
      </div>
      {model.findings.length > 0 && (
        <ul className="machine-findings">
          {model.findings.map((f, i) => (
            <li key={i} className="danger-text">
              {f.code}: {f.message}
              {f.line !== null && (
                <button className="linkish" onClick={() => onOpenFile(specFile, f.line!)}>
                  :{f.line}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      <div className="machine-canvas">
        {layout && (
          <ReactFlow
            nodes={nodes}
            edges={edges}
            nodeTypes={NODE_TYPES}
            edgeTypes={EDGE_TYPES}
            fitView
            nodesConnectable={false}
            nodesDraggable={false}
            proOptions={{ hideAttribution: true }}
          />
        )}
      </div>
      <div className="machine-foot">
        <span className="muted">
          {live.threadId
            ? marks.state
              ? `Open thread ${live.threadId}: ${marks.state}${live.view?.last ? ` (last: ${live.view.last.event})` : ''}`
              : live.view
                ? `Open thread ${live.threadId}: its phase is not part of this machine`
                : `Open thread ${live.threadId}: reading its phase…`
            : 'No thread open in the Agent panel: no live phase'}
        </span>
        {model.invariants.length > 0 && (
          <ul className="machine-invariants">
            {model.invariants.map((inv) => (
              <li key={inv.line} className={inv.finding && !inv.allowed ? 'danger-text' : undefined}>
                <span>{inv.finding ? (inv.allowed ? '◌' : '✕') : '✓'}</span>
                <code>invariant {inv.text}</code>
                <span className="muted">{inv.finding ? `C0017${inv.allowed ? ' (allowed)' : ''}: ${inv.finding}` : 'holds (C0017)'}</span>
                <button className="linkish" onClick={() => onOpenFile(specFile, inv.line)}>
                  :{inv.line}
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}
