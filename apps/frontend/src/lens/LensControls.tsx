import { useRef } from 'react';

import type { AgentThreadHeader, FindingsTrend, PlanProposal } from '../api/types.js';
import { HistoryControls } from '../chart/HistoryControls.js';
import { PlanControls } from '../threadmap/PlanControls.js';
import { ThreadControls } from '../threadmap/ThreadControls.js';
import { Select } from '../ui/Select.js';
import type { Lens } from './lens.js';

/** The controls of each lens; only the active lens's controls are shown. */
export interface LensControlsProps {
  /** Schematic: the proven `uses` one band down, hidden by default (the arrow budget). */
  schematic: { adjacent: number; shown: boolean; onToggle: () => void };
  /** Layer view (Schematic and Code lenses): cards in bands by their spec `layer`. */
  layer: { on: boolean; disabled: boolean; title: string; onToggle: () => void };
  rules: {
    checking: boolean;
    onRecheck: () => void;
    boundariesOn: boolean;
    boundariesEnabled: boolean;
    onBoundaries: () => void;
  };
  flow: {
    value: string;
    options: { value: string; label: string }[];
    loading: boolean;
    onFocus: () => void;
    onChange: (key: string) => void;
  };
  thread: {
    threads: readonly AgentThreadHeader[];
    value: string;
    onChange: (id: string) => void;
    onRefresh: () => void;
  };
  /** The plan of the open thread and the picked step (1-based; `null` = all). */
  plan: { proposal: PlanProposal | null; step: number | null; onStep: (step: number | null) => void };
  change: {
    base: string;
    onBase: (base: string) => void;
    compareOn: boolean;
    onCompare: () => void;
    trend: FindingsTrend | null;
    onTrend: () => void;
    trendPick: number | null;
    onPick: (index: number) => void;
    heatOn: boolean;
    onHeat: () => void;
    staleOn: boolean;
    onStale: () => void;
    staleList: readonly string[];
    onRefreshStale: () => void;
    busy: boolean;
  };
  runtime: {
    loaded: boolean;
    onLoad: (file: File) => void;
    undeclaredOn: boolean;
    onUndeclared: () => void;
    onClear: () => void;
    busy: boolean;
    checking: boolean;
  };
}

/** The `By layer` row of the Schematic and Code lenses. */
function LayerControl({ on, disabled, title, onToggle }: LensControlsProps['layer']) {
  return (
    <>
      <span className="overlay-label">Layer</span>
      <div className="overlay-row">
        <button className={on ? 'on' : ''} aria-pressed={on} disabled={disabled} title={title} onClick={onToggle}>
          By layer
        </button>
      </div>
    </>
  );
}

/** Rows of the options panel for `lens` (labels in the first grid column). */
export function LensControls({ lens, ...props }: LensControlsProps & { lens: Lens }) {
  switch (lens) {
    case 'structure':
      return (
        <>
          <span className="overlay-label">Structure</span>
          <span className="muted">Plain dependency edges; no overlay.</span>
          <LayerControl {...props.layer} />
        </>
      );
    case 'schematic':
      return (
        <>
          <span className="overlay-label">Schematic</span>
          <span className="muted">Bands from spec layers (else from `uses`); edges are the check's claims. Only findings are red.</span>
          <span className="overlay-label">Adjacent</span>
          <div className="overlay-row">
            <button
              className={props.schematic.shown ? 'on' : ''}
              aria-pressed={props.schematic.shown}
              disabled={props.schematic.adjacent === 0}
              title="Proven `uses` that go one band down. Skips over a band and every finding are always drawn."
              onClick={props.schematic.onToggle}
            >
              {props.schematic.shown ? `Adjacent: ${props.schematic.adjacent} shown` : `Adjacent: ${props.schematic.adjacent} hidden`}
            </button>
          </div>
          <LayerControl {...props.layer} />
          <RulesControls {...props.rules} />
        </>
      );
    case 'rules':
      return <RulesControls {...props.rules} />;
    case 'flow':
      return <FlowControls {...props.flow} />;
    case 'change':
      return <ChangeControls {...props.change} />;
    case 'runtime':
      return <RuntimeControls {...props.runtime} />;
    case 'thread':
      return <ThreadControls {...props.thread} disabled={false} />;
    case 'plan':
      return <PlanControls {...props.plan} />;
  }
}

