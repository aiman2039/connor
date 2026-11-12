import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type { PlanLink, PlanProposal, PlanStepKind } from '../../api/types.js';
import type { MenuItem } from '../../ui/ContextMenu.js';
import { addLink, addStep, insertStep, linkText, moveStep, removeLink, removeStep, setStepKind, setStepText } from './planEdit.js';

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
  /** Asks the agent to improve the plan. */
  onAsk: () => void;
}

const KIND_LABEL: Record<string, string> = { create: 'new file', edit: 'edit', delete: 'delete' };

/** Room right of the steps for one arrow lane, and the gap before the first lane. */
const LANE_PX = 26;
const LANE_GAP = 18;

/** Zoom bounds and the step of the + / − buttons. */
const MIN_ZOOM = 0.3;
const MAX_ZOOM = 2;
const ZOOM_STEP = 1.2;

/** The canvas view: pan offset (px) and zoom. */
interface View {
  x: number;
  y: number;
  k: number;
}

const clampZoom = (k: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, k));

/** `view` zoomed to `k` around the point (`px`, `py`) of the canvas: that point stays put. */
export function zoomAt(view: View, k: number, px: number, py: number): View {
  const next = clampZoom(k);
  const ratio = next / view.k;
  return { x: px - (px - view.x) * ratio, y: py - (py - view.y) * ratio, k: next };
}

