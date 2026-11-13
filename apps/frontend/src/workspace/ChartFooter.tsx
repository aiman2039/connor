import { useState, type ReactNode } from 'react';
import { Icon } from '../ui/Icon.js';

interface Props {
  /** The first part, from `chartFootText`. */
  text: string;
  noSubComponents: boolean;
  /** How many more cards "Show more" adds; null when there are no more. */
  moreCount: number | null;
  onShowMore: () => void;
  /** Outside stubs hidden on this level (0 = none). */
  outsideHidden: number;
  /** Dense level on the chart: point at a card to see its links. */
  denseHint: boolean;
  /** Cards not fully on screen (0 = none), and the fit that shows them all. */
  offscreen: number;
  onFitAll: () => void;
  /** Widely used cards whose undeclared incoming edges show on focus only. */
  hubs: number;
  /** Cards of `shared` components on the level (#723). */
  shared?: number;
  dirty: boolean;
  checkStale: boolean;
  /** Runs the check again (the stale mark's button); `checking` while it runs. */
  onRecheck: () => void;
  checking: boolean;
  /** Thread overlay summary, or null. */
  /** Summary of the thread overlay, or of the plan overlay. */
  threadText: string | null;
  /** The claim counts (links to the Claims tab), or null. */
  claims: ReactNode;
  coverage: string | null;
  /** `N boundaries (select a card)`, or null. */
  boundaries: string | null;
  legend: ReactNode;
  /** The legend shows (closed by default); the Legend button toggles it. */
  legendOpen: boolean;
  onLegend: () => void;
  selectedCount: number;
}

/** The line under the chart: counts and state, the legend, and the canvas help. */
export function ChartFooter({ text, noSubComponents, moreCount, onShowMore, outsideHidden, denseHint, offscreen, onFitAll, hubs, shared = 0, dirty, checkStale, onRecheck, checking, threadText, claims, coverage, boundaries, legend, legendOpen, onLegend, selectedCount }: Props) {
  const [helpOpen, setHelpOpen] = useState(false);
  return (
    <div className="canvas-foot">
      <span>
        {text}
        {noSubComponents && ' · no sub-components, showing files'}
        {/* Early in the line: a narrow footer cuts the end. */}
        {offscreen > 0 && (
          <>
            {` · ${offscreen} ${offscreen === 1 ? 'card' : 'cards'} off-screen `}
            <button className="linkish show-more" onClick={onFitAll} title="Zoom out until every card is on screen">
              Fit all
            </button>
          </>
        )}
        {moreCount !== null && (
          <>
            {' · '}
            <button className="linkish show-more" onClick={onShowMore}>
              Show {moreCount} more
            </button>
          </>
        )}
        {outsideHidden > 0 && ` · ${outsideHidden} outside hidden`}
        {hubs > 0 && ` · ${hubs} widely used (⇢: edges in on focus)`}
        {shared > 0 && ` · ${shared} shared (edges in on focus)`}
        {denseHint && ' · point at a card to see its links'}
        {dirty && ' · uncommitted changes'}
        {checkStale && (
          <>
            {' · '}
            <button className="linkish recheck" disabled={checking} title="The repo changed since the rule check ran (a commit, an edit, a spec or the code index). Run it again." onClick={onRecheck}>
              {checking ? 'Rechecking…' : 'Check out of date: Recheck'}
            </button>
          </>
        )}
        {threadText && ` · ${threadText}`}
        {claims}
        {coverage && ` · coverage: ${coverage}`}
        {boundaries && ` · ${boundaries}`}
      </span>
      {legend}
      <span className="canvas-foot-right">
        {selectedCount > 1 && `${selectedCount} selected`}
        <button className={`ghost sm legend-toggle${legendOpen ? ' on' : ''}`} aria-expanded={legendOpen} title={legendOpen ? 'Hide the legend' : 'Show the legend: what the lines, marks and colors mean'} onClick={onLegend}>
          Legend {legendOpen ? '▾' : '▴'}
        </button>
        <button
          className={`icon ghost${helpOpen ? ' on' : ''}`}
          title="Canvas controls"
          aria-label="Canvas controls"
          aria-expanded={helpOpen}
          onClick={() => setHelpOpen((open) => !open)}
        >
          <Icon name="help" />
        </button>
        {helpOpen && (
          <div className="canvas-help" role="dialog" aria-label="Canvas controls">
            <div><kbd>Click</kbd> inspect a node or arrow</div>
            <div><kbd>Drag</kbd> canvas to pan, a node to move it</div>
            <div><kbd>Shift+drag</kbd> box-select</div>
            <div><kbd>⌘/Ctrl click</kbd> add to selection</div>
            <div><kbd>Scroll</kbd> pan · <kbd>Pinch</kbd> or <kbd>⌘/Ctrl scroll</kbd> zoom</div>
            <div><kbd>Double-click</kbd> drill in</div>
            <div><kbd>Right-click</kbd> actions</div>
            <div>Hover an arrow or zoom in to see its label</div>
            <div>Dense levels: point at a node to see its edges</div>
          </div>
        )}
      </span>
    </div>
  );
}
