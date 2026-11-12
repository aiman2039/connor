import { planBarText, type PlanMap } from './planMap.js';

interface Props {
  /** The plan on this level of the chart; `null` = the open thread has no plan. */
  map: PlanMap | null;
  /** A thread is open, so a card can be added to its plan. */
  hasThread: boolean;
  /** Picks a step (1-based) to show alone; `null` shows all. */
  onStep: (step: number | null) => void;
  /** Goes to the top level of the chart; set when the plan has no card on this level. */
  onTopLevel: (() => void) | null;
  /** Changes on each "Show on chart" click, so the bar flashes once. */
  flash: number;
}

/** The bar over the chart while the Plan lens is on: it says that this is the plan
 * canvas, what the plan holds on this level, and how to add a card. Without it an empty
 * plan looks like the plain chart. */
export function PlanCanvasBar({ map, hasThread, onStep, onTopLevel, flash }: Props) {
  const text = planBarText(map, hasThread);
  return (
    <div key={flash} className={`plan-canvas-bar${flash > 0 ? ' flash' : ''}`} role="region" aria-label="Plan canvas">
      <b>Plan canvas</b>
      <span className="plan-canvas-text" title={text.hint}>
        {text.summary}
      </span>
      {map && map.stepCount > 0 && (
        <span className="plan-canvas-steps" role="group" aria-label="Plan steps">
          <button type="button" className={map.selected === null ? 'on' : ''} aria-pressed={map.selected === null} title="Show the whole plan" onClick={() => onStep(null)}>
            All
          </button>
          {Array.from({ length: map.stepCount }, (_, i) => i + 1).map((n) => (
            <button key={n} type="button" className={map.selected === n ? 'on' : ''} aria-pressed={map.selected === n} title={`Show step ${n} only`} onClick={() => onStep(map.selected === n ? null : n)}>
              {n}
            </button>
          ))}
        </span>
      )}
      {onTopLevel && (
        <button type="button" className="sm" title="The plan has no card on this level of the chart" onClick={onTopLevel}>
          Go to the top level
        </button>
      )}
      <span className="plan-canvas-hint">{text.hint}</span>
    </div>
  );
}
