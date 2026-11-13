import { Background, BackgroundVariant, Handle, MarkerType, Position, ReactFlow, applyNodeChanges, useConnection, type Edge, type Node, type NodeChange, type NodeProps, type ReactFlowInstance } from '@xyflow/react';
import { useEffect, useMemo, useState } from 'react';

import type { PlanProposal, PlanStep } from '../../api/types.js';
import type { MenuItem } from '../../ui/ContextMenu.js';
import { addLink, addParallelStep, addStep, addWait, insertStep, moveLink, ownOrder, removeLink, removeStep, removeWait, runAlongside, setAfter, setStepText, waitsFor } from './planEdit.js';
import { arrowSides, clearPositions, planEdges, setStepPositions, STEP_W, stepPlaces } from './planGraph.js';

/** Steps (the plan on its own canvas) or the components chart with the Plan lens. */
export function PlanModeSwitch({ onChart, onChange }: { onChart: boolean; onChange: (onChart: boolean) => void }) {
  return (
    <div className="plan-mode-switch" role="group" aria-label="Plan view">
      <button type="button" className={onChart ? '' : 'on'} aria-pressed={!onChart} onClick={() => onChange(false)} title="The plan's steps on their own canvas">
        Steps
      </button>
      <button type="button" className={onChart ? 'on' : ''} aria-pressed={onChart} onClick={() => onChange(true)} title="The plan on the components chart: click cards to add them to the picked step">
        On the chart
      </button>
    </div>
  );
}

interface Props {
  proposal: PlanProposal | null;
  hasThread: boolean;
  /** The open thread the plan belongs to (Approve and run sends there); null = none open. */
  threadName: string | null;
  /** No thread open: starts a new thread to plan in. */
  onNewThread: () => void;
  /** The picked step (1-based); `null` = none. */
  step: number | null;
  onStep: (step: number | null) => void;
  /** Shows the plan on the components chart with `step` picked, to add its parts. */
  onShowOnChart: (step: number | null) => void;
  /** Saves the changed plan on the thread. */
  onSave: (next: PlanProposal, done?: string) => void;
  /** A run or a request is in progress: no edits. */
  locked: boolean;
  /** Opens the right-click menu at a screen point. */
  onMenu: (menu: { x: number; y: number; title: string; items: MenuItem[] }) => void;
  /** Tells the agent to carry out the plan. */
  onApprove: () => void;
  /** Shows what approving passes to the agent. */
  onPreview: () => void;
  /** Asks the agent to improve the plan. */
  onAsk: () => void;
}

/** True when two step lists hold the same steps. */
function sameSet(a: readonly number[], b: readonly number[]): boolean {
  return a.length === b.length && a.every((n) => b.includes(n));
}

/** The last segment of a path: the name a part goes by on the canvas. */
function partName(path: string): string {
  const clean = path.replace(/\/+$/, '');
  return clean.slice(clean.lastIndexOf('/') + 1) || clean;
}

/** An arrow being written: its ends and note; `index` = the arrow it changes, `null` = new. */
interface Draft {
  from: number;
  to: number;
  note: string;
  index: number | null;
}

/** What a step card shows; the rename callback reaches back into the canvas. */
interface StepData {
  number: number;
  step: PlanStep;
  picked: boolean;
  faded: boolean;
  linkFrom: boolean;
  renaming: boolean;
  /** `after 1, 3` / `starts at once` when the step does not just follow the one before. */
  order: string | null;
  onRename: (text: string | null) => void;
  [key: string]: unknown;
}

/** One step card. Order lines join bottom to top: dragging from the bottom dot to another
 *  card makes the later step wait for the earlier one (two steps that wait for the same step
 *  run in parallel). Arrows (loops, jumps) join the right side: drag from the right dot. */
