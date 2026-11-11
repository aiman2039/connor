import type { CheckClaim, CheckDiagnostic, CheckException, RunPhaseView, SpecEndpoint, SpecMachine, SpecView } from '../api/types.js';

export type TransitionVerdict = CheckClaim['verdict']['state'];

/** Worse verdicts win when transitions share an edge. */
const RANK: Record<TransitionVerdict, number> = { proven: 0, excepted: 1, unchecked: 2, open: 3, violated: 4 };

export interface MachineState {
  id: string;
  initial: boolean;
  terminal: boolean;
}

/** One declared transition with the verdict of its claim. */
export interface MachineEvent {
  event: string;
  line: number;
  verdict: TransitionVerdict;
  /** The finding (C0016) or the reason it was not checked. */
  detail: string | null;
}

/** All transitions between two states, drawn as one edge with stacked event labels. */
export interface MachineEdge {
  id: string;
  from: string;
  to: string;
  events: MachineEvent[];
  verdict: TransitionVerdict;
}

export interface MachineInvariant {
  /** As written: `paused -> calling_model via running_tools`, `never ended -> idle`. */
  text: string;
  line: number;
  /** The C0017 finding on its line; `null` when it holds. */
  finding: string | null;
  /** An `allow C0017` covers the finding. */
  allowed: boolean;
}

export interface MachineModel {
  states: MachineState[];
  edges: MachineEdge[];
  invariants: MachineInvariant[];
  /** C0016 / C0017 findings of the machine that are not on a transition or an invariant
   *  line (an unknown enum, a code transition the spec does not list, a dead end). */
  findings: { line: number | null; code: string; message: string }[];
  /** `folder.Symbol` of the code enum: the run phase stream names its machine by it. */
  endpoint: string;
}

/** `folder.Symbol`, as a spec writes an endpoint (`.Symbol` at the root). */
export function endpointKey(endpoint: SpecEndpoint): string {
  if (!endpoint.symbol) return endpoint.folder;
  return endpoint.folder === '.' ? `.${endpoint.symbol}` : `${endpoint.folder}.${endpoint.symbol}`;
}

/** The claim id of a transition (`ClaimIds::transition` in the backend). */
export function transitionClaimId(component: string, machine: string, t: { from: string; event: string; to: string }): string {
  return `${component}|machine|${machine}|${t.from}|${t.event}|${t.to}`;
}

/** The `machine` block `name` of `component` in a check's specs. */
export function findMachine(
  specs: readonly SpecView[] | undefined,
  open: { component: string; name: string } | null,
): { component: string; machine: SpecMachine } | null {
  if (!open) return null;
  const machine = specs?.find((s) => s.component === open.component)?.machines?.find((m) => m.name === open.name);
  return machine ? { component: open.component, machine } : null;
}

/** The React key of the open machine diagram. Opening another machine mounts a new
 *  diagram, with its own layout, fitted view and first counterexample trace, instead of
 *  keeping the last machine's viewport (which left the new states off screen) and trace pick. */
export function machineViewKey(open: { component: string; machine: Pick<SpecMachine, 'name'> }): string {
  return JSON.stringify([open.component, open.machine.name]);
}

/** States, merged edges, invariants and findings of one `machine` block, with verdicts. */
export function machineModel(
  component: string,
  machine: SpecMachine,
  claims: readonly CheckClaim[],
  diagnostics: readonly CheckDiagnostic[],
  exceptions: readonly CheckException[] = [],
): MachineModel {
  const byId = new Map(claims.map((c) => [c.id, c]));
  const order: string[] = [];
  const seen = (s: string) => {
    if (!order.includes(s)) order.push(s);
  };
  seen(machine.initial);
  for (const t of machine.transitions) {
    seen(t.from);
    seen(t.to);
  }
  for (const s of machine.terminal) seen(s);
  const terminal = new Set(machine.terminal);
  const states = order.map((id) => ({ id, initial: id === machine.initial, terminal: terminal.has(id) }));

  const edges = new Map<string, MachineEdge>();
  for (const t of machine.transitions) {
    const claim = byId.get(transitionClaimId(component, machine.name, t));
    const verdict: TransitionVerdict = claim?.verdict.state ?? 'unchecked';
    const detail = claim?.detail ?? (claim?.verdict.state === 'unchecked' ? claim.verdict.why : claim ? null : 'no claim in this check');
    const id = `${t.from}->${t.to}`;
    const edge = edges.get(id) ?? { id, from: t.from, to: t.to, events: [], verdict };
    edge.events.push({ event: t.event, line: t.line, verdict, detail });
    if (RANK[verdict] > RANK[edge.verdict]) edge.verdict = verdict;
    edges.set(id, edge);
  }

  const ofMachine = diagnostics.filter(
    (d) => d.component === component && d.target === machine.name && (d.code === 'C0016' || d.code === 'C0017'),
  );
  const allowed = exceptions.some((e) => e.component === component && e.target === machine.name && e.code === 'C0017');
  const invariants = machine.invariants.map((inv) => ({
    text: inv.via === null ? `never ${inv.from} -> ${inv.to}` : `${inv.from} -> ${inv.to} via ${inv.via}`,
    line: inv.line,
    finding: ofMachine.find((d) => d.code === 'C0017' && d.line === inv.line)?.message ?? null,
    allowed,
  }));
  const placed = new Set([...machine.transitions.map((t) => t.line), ...machine.invariants.map((i) => i.line)]);
  const findings = ofMachine
    .filter((d) => d.line === null || !placed.has(d.line))
    .map((d) => ({ line: d.line, code: d.code, message: d.message }));
  return {
    states,
    edges: [...edges.values()].sort((a, b) => a.id.localeCompare(b.id)),
    invariants,
    findings,
    endpoint: endpointKey(machine.states_enum),
  };
}

/** The live state and edge to highlight: only for the machine the run phase names. */
export function liveMarks(model: Pick<MachineModel, 'endpoint' | 'edges'>, view: RunPhaseView | null): { state: string | null; edge: string | null } {
  if (!view || view.machine !== model.endpoint) return { state: null, edge: null };
  const last = view.last;
  const edge = last ? (model.edges.find((e) => e.from === last.from && e.to === last.to)?.id ?? null) : null;
  return { state: view.phase, edge };
}

/** `17 proven · 1 violated` over the transitions. */
export function machineSummary(model: Pick<MachineModel, 'edges'>): string {
  const counts = new Map<TransitionVerdict, number>();
  for (const e of model.edges) for (const ev of e.events) counts.set(ev.verdict, (counts.get(ev.verdict) ?? 0) + 1);
  return (['proven', 'violated', 'open', 'excepted', 'unchecked'] as const)
    .filter((s) => counts.has(s))
    .map((s) => `${counts.get(s)} ${s}`)
    .join(' · ');
}