function RulesControls(p: LensControlsProps['rules']) {
  return (
    <>
      <span className="overlay-label">Rules</span>
      <div className="overlay-row">
        <button disabled={p.checking} onClick={p.onRecheck} title="Run `connor check` again">
          {p.checking ? 'Checking…' : 'Recheck'}
        </button>
        <button
          className={p.boundariesOn ? 'on' : ''}
          aria-pressed={p.boundariesOn}
          disabled={!p.boundariesEnabled}
          onClick={p.onBoundaries}
          title="Select a card to mark its proven `never` rules: red hatched = it never reaches that card (dashed: `never direct`), grey `never →` (⊘ on small cards) = that card never reaches it"
        >
          Boundaries
        </button>
      </div>
    </>
  );
}

function FlowControls(p: LensControlsProps['flow']) {
  return (
    <>
      <span className="overlay-label">Flow</span>
      <Select
        value={p.value}
        title="Draw a flow declared in a .connor.md"
        aria-label="Flow"
        onFocus={p.onFocus}
        options={[{ value: '', label: p.loading ? 'Loading flows…' : 'Flow: none' }, ...p.options]}
        onChange={p.onChange}
      />
    </>
  );
}

function ChangeControls(p: LensControlsProps['change']) {
  return (
    <>
      <span className="overlay-label">Compare</span>
      <div className="input-group">
        <input
          className="compare-base"
          value={p.base}
          title="Base revision for Compare (e.g. HEAD~10, a sha, a branch)"
          aria-label="Compare base revision"
          onChange={(e) => p.onBase(e.target.value)}
        />
        <button
          className={p.compareOn ? 'on' : ''}
          disabled={!p.base.trim()}
          title="Diff the components graph at the base revision with the working tree"
          onClick={p.onCompare}
        >
          Compare
        </button>
      </div>
      <HistoryControls trend={p.trend} disabled={false} onToggle={p.onTrend} pick={p.trendPick} onPick={p.onPick} />
      <span className="overlay-label">Shade</span>
      <div className="overlay-row">
        <button
          className={p.heatOn ? 'on' : ''}
          aria-pressed={p.heatOn}
          title="Shade components by files changed in the last 10 commits plus uncommitted work"
          onClick={p.onHeat}
        >
          Heat
        </button>
        <button
          className={p.staleOn ? 'on' : ''}
          aria-pressed={p.staleOn}
          title="Fade components whose code facts did not change since their description was reviewed"
          onClick={p.onStale}
        >
          Stale
        </button>
        <button
          disabled={p.staleList.length === 0 || p.busy}
          title={p.staleList.length ? `Ask the model to rewrite: ${p.staleList.join(', ')}` : 'No stale components'}
          onClick={p.onRefreshStale}
        >
          Refresh stale ({p.staleList.length})
        </button>
      </div>
    </>
  );
}

function RuntimeControls(p: LensControlsProps['runtime']) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <span className="overlay-label">Runtime</span>
      <div className="overlay-row">
        <input
          ref={input}
          type="file"
          accept=".jsonl,.json,.log,.ndjson,application/x-ndjson,application/json,text/plain"
          hidden
          onChange={(e) => {
            const file = e.target.files?.[0];
            e.target.value = '';
            if (file) p.onLoad(file);
          }}
        />
        <button
          className={p.loaded ? 'on' : ''}
          disabled={p.busy}
          title="Load a JSON-lines trace from tracing_subscriber (fmt().json().with_span_list(true).with_file(true)) and draw the calls seen between components"
          onClick={() => input.current?.click()}
        >
          Load trace…
        </button>
        <button
          className={p.undeclaredOn ? 'on' : ''}
          aria-pressed={p.undeclaredOn}
          disabled={p.checking}
          title="Mark runtime edges that the caller's .connor.md does not declare in `uses` (red = undeclared at runtime)"
          onClick={p.onUndeclared}
        >
          Undeclared
        </button>
        {p.loaded && <button onClick={p.onClear}>Clear</button>}
      </div>
    </>
  );
}