/** The view that fits content of `w`×`h` in a canvas of `cw`×`ch`, centered, at most 100%. */
export function fitView(w: number, h: number, cw: number, ch: number, pad = 32): View {
  if (w <= 0 || h <= 0 || cw <= 0 || ch <= 0) return { x: pad, y: pad, k: 1 };
  const k = clampZoom(Math.min(1, (cw - pad * 2) / w, (ch - pad * 2) / h));
  return { x: (cw - w * k) / 2, y: Math.max(pad, (ch - h * k) / 2), k };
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

/** Where a step's card sits in the canvas, for drawing arrows. */
interface Box {
  mid: number;
  right: number;
}

/** Lanes for arrows: shorter spans sit nearer the steps, so arrows nest instead of crossing. */
function laneOrder(links: readonly PlanLink[]): number[] {
  const order = links.map((l, i) => ({ i, span: Math.abs(l.to - l.from) })).sort((a, b) => a.span - b.span || a.i - b.i);
  const lanes = new Array<number>(links.length);
  order.forEach((o, lane) => (lanes[o.i] = lane));
  return lanes;
}

/** The Plan tab's default view: the plan's steps in order on an empty canvas, each with the
 *  parts it touches, and arrows between steps with a note (a loop back, a jump ahead). The
 *  plan is written in the dock's Plan tab; parts are added on the chart. */
export function PlanCanvas({ proposal, hasThread, step, onStep, onShowOnChart, onSave, locked, onMenu, onApprove, onAsk }: Props) {
  const steps = proposal?.steps ?? [];
  const links = proposal?.links ?? [];
  const [linkFrom, setLinkFrom] = useState<number | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const cardRefs = useRef<(HTMLDivElement | null)[]>([]);
  const [boxes, setBoxes] = useState<Box[]>([]);
  const bodyRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<View>({ x: 0, y: 32, k: 1 });
  /** The first fit happened: later plan changes keep the user's pan and zoom. */
  const fitted = useRef(false);
  /** A drag on the empty canvas pans it. */
  const drag = useRef<{ x: number; y: number; vx: number; vy: number } | null>(null);

  const fit = useCallback(() => {
    const body = bodyRef.current;
    const wrap = wrapRef.current;
    if (body && wrap) setView(fitView(wrap.offsetWidth, wrap.offsetHeight, body.clientWidth, body.clientHeight));
  }, []);
  /** Zooms by `factor` around the canvas center. */
  const zoomBy = (factor: number) => {
    const body = bodyRef.current;
    if (body) setView((v) => zoomAt(v, v.k * factor, body.clientWidth / 2, body.clientHeight / 2));
  };

  // Fit once the steps are first drawn.
  useLayoutEffect(() => {
    if (fitted.current || steps.length === 0) return;
    fitted.current = true;
    fit();
  }, [steps.length, fit]);

  // Wheel: pan; with Ctrl/⌘ (or a pinch) zoom at the pointer. Not passive, so the page does not scroll.
  useEffect(() => {
    const body = bodyRef.current;
    if (!body) return;
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      if (e.ctrlKey || e.metaKey) {
        const r = body.getBoundingClientRect();
        setView((v) => zoomAt(v, v.k * Math.exp(-e.deltaY * 0.01), e.clientX - r.left, e.clientY - r.top));
      } else setView((v) => ({ ...v, x: v.x - e.deltaX, y: v.y - e.deltaY }));
    };
    body.addEventListener('wheel', wheel, { passive: false });
    return () => body.removeEventListener('wheel', wheel);
  }, [hasThread, steps.length > 0]);

  /** The step whose text is being edited in place (1-based), or null. */
  const [renaming, setRenaming] = useState<number | null>(null);

  // Measure the step cards so the arrows meet them; again when the canvas resizes.
  useLayoutEffect(() => {
    const wrap = wrapRef.current;
    if (!wrap) return;
    // Offsets, not screen rects: the zoom transform must not change where the arrows go.
    const measure = () => {
      setBoxes(
        cardRefs.current.slice(0, steps.length).map((el) => {
          if (!el) return { mid: 0, right: 0 };
          let top = el.offsetHeight / 2;
          let left = el.offsetWidth;
          for (let node: HTMLElement | null = el; node && node !== wrap; node = node.offsetParent as HTMLElement | null) {
            top += node.offsetTop;
            left += node.offsetLeft;
          }
          return { mid: top, right: left };
        }),
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(wrap);
    return () => observer.disconnect();
  }, [steps, links.length]);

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

  const clickStep = (number: number) => {
    if (linkFrom !== null) {
      if (number !== linkFrom) {
        const index = links.findIndex((l) => l.from === linkFrom && l.to === number);
        setDraft({ from: linkFrom, to: number, note: index >= 0 ? links[index]!.note : '', index: index >= 0 ? index : null });
      }
      setLinkFrom(null);
      return;
    }
    onStep(step === number ? null : number);
  };

  const saveDraft = () => {
    if (!draft || !proposal) return;
    // A changed arrow is replaced: take the old one out first, then add it back.
    const base = draft.index !== null ? removeLink(proposal, draft.index) : proposal;
    onSave(addLink(base, draft.from, draft.to, draft.note), `Arrow ${draft.from} → ${draft.to} saved`);
    setDraft(null);
  };

  /** Adds a step at `at` (1-based) and starts editing its text. */
  const newStepAt = (at: number) => {
    onSave(at > steps.length ? addStep(proposal) : insertStep(proposal, at), `Added step ${Math.min(at, steps.length + 1)}`);
    onStep(Math.min(at, steps.length + 1));
    setRenaming(Math.min(at, steps.length + 1));
  };

  /** The right-click menu of step `number`. */
  const stepMenu = (e: React.MouseEvent, number: number) => {
    e.preventDefault();
    e.stopPropagation();
    if (!proposal) return;
    const item = steps[number - 1];
    if (!item) return;
    const kind = (k: PlanStepKind, label: string): MenuItem => ({ label: `${item.kind === k ? '✓ ' : ''}${label}`, disabled: locked || item.kind === k, onSelect: () => onSave(setStepKind(proposal, number, k)) });
    onMenu({
      x: e.clientX,
      y: e.clientY,
      title: `Step ${number}`,
      items: [
        { label: step === number ? 'Show all steps' : 'Pick this step', onSelect: () => onStep(step === number ? null : number) },
        { label: 'Rename', disabled: locked, onSelect: () => setRenaming(number) },
        { label: item.files.length ? 'Edit parts on the chart' : 'Add parts on the chart', onSelect: () => onShowOnChart(number) },
        { label: 'Draw an arrow from here…', hint: 'Then click the step it goes to', disabled: locked || steps.length < 2, onSelect: () => setLinkFrom(number) },
        { separator: true },
        kind('edit', 'Edits files'),
        kind('create', 'Creates files'),
        kind('delete', 'Deletes files'),
        { separator: true },
        { label: 'Add a step before', disabled: locked, onSelect: () => newStepAt(number) },
        { label: 'Add a step after', disabled: locked, onSelect: () => newStepAt(number + 1) },
        { label: 'Move up', disabled: locked || number === 1, onSelect: () => onSave(moveStep(proposal, number, -1)) },
        { label: 'Move down', disabled: locked || number === steps.length, onSelect: () => onSave(moveStep(proposal, number, 1)) },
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

  /** The right-click menu of arrow `index`. */
  const linkMenu = (e: React.MouseEvent, index: number) => {
    e.preventDefault();
    e.stopPropagation();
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

  /** The right-click menu of the empty canvas: the plan as a whole. */
  const canvasMenu = (e: React.MouseEvent) => {
    e.preventDefault();
    if (!hasThread) return;
    const has = steps.length > 0;
    onMenu({
      x: e.clientX,
      y: e.clientY,
      title: proposal?.title || 'Plan',
      items: [
        { label: 'Add a step', disabled: locked, onSelect: () => newStepAt(steps.length + 1) },
        { label: 'Show on the chart', onSelect: () => onShowOnChart(step) },
        ...(step !== null ? [{ label: 'Show all steps', onSelect: () => onStep(null) }] : []),
        { separator: true },
        { label: 'Approve and run', disabled: locked || !has, hint: 'The agent carries out the plan', onSelect: onApprove },
        { label: 'Ask the agent to improve it', disabled: locked || !has, onSelect: onAsk },
      ],
    });
  };

  const lanes = laneOrder(links);
  const edge = boxes.length ? Math.max(...boxes.map((b) => b.right)) : 0;

  return (
    <div className="plan-canvas">
      <div className="plan-canvas-head">
        <div>
          <h2>{proposal?.title || 'Plan'}</h2>
          <span className="plan-canvas-sub">
            {steps.length} step{steps.length === 1 ? '' : 's'}
            {links.length > 0 ? ` · ${links.length} arrow${links.length === 1 ? '' : 's'}` : ''}
            {proposal?.verify ? ` · check: ${proposal.verify}` : ''}
          </span>
        </div>
        <PlanModeSwitch onChart={false} onChange={(onChart) => onChart && onShowOnChart(step)} />
      </div>

      {linkFrom !== null && (
        <div className="plan-canvas-bar">
          Arrow from step {linkFrom}: click the step it goes to.
          <button type="button" className="sm ghost" onClick={() => setLinkFrom(null)}>
            Cancel
          </button>
        </div>
      )}
      {draft && (
        <form
          className="plan-canvas-bar"
          onSubmit={(e) => {
            e.preventDefault();
            saveDraft();
          }}
        >
          <span className="plan-link-ends">
            {draft.from} {draft.to < draft.from ? '↩' : '→'} {draft.to}
          </span>
          <input
            autoFocus
            value={draft.note}
            aria-label="Arrow note"
            placeholder={draft.to < draft.from ? 'When to go back, e.g. repeat until the tests pass' : 'When to go there, e.g. skip if nothing changed'}
            onChange={(e) => setDraft({ ...draft, note: e.target.value })}
            onKeyDown={(e) => e.key === 'Escape' && setDraft(null)}
          />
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
        </form>
      )}

      <div
        className="plan-canvas-body"
        ref={bodyRef}
        onContextMenu={canvasMenu}
        onPointerDown={(e) => {
          // Drag on the canvas, not on a step, an arrow or a field.
          if (e.button !== 0 || (e.target as HTMLElement).closest('button, input, [role="button"], a, form')) return;
          drag.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y };
          e.currentTarget.setPointerCapture(e.pointerId);
          e.currentTarget.classList.add('panning');
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (d) setView((v) => ({ ...v, x: d.vx + e.clientX - d.x, y: d.vy + e.clientY - d.y }));
        }}
        onPointerUp={(e) => {
          drag.current = null;
          e.currentTarget.classList.remove('panning');
        }}
      >
        {!hasThread ? (
          <p className="plan-canvas-empty">Open or start an agent thread first. A plan belongs to a thread.</p>
        ) : steps.length === 0 ? (
          <p className="plan-canvas-empty">No steps yet. Write the first step in the Plan panel on the right, or ask the agent to write the plan.</p>
        ) : (
          <>
          <div className="plan-stage" style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.k})` }}>
          <div className={`plan-flow-wrap${linkFrom !== null ? ' linking' : ''}`} ref={wrapRef}>
            <ol className="plan-flow">
              {steps.map((item, index) => {
                const number = index + 1;
                const picked = step === number;
                return (
                  <li key={number} className={`plan-flow-step${picked ? ' on' : ''}${step !== null && !picked ? ' off' : ''}${linkFrom === number ? ' link-from' : ''}`}>
                    {/* A div, not a button: it holds the rename field while the text is edited. */}
                    <div
                      role={renaming === number ? undefined : 'button'}
                      tabIndex={renaming === number ? undefined : 0}
                      ref={(el) => {
                        cardRefs.current[index] = el;
                      }}
                      className="plan-flow-card"
                      aria-pressed={renaming === number ? undefined : picked}
                      onKeyDown={(e) => {
                        if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                          e.preventDefault();
                          clickStep(number);
                        }
                      }}
                      title={linkFrom !== null ? (number === linkFrom ? 'The arrow starts here' : `Arrow ${linkFrom} → ${number}`) : undefined}
                      onClick={() => renaming !== number && clickStep(number)}
                      onContextMenu={(e) => stepMenu(e, number)}
                    >
                      <span className="plan-flow-num">{number}</span>
                      <span className="plan-flow-main">
                        {renaming === number && proposal ? (
                          <input
                            className="plan-flow-rename"
                            autoFocus
                            defaultValue={item.text}
                            aria-label={`Step ${number} text`}
                            onClick={(e) => e.stopPropagation()}
                            onKeyDown={(e) => {
                              e.stopPropagation();
                              if (e.key === 'Enter') e.currentTarget.blur();
                              if (e.key === 'Escape') setRenaming(null);
                            }}
                            onBlur={(e) => {
                              const text = e.currentTarget.value.trim();
                              if (text && text !== item.text) onSave(setStepText(proposal, number, text));
                              setRenaming(null);
                            }}
                          />
                        ) : (
                          <span className="plan-flow-text">{item.text}</span>
                        )}
                        {item.files.length > 0 ? (
                          <span className="plan-flow-parts">
                            {item.files.map((path) => (
                              <span key={path} className="plan-flow-part" title={path}>
                                {partName(path)}
                              </span>
                            ))}
                            <span className={`plan-kind kind-${item.kind}`}>{KIND_LABEL[item.kind] ?? item.kind}</span>
                          </span>
                        ) : (
                          <span className="plan-flow-none">No parts yet</span>
                        )}
                      </span>
                    </div>
                    <span className="plan-flow-actions">
                      <button type="button" className="sm ghost" onClick={() => onShowOnChart(number)} title="Show the chart with this step picked: click the cards it changes">
                        {item.files.length > 0 ? 'Edit parts on the chart' : 'Add parts on the chart'}
                      </button>
                      {steps.length > 1 && (
                        <button type="button" className="sm ghost" disabled={locked} onClick={() => setLinkFrom(number)} title="Draw an arrow from this step to another, with a note: a loop back or a jump ahead">
                          ↷ Arrow
                        </button>
                      )}
                    </span>
                  </li>
                );
              })}
            </ol>

            {links.length > 0 && boxes.length === steps.length && (
              <>
                <svg className="plan-links" aria-hidden="true">
                  <defs>
                    <marker id="plan-arrowhead" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                      <path d="M0,0 L8,4 L0,8 z" />
                    </marker>
                  </defs>
                  {links.map((link, i) => {
                    const a = boxes[link.from - 1];
                    const b = boxes[link.to - 1];
                    if (!a || !b) return null;
                    const x = edge + LANE_GAP + (lanes[i] ?? 0) * LANE_PX;
                    const back = link.to < link.from;
                    return (
                      <path
                        key={i}
                        className={back ? 'back' : 'ahead'}
                        d={`M ${a.right} ${a.mid} C ${x} ${a.mid}, ${x} ${a.mid}, ${x} ${(a.mid + b.mid) / 2} S ${x} ${b.mid}, ${b.right + 2} ${b.mid}`}
                        markerEnd="url(#plan-arrowhead)"
                      />
                    );
                  })}
                </svg>
                {links.map((link, i) => {
                  const a = boxes[link.from - 1];
                  const b = boxes[link.to - 1];
                  if (!a || !b) return null;
                  const x = edge + LANE_GAP + (lanes[i] ?? 0) * LANE_PX;
                  return (
                    <button
                      key={i}
                      type="button"
                      className={`plan-link-note${link.to < link.from ? ' back' : ''}`}
                      style={{ left: x + 8, top: (a.mid + b.mid) / 2 }}
                      title={`${linkText(link)}. Click to change or delete`}
                      disabled={locked}
                      onClick={() => setDraft({ from: link.from, to: link.to, note: link.note, index: i })}
                      onContextMenu={(e) => linkMenu(e, i)}
                    >
                      {link.note || (link.to < link.from ? 'loop' : 'jump')}
                    </button>
                  );
                })}
              </>
            )}
          </div>
          </div>
          <div className="zoom-group canvas-zoom" role="group" aria-label="Zoom">
            <button className="zoom-fit" title="Fit the plan in view" onClick={fit}>
              Fit
            </button>
            <button className="icon" title="Zoom out" aria-label="Zoom out" onClick={() => zoomBy(1 / ZOOM_STEP)}>
              −
            </button>
            <button className="zoom-value mono" title="Zoom to 100%" onClick={() => zoomBy(1 / view.k)}>
              {Math.round(view.k * 100)}%
            </button>
            <button className="icon" title="Zoom in" aria-label="Zoom in" onClick={() => zoomBy(ZOOM_STEP)}>
              +
            </button>
          </div>
          </>
        )}
      </div>
    </div>
  );
}