function StepNode({ data }: NodeProps) {
  const d = data as StepData;
  const { number, step } = d;
  // While a line is dragged (a new one, or an end of one being moved), the whole card is the
  // drop target: its top dot (ends of lines) or bottom dot (starts) grows to cover it.
  const need = useConnection((c) => (c.inProgress ? (c.fromHandle.type === 'source' ? 'target' : 'source') : null));
  return (
    <div className={`plan-node${d.picked ? ' on' : ''}${d.faded ? ' off' : ''}${d.linkFrom ? ' link-from' : ''}`} style={{ width: STEP_W }}>
      <Handle type="target" position={Position.Top} id="top" className={`plan-handle plan-handle-order${need === 'target' ? ' plan-handle-cover' : ''}`} />
      <span className="plan-flow-num">{number}</span>
      <span className="plan-flow-main">
        {d.renaming ? (
          <input
            className="plan-flow-rename nodrag"
            autoFocus
            defaultValue={step.text}
            aria-label={`Step ${number} text`}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === 'Enter') e.currentTarget.blur();
              if (e.key === 'Escape') d.onRename(null);
            }}
            onBlur={(e) => d.onRename(e.currentTarget.value)}
          />
        ) : (
          <span className="plan-flow-text">{step.text}</span>
        )}
        {d.order && <span className="plan-node-order">{d.order}</span>}
        {step.files.length > 0 ? (
          <span className="plan-flow-parts">
            {step.files.map((path) => (
              <span key={path} className="plan-flow-part" title={path}>
                {partName(path)}
              </span>
            ))}
          </span>
        ) : (
          <span className="plan-flow-none">No parts yet: right-click › Add parts on the chart</span>
        )}
      </span>
      <Handle type="source" position={Position.Bottom} id="bottom" className={`plan-handle plan-handle-order${need === 'source' ? ' plan-handle-cover' : ''}`} title="Drag to a step that waits for this one" />
      <Handle type="target" position={Position.Right} id="in-r" className="plan-handle-hidden" isConnectable={false} />
      <Handle type="target" position={Position.Left} id="in-l" className="plan-handle-hidden" isConnectable={false} />
      <Handle type="source" position={Position.Right} id="out-r" className="plan-handle" title="Drag to another step to draw an arrow" />
      <Handle type="source" position={Position.Left} id="out-l" className="plan-handle" title="Drag to another step to draw an arrow" />
    </div>
  );
}

const nodeTypes = { step: StepNode };

/** The Plan tab's default view: the steps as cards you can drag, the order between them, and
 *  arrows with a note (a loop back, a jump ahead). Pan, zoom and right-click like the chart. */
