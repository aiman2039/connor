import type { CheckResponse } from '../api/types.js';
import { machineModel, machineSummary } from './machineView.js';

interface Props {
  /** The selected component's folder; nothing is shown without one. */
  component: string | undefined;
  /** Nothing is shown without a check run. */
  check: CheckResponse | null;
  onOpen: (machine: { component: string; name: string }) => void;
}

/** Inspector section: the `machine` blocks of the selected component, with `Open`. */
export function MachineList({ component, check, onOpen }: Props) {
  if (component === undefined || !check) return null;
  const machines = check.specs.find((s) => s.component === component)?.machines ?? [];
  if (machines.length === 0) return null;
  return (
    <div className="inspector-section">
      <h4>State machines</h4>
      <ul className="spec-list">
        {machines.map((m) => {
          const model = machineModel(component, m, check.claims, check.diagnostics, check.exceptions);
          const broken = model.findings.length + model.invariants.filter((i) => i.finding && !i.allowed).length;
          return (
            <li key={m.name}>
              <strong>{m.name}</strong>{' '}
              <span className="muted">
                {model.states.length} states · {machineSummary(model)}
                {broken > 0 ? ` · ${broken} finding${broken > 1 ? 's' : ''}` : ''}
              </span>{' '}
              <button className="linkish" title="Show the state diagram in the center view" onClick={() => onOpen({ component, name: m.name })}>
                Open
              </button>
            </li>
          );
        })}
      </ul>
    </div>
  );
}
