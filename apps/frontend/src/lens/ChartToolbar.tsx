import type { OutsidePref } from '../chart/density.js';
import { Popover } from '../ui/Popover.js';
import { useUiMode } from '../ui/uiMode.js';
import { Select } from '../ui/Select.js';
import { LENSES, layerLens, type Lens } from './lens.js';
import { LensControls, type LensControlsProps } from './LensControls.js';

/** Filters that work in every lens. */
export interface FilterProps {
  route: { picking: boolean; shown: boolean; canStart: boolean; onToggle: () => void; onClear: () => void };
  role: { value: string; roles: readonly string[]; disabled: boolean; onChange: (role: string) => void };
  outside: { value: OutsidePref; hidden: boolean; disabled: boolean; onChange: (pref: OutsidePref) => void };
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

/** The Lens menu (keys `1`–`8` pick a lens too): the lenses, then the active lens's
 *  options, then the tools on the selected card (Route, Trace). Its button names the lens. */
export function ChartToolbar({ lens, onLens, enabled, filters, controls }: Props) {
  const active = [
    (filters.route.picking || filters.route.shown) && 'route',
    enabled && layerLens(lens) && controls.layer.on && 'layer',
    filters.trace.shown && 'trace',
  ].filter((x): x is string => Boolean(x));
  const { mode } = useUiMode();
  const simple = mode === 'simple';
  const current = enabled ? lens : 'structure';
  // The plan has its own tab (Plan, beside Chart): its board replaces the lens controls.
  if (enabled && lens === 'plan') return null;
  // Simple mode offers the lenses with a plain name, and none of the per-lens options.
  const lenses = LENSES.filter((l) => l.id !== 'plan' && (!simple || l.simple || l.id === current)).map((l) => (simple && l.simple ? { ...l, ...l.simple } : l));
  const label = lenses.find((l) => l.id === current)?.label ?? current;
  return (
    <Popover
      label={`${simple ? 'Show' : 'Lens'}: ${label}${active.length ? ` · ${active.length}` : ''}`}
      title={active.length ? `Lens: what the chart shows (keys 1–8). On: ${active.join(', ')}` : 'Lens: what the lines and colors on the chart show (keys 1–8)'}
      on={active.length > 0}
      className="overlays lens-menu"
      alignRight
    >
      <div className="lens-list" role="group" aria-label="Lens">
        {lenses.map((l, i) => (
          <button key={l.id} type="button" className={l.id === current ? 'on' : ''} aria-pressed={l.id === current} disabled={!enabled} title={l.hint} onClick={() => l.id !== current && onLens(l.id)}>
            <span className="lens-name">{l.label}</span>
            <span className="lens-detail">{l.short}</span>
            {!simple && <kbd>{i + 1}</kbd>}
          </button>
        ))}
      </div>
      {!simple && (
        <div className="overlay-grid">
          {enabled && <LensControls lens={lens} {...controls} />}
          <span className="overlay-sep" aria-hidden="true" />
          <CardTools {...filters} />
        </div>
      )}
    </Popover>
  );
}

/** Tools on the selected card, in every lens: a route to another card, a call trace. */
function CardTools({ route, trace }: FilterProps) {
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

/** Which cards show, in every lens: by role, and the stubs of outside components. In the View menu. */
export function ShowFilters({ role, outside }: Pick<FilterProps, 'role' | 'outside'>) {
  return (
    <div className="overlay-grid">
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
    </div>
  );
}
