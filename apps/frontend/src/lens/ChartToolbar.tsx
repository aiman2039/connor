import type { OutsidePref } from '../chart/density.js';
import { Popover } from '../ui/Popover.js';
import { Select } from '../ui/Select.js';
import { LENSES, type Lens } from './lens.js';
import { LensControls, type LensControlsProps } from './LensControls.js';

/** Filters that work in every lens. */
export interface FilterProps {
  route: { picking: boolean; shown: boolean; canStart: boolean; onToggle: () => void; onClear: () => void };
  role: { value: string; roles: readonly string[]; disabled: boolean; onChange: (role: string) => void };
  outside: { value: OutsidePref; hidden: boolean; disabled: boolean; onChange: (pref: OutsidePref) => void };
  layer: { on: boolean; disabled: boolean; title: string; onToggle: () => void };
  trace: { canRun: boolean; shown: boolean; onRun: () => void; onClear: () => void };
}

interface Props {
  lens: Lens;
  onLens: (lens: Lens) => void;
  /** Lenses apply to the components view only. */
  enabled: boolean;
  filters: FilterProps;
  controls: LensControlsProps;
}

/** The lens selector (one segmented control) and the options panel: the active lens's
 *  controls, then the filters. */
export function ChartToolbar({ lens, onLens, enabled, filters, controls }: Props) {
  const active = [
    (filters.route.picking || filters.route.shown) && 'route',
    filters.role.value && 'role',
    filters.layer.on && 'layer',
    filters.trace.shown && 'trace',
  ].filter((x): x is string => Boolean(x));
  const current = enabled ? lens : 'structure';
  return (
    <>
      <div className="seg lens-seg" role="group" aria-label="Lens">
        {LENSES.map((l, i) => (
          <button
            key={l.id}
            className={current === l.id ? 'on' : ''}
            aria-pressed={current === l.id}
            disabled={!enabled && l.id !== 'structure'}
            title={`${l.hint} (${i + 1})`}
            onClick={() => onLens(l.id)}
          >
            {l.label}
          </button>
        ))}
      </div>
      <Select<Lens>
        className="lens-select"
        value={current}
        aria-label="Lens"
        disabled={!enabled}
        options={LENSES.map((l) => ({ value: l.id, label: `Lens: ${l.label}` }))}
        onChange={onLens}
      />
      <Popover
        label={active.length ? `Options · ${active.length}` : 'Options'}
        title={active.length ? `Filters on: ${active.join(', ')}` : 'Lens options and filters'}
        on={active.length > 0}
        className="overlays"
      >
        <div className="overlay-grid">
          {enabled && <LensControls lens={lens} {...controls} />}
          <span className="overlay-sep" aria-hidden="true" />
          <Filters {...filters} />
        </div>
      </Popover>
    </>
  );
}

function Filters({ route, role, outside, layer, trace }: FilterProps) {
  return (
    <>
      <span className="overlay-label">Route</span>
      <div className="overlay-row">
        <button
          className={route.picking ? 'on' : ''}
          disabled={!route.canStart && !route.picking}
          title="Highlight the shortest dependency route from the selected node to the next node you click"
          onClick={route.onToggle}
        >
          {route.picking ? 'Pick target…' : 'Route'}
        </button>
        {route.shown && <button onClick={route.onClear}>Clear route</button>}
      </div>

      <span className="overlay-label">Role</span>
      <Select
        value={role.value}
        disabled={role.disabled}
        title="Show only components with this role"
        aria-label="Role filter"
        options={[{ value: '', label: 'Role: all' }, ...role.roles.map((r) => ({ value: r, label: r }))]}
        onChange={role.onChange}
      />

      <span className="overlay-label">Outside</span>
      <Select
        value={outside.value}
        disabled={outside.disabled}
        title="Stubs for components outside this folder. Auto hides them on dense levels."
        aria-label="Outside components"
        options={[
          { value: 'auto', label: `Outside: auto (${outside.hidden ? 'hidden' : 'shown'})` },
          { value: 'show', label: 'Outside: show' },
          { value: 'hide', label: 'Outside: hide' },
        ]}
        onChange={(v) => outside.onChange(v as OutsidePref)}
      />

      <span className="overlay-label">Layer</span>
      <div className="overlay-row">
        <button className={layer.on ? 'on' : ''} aria-pressed={layer.on} disabled={layer.disabled} title={layer.title} onClick={layer.onToggle}>
          By layer
        </button>
      </div>

      <span className="overlay-label">Trace</span>
      <div className="overlay-row">
        <button onClick={trace.onRun} disabled={!trace.canRun} title="Walk calls and data flow from the selected node">
          Trace
        </button>
        {trace.shown && <button onClick={trace.onClear}>Clear trace</button>}
      </div>
    </>
  );
}