export function PlanCanvas({ proposal, hasThread, threadName, onNewThread, step, onStep, onShowOnChart, onSave, locked, onMenu, onApprove, onPreview, onAsk }: Props) {
  const steps = useMemo(() => proposal?.steps ?? [], [proposal]);
  const links = useMemo(() => proposal?.links ?? [], [proposal]);
  const [linkFrom, setLinkFrom] = useState<number | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  /** The step whose text is being edited in place (1-based), or null. */
  const [renaming, setRenaming] = useState<number | null>(null);
  const [flow, setFlow] = useState<ReactFlowInstance | null>(null);
  const [zoom, setZoom] = useState(1);
  /** The clicked line: drawn above the cards with dots at its ends to drag to other steps. */
  const [picked, setPicked] = useState<string | null>(null);

  const rename = (number: number, text: string | null) => {
    const item = steps[number - 1];
    const clean = text?.trim();
    if (proposal && item && clean && clean !== item.text) onSave(setStepText(proposal, number, clean));
    setRenaming(null);
  };

  const places = useMemo(() => (proposal ? stepPlaces(proposal) : []), [proposal]);

  // Nodes are controlled: built from the plan, and moved locally while dragged.
  const built = useMemo<Node[]>(
    () =>
      steps.map((item, index) => {
        const number = index + 1;
        const waits = waitsFor(item, number);
        const data: StepData = {
          number,
          step: item,
          picked: step === number,
          faded: step !== null && step !== number,
          linkFrom: linkFrom === number,
          renaming: renaming === number,
          order: ownOrder(item, number) ? (waits.length ? `after ${waits.join(', ')}` : 'starts at once') : null,
          onRename: (text) => rename(number, text),
        };
        return { id: String(number), type: 'step', position: places[index] ?? { x: 0, y: 0 }, data, draggable: !locked && renaming !== number };
      }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [steps, places, step, linkFrom, renaming, locked],
  );
  const [nodes, setNodes] = useState<Node[]>(built);
  useEffect(() => setNodes(built), [built]);

  // Where each card is now (also mid-drag), for choosing an arrow's sides.
  const boxes = useMemo(() => new Map(nodes.map((n) => [n.id, { x: n.position.x, y: n.position.y, w: n.measured?.width ?? STEP_W, h: n.measured?.height ?? 80 }])), [nodes]);

  const edges = useMemo<Edge[]>(
    () =>
      proposal
        ? planEdges(proposal).map((e): Edge => {
            const a = boxes.get(String(e.from));
            const b = boxes.get(String(e.to));
            const sides = a && b ? arrowSides(a, b) : { out: 'r', in: 'r' };
            return e.kind === 'then'
              ? { id: e.id, source: String(e.from), target: String(e.to), sourceHandle: 'bottom', targetHandle: 'top', type: 'smoothstep', className: 'plan-edge-then', markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14 }, data: { wait: { from: e.from, to: e.to } } }
              : {
                  id: e.id,
                  source: String(e.from),
                  target: String(e.to),
                  sourceHandle: `out-${sides.out}`,
                  targetHandle: `in-${sides.in}`,
                  type: 'default',
                  className: `plan-edge-${e.kind}`,
                  markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14 },
                  label: e.note || (e.kind === 'back' ? 'loop' : 'jump'),
                  labelBgPadding: [6, 3],
                  labelBgBorderRadius: 8,
                  data: { link: e.link },
                };
          })
        : [],
    [proposal, boxes],
  );
  const shownEdges = useMemo(() => edges.map((e) => (e.id === picked ? { ...e, selected: true, zIndex: 1000, className: `${e.className ?? ''} picked` } : e)), [edges, picked]);

  // A first plan shows whole; later edits keep the user's pan and zoom.
  const hasSteps = steps.length > 0;
  useEffect(() => {
    if (flow && hasSteps) void flow.fitView({ padding: 0.2, maxZoom: 1 });
  }, [flow, hasSteps]);

  // Escape stops picking an arrow's target.
  useEffect(() => {
    if (linkFrom === null) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setLinkFrom(null);
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [linkFrom]);

  /** Opens the note field for an arrow `from` → `to` (the existing one, if any). */
  const startDraft = (from: number, to: number) => {
    if (from === to) return;
    const index = links.findIndex((l) => l.from === from && l.to === to);
    setDraft({ from, to, note: index >= 0 ? links[index]!.note : '', index: index >= 0 ? index : null });
  };

  const clickStep = (number: number) => {
    if (linkFrom !== null) {
      startDraft(linkFrom, number);
      setLinkFrom(null);
      return;
    }
    if (renaming !== number) onStep(step === number ? null : number);
  };

  const saveDraft = () => {
    if (!draft || !proposal) return;
    // A changed arrow is replaced: take the old one out first, then add it back.
    const base = draft.index !== null ? removeLink(proposal, draft.index) : proposal;
    onSave(addLink(base, draft.from, draft.to, draft.note), `Arrow ${draft.from} → ${draft.to} saved`);
    setDraft(null);
  };

  /** Adds a step beside step `number` (parallel with it), picks it and starts editing its text. */
  const parallelTo = (number: number) => {
    if (!proposal) return;
    onSave(addParallelStep(proposal, number), `Added step ${number + 1}, parallel with step ${number}`);
    onStep(number + 1);
    setRenaming(number + 1);
  };

  /** Adds a step at `at` (1-based) and starts editing its text. */
  const newStepAt = (at: number) => {
    const number = Math.min(at, steps.length + 1);
    onSave(at > steps.length ? addStep(proposal) : insertStep(proposal, at), `Added step ${number}`);
    onStep(number);
    setRenaming(number);
  };

  const stepMenu = (e: React.MouseEvent, number: number) => {
    e.preventDefault();
    const item = steps[number - 1];
    if (!proposal || !item) return;
    const before = steps[number - 2];
    // Parallel with the step before = it waits for what that step waits for.
    const parallel = before !== undefined && ownOrder(item, number) && sameSet(waitsFor(item, number), waitsFor(before, number - 1));
    onMenu({
      x: e.clientX,
      y: e.clientY,
      title: `Step ${number}`,
      items: [
        { label: step === number ? 'Show all steps' : 'Pick this step', onSelect: () => onStep(step === number ? null : number) },
        { label: 'Rename', hint: 'Or double-click', disabled: locked, onSelect: () => setRenaming(number) },
        { label: item.files.length ? 'Edit parts on the chart' : 'Add parts on the chart', onSelect: () => onShowOnChart(number) },
        { label: 'Draw an arrow from here…', hint: 'Or drag from the dot on its right', disabled: locked || steps.length < 2, onSelect: () => setLinkFrom(number) },
        { separator: true },
        { label: 'Add a step after', disabled: locked, onSelect: () => newStepAt(number + 1) },
        { label: 'Add a parallel step', hint: 'Runs beside this one', disabled: locked, onSelect: () => parallelTo(number) },
        ...(number > 1
          ? [
              {
                label: `${parallel ? '✓ ' : ''}Parallel with step ${number - 1}`,
                hint: parallel ? 'Click to run after it again' : 'Run beside it instead of after it',
                disabled: locked,
                onSelect: () => onSave(parallel ? setAfter(proposal, number, null) : runAlongside(proposal, number)),
              },
            ]
          : []),
        { separator: true },
        {
          label: 'Delete step',
          disabled: locked,
          onSelect: () => {
            onSave(removeStep(proposal, number), `Removed step ${number}`);
            onStep(null);
          },
        },
      ],
    });
  };

  const linkMenu = (e: React.MouseEvent, index: number) => {
    e.preventDefault();
    const link = links[index];
    if (!proposal || !link) return;
    onMenu({
      x: e.clientX,
      y: e.clientY,
      title: `Arrow ${link.from} ${link.to < link.from ? '↩' : '→'} ${link.to}`,
      items: [
        { label: 'Edit note', disabled: locked, onSelect: () => setDraft({ from: link.from, to: link.to, note: link.note, index }) },
        { label: 'Reverse', disabled: locked, onSelect: () => onSave(addLink(removeLink(proposal, index), link.to, link.from, link.note)) },
        { label: 'Delete arrow', disabled: locked, onSelect: () => onSave(removeLink(proposal, index), 'Arrow removed') },
      ],
    });
  };

  const canvasMenu = (e: React.MouseEvent | MouseEvent) => {
    e.preventDefault();
    if (!hasThread) return;
    const moved = steps.some((s) => s.pos);
    onMenu({
      x: e.clientX,
      y: e.clientY,
      title: proposal?.title || 'Plan',
      items: [
        { label: 'Add a step', disabled: locked, onSelect: () => newStepAt(steps.length + 1) },
        { label: 'Show on the chart', onSelect: () => onShowOnChart(step) },
        ...(step !== null ? [{ label: 'Show all steps', onSelect: () => onStep(null) }] : []),
        { label: 'Arrange steps again', hint: 'Forget where cards were moved', disabled: locked || !moved || !proposal, onSelect: () => proposal && onSave(clearPositions(proposal), 'Steps arranged') },
        { separator: true },
        { label: 'Preview what the agent gets', disabled: !hasSteps, onSelect: onPreview },
        { label: 'Approve and run', disabled: locked || !hasSteps, hint: 'The agent carries out the plan', onSelect: onApprove },
        { label: 'Ask the agent to improve it', disabled: locked || !hasSteps, onSelect: onAsk },
      ],
    });
  };

  return (
    <div className="plan-canvas">
      <div className="plan-canvas-head">
        <div className="plan-canvas-title">
          <PlanModeSwitch onChart={false} onChange={(onChart) => onChart && onShowOnChart(step)} />
          <div>
          <h2>{proposal?.title || 'Plan'}</h2>
          <span className="plan-canvas-sub">
            {threadName ? (
              <>
                in thread <b className="plan-canvas-thread">{threadName}</b> ·{' '}
              </>
            ) : (
              'no thread open · '
            )}
            {steps.length} step{steps.length === 1 ? '' : 's'}
            {links.length > 0 ? ` · ${links.length} arrow${links.length === 1 ? '' : 's'}` : ''}
            {proposal?.verify ? ` · check: ${proposal.verify}` : ''}
          </span>
          </div>
        </div>
        <div className="plan-canvas-tools">
          <button type="button" className="sm" disabled={locked || !hasThread} onClick={() => newStepAt(step !== null ? step + 1 : steps.length + 1)} title={step !== null ? `Add a step after step ${step}` : 'Add a step at the end'}>
            + Step
          </button>
          <button
            type="button"
            className="sm"
            disabled={locked || step === null}
            onClick={() => step !== null && parallelTo(step)}
            title={step !== null ? `Add a step that runs in parallel with step ${step}` : 'Pick a step first: the new step runs beside it'}
          >
            + Parallel step
          </button>
          <span className="plan-canvas-sep" aria-hidden="true" />
          <button type="button" className="sm" disabled={!hasThread || steps.length === 0} onClick={onPreview} title="See exactly what the agent gets when you approve">
            Preview
          </button>
          <button
            type="button"
            className="sm primary"
            disabled={locked || !hasSteps}
            onClick={onApprove}
            title={threadName ? `Turn plan-only off and tell the agent in "${threadName}" to carry out this plan` : 'Open a thread first'}
          >
            ▶ Approve and run
          </button>
        </div>
      </div>

      <div className={`plan-canvas-body${linkFrom !== null ? ' linking' : ''}`} onContextMenu={hasSteps ? undefined : canvasMenu}>
      {linkFrom !== null && (
        <div className="plan-canvas-hint" role="status">
          Arrow from step {linkFrom}: click the step it goes to.
          <button type="button" className="sm ghost" onClick={() => setLinkFrom(null)}>
            Cancel
          </button>
        </div>
      )}
      {draft && (
        <div className="plan-modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && setDraft(null)}>
        <form
          className="plan-modal"
          role="dialog"
          aria-label="Arrow note"
          onSubmit={(e) => {
            e.preventDefault();
            saveDraft();
          }}
        >
          <div className="plan-modal-head">
            <span className="plan-link-ends">
              Step {draft.from} {draft.to < draft.from ? '↩' : '→'} step {draft.to}
            </span>
            <span className="plan-modal-sub">{draft.to < draft.from ? 'A loop back' : 'A jump ahead'}: when should the agent follow it?</span>
          </div>
          <input
            autoFocus
            value={draft.note}
            aria-label="Arrow note"
            placeholder={draft.to < draft.from ? 'When to go back, e.g. repeat until the tests pass' : 'When to go there, e.g. skip if nothing changed'}
            onChange={(e) => setDraft({ ...draft, note: e.target.value })}
            onKeyDown={(e) => e.key === 'Escape' && setDraft(null)}
          />
          <div className="plan-modal-actions">
          <button type="submit" className="sm primary" disabled={locked}>
            Save
          </button>
          {draft.index !== null && (
            <button
              type="button"
              className="sm"
              disabled={locked}
              onClick={() => {
                if (proposal && draft.index !== null) onSave(removeLink(proposal, draft.index), 'Arrow removed');
                setDraft(null);
              }}
            >
              Delete
            </button>
          )}
          <button type="button" className="sm ghost" onClick={() => setDraft(null)}>
            Cancel
          </button>
          </div>
        </form>
        </div>
      )}

        {!hasThread ? (
          <div className="plan-canvas-empty">
            <p>A plan belongs to an agent thread, and Approve and run sends it there. No thread is open.</p>
            <button type="button" className="sm primary" onClick={onNewThread}>
              Start a new thread for a plan
            </button>
          </div>
        ) : !hasSteps ? (
          <p className="plan-canvas-empty">No steps yet. Write the first step in the Plan panel on the right, right-click to add one, or ask the agent to write the plan.</p>
        ) : (
          <>
            <ReactFlow
              nodes={nodes}
              edges={shownEdges}
              nodeTypes={nodeTypes}
              nodeDragThreshold={4}
              minZoom={0.2}
              maxZoom={2}
              onInit={setFlow}
              onMove={(_, viewport) => setZoom(viewport.zoom)}
              onNodesChange={(changes: NodeChange[]) => setNodes((ns) => applyNodeChanges(changes, ns))}
              onNodeDragStop={(_, __, dragged) => {
                if (!proposal || locked) return;
                onSave(setStepPositions(proposal, new Map(dragged.map((n) => [Number(n.id), n.position]))));
              }}
              onNodeClick={(_, n) => clickStep(Number(n.id))}
              onNodeDoubleClick={(_, n) => !locked && setRenaming(Number(n.id))}
              onNodeContextMenu={(e, n) => stepMenu(e, Number(n.id))}
              onEdgeClick={(_, edge) => setPicked(edge.id)}
              onEdgeDoubleClick={(_, edge) => {
                const index = (edge.data as { link?: number | null } | undefined)?.link;
                const link = index != null ? links[index] : undefined;
                if (index != null && link && !locked) setDraft({ from: link.from, to: link.to, note: link.note, index });
              }}
              onEdgeContextMenu={(e, edge) => {
                const data = edge.data as { link?: number | null; wait?: { from: number; to: number } } | undefined;
                if (data?.link != null) return linkMenu(e, data.link);
                e.preventDefault();
                const wait = data?.wait;
                if (!wait || !proposal) return;
                onMenu({
                  x: e.clientX,
                  y: e.clientY,
                  title: `Step ${wait.to} waits for step ${wait.from}`,
                  items: [{ label: `Step ${wait.to} no longer waits for step ${wait.from}`, disabled: locked, onSelect: () => onSave(removeWait(proposal, wait.from, wait.to), `Step ${wait.to} no longer waits for step ${wait.from}`) }],
                });
              }}
              onPaneContextMenu={canvasMenu}
              onPaneClick={() => {
                setLinkFrom(null);
                setPicked(null);
              }}
              reconnectRadius={14}
              edgesReconnectable={!locked}
              onReconnect={(old, c) => {
                if (!proposal || !c.source || !c.target) return;
                const a = Number(c.source);
                const b = Number(c.target);
                const data = old.data as { link?: number | null; wait?: { from: number; to: number } } | undefined;
                setPicked(null);
                if (data?.link != null) return onSave(moveLink(proposal, data.link, a, b), `Arrow moved: ${a} → ${b}`);
                if (data?.wait && a !== b) onSave(addWait(removeWait(proposal, data.wait.from, data.wait.to), a, b), `Step ${Math.max(a, b)} waits for step ${Math.min(a, b)}`);
              }}
              onConnect={(c) => {
                const a = Number(c.source);
                const b = Number(c.target);
                if (c.sourceHandle?.startsWith('out')) return startDraft(a, b);
                // An order line: the later step waits for the earlier one.
                if (proposal) onSave(addWait(proposal, a, b), `Step ${Math.max(a, b)} waits for step ${Math.min(a, b)}`);
              }}
              isValidConnection={(c) => c.source !== c.target}
              nodesConnectable={!locked}
              deleteKeyCode={null}
              proOptions={{ hideAttribution: true }}
            >
              <Background variant={BackgroundVariant.Dots} gap={22} size={1} />
            </ReactFlow>
            <div className="zoom-group canvas-zoom" role="group" aria-label="Zoom">
              <button className="zoom-fit" title="Fit the plan in view" onClick={() => void flow?.fitView({ padding: 0.2, maxZoom: 1, duration: 200 })}>
                Fit
              </button>
              <button className="icon" title="Zoom out" aria-label="Zoom out" onClick={() => void flow?.zoomOut({ duration: 150 })}>
                −
              </button>
              <button className="zoom-value mono" title="Zoom to 100%" onClick={() => void flow?.zoomTo(1, { duration: 150 })}>
                {Math.round(zoom * 100)}%
              </button>
              <button className="icon" title="Zoom in" aria-label="Zoom in" onClick={() => void flow?.zoomIn({ duration: 150 })}>
                +
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
