import type { CheckDiagnostic, SpecMachine, SpecView } from '../api/types.js';

/** One composed state of a trace: the state of each machine, by machine name. */
export interface TraceState {
  at: Record<string, string>;
  /** The value of each machine variable, by `<machine>.<var>` (#692). */
  vars: Record<string, number>;
  /** The event that led here; `null` for the first state and the first after a gap. */
  via: string | null;
  /** Its place in the whole trace (0 = the initial state), counting hidden states. */
  index: number;
}

/** A trace as `connor check` prints it in a C0017 compose finding. */
export interface ParsedTrace {
  states: TraceState[];
  /** States the message leaves out between the first and last ones of a long trace. */
  hidden: number;
}

/** A C0017 finding of a `compose` block that has this machine, with its trace. */
export interface Counterexample {
  /** The component whose `.connor.md` has the `compose` block. */
  component: string;
  composition: string;
  line: number | null;
  /** The message without the trace: `deadlock: …`, `` `always …` is broken``. */
  headline: string;
  trace: ParsedTrace;
}

const PAIR = String.raw`[\w-]+\.[\w-]+(?:=-?\d+)?`;
const STATE = String.raw`\((?:${PAIR})(?:, ${PAIR})*\)`;
const TOKEN = new RegExp(String.raw`(${STATE})|-([\w-]+)->|… (\d+) more states …`, 'g');

/** Reads `(m.a, n.x) -start-> (m.b, n.x) … 53 more states … (m.done, n.y)` out of a
 *  message (the format of `ComposeHelpers::search` in the backend). A variable shows as
 *  `m.retries=1` after its machine's state. */
export function parseTrace(message: string): { headline: string; trace: ParsedTrace } | null {
  const start = message.search(new RegExp(STATE));
  if (start < 0) return null;
  const headline = message.slice(0, start).replace(/:\s*$/, '');
  const states: TraceState[] = [];
  let hidden = 0;
  let pending: string | null = null;
  let gap = false;
  for (const match of message.slice(start).matchAll(TOKEN)) {
    const [, state, event, more] = match;
    if (state) {
      const at: Record<string, string> = {};
      const vars: Record<string, number> = {};
      for (const pair of state.slice(1, -1).split(', ')) {
        const eq = pair.indexOf('=');
        if (eq >= 0) {
          vars[pair.slice(0, eq)] = Number(pair.slice(eq + 1));
          continue;
        }
        const dot = pair.indexOf('.');
        at[pair.slice(0, dot)] = pair.slice(dot + 1);
      }
      const index = states.length + hidden;
      states.push({ at, vars, via: gap ? null : pending, index });
      pending = null;
      gap = false;
    } else if (event) {
      pending = event;
    } else if (more) {
      hidden += Number(more);
      gap = true;
      pending = null;
    }
  }
  return states.length > 0 ? { headline, trace: { states, hidden } } : null;
}

/** True when the composition (in `owner`'s spec) names `machine` of `component`. */
function composes(owner: string, refs: readonly { folder?: string; name: string }[], component: string, machine: string): boolean {
  return refs.some((r) => r.name === machine && (r.folder ?? owner) === component);
}

/** The C0017 findings with a trace of every `compose` block that has this machine. */
export function counterexamples(
  component: string,
  machine: Pick<SpecMachine, 'name'>,
  specs: readonly SpecView[],
  diagnostics: readonly CheckDiagnostic[],
): Counterexample[] {
  const out: Counterexample[] = [];
  for (const spec of specs) {
    for (const c of spec.compositions ?? []) {
      if (!composes(spec.component, c.machines, component, machine.name)) continue;
      for (const d of diagnostics) {
        if (d.code !== 'C0017' || d.component !== spec.component || d.target !== c.name) continue;
        const parsed = parseTrace(d.message);
        if (!parsed) continue;
        const headline = parsed.headline.replace(`machine \`${c.name}\`: `, '');
        out.push({ component: spec.component, composition: c.name, line: d.line, headline, trace: parsed.trace });
      }
    }
  }
  return out;
}

/** What the diagram highlights for one machine of a trace. */
export interface TraceMarks {
  /** State -> the trace positions where the machine is in it. */
  states: Map<string, number[]>;
  /** Edge id (`from->to`) -> the trace positions of the steps the machine takes on it. */
  edges: Map<string, number[]>;
  /** The machine's state in the last composed state of the trace. */
  last: string | null;
}

/** The trace seen from one machine: its states and the steps it takes. */
export function traceMarks(trace: ParsedTrace, machine: Pick<SpecMachine, 'name' | 'transitions'>): TraceMarks {
  const states = new Map<string, number[]>();
  const edges = new Map<string, number[]>();
  const push = (map: Map<string, number[]>, key: string, at: number) => map.set(key, [...(map.get(key) ?? []), at]);
  let previous: string | null = null;
  for (const step of trace.states) {
    const state = step.at[machine.name];
    if (state === undefined) continue;
    push(states, state, step.index);
    const from = previous;
    if (from !== null && step.via && machine.transitions.some((t) => t.from === from && t.to === state && t.event === step.via)) {
      push(edges, `${from}->${state}`, step.index);
    }
    previous = state;
  }
  const lastState = trace.states.at(-1)?.at[machine.name] ?? null;
  return { states, edges, last: lastState };
}
