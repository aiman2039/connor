import { claimsOverlay, type OverlayStatus } from '../chart/claims.js';
import { within } from '../chart/chartView.js';
import { layerIndex, layerModel } from '../layers/layers.js';
import type { CheckResponse, FlowEdge, FlowNode } from '../api/types.js';

/** How a cell relates to the spec: a claim status, or `code` (a dependency the check
 *  does not judge, for example from a parent into its own child). */
export type CellState = OverlayStatus | 'code';

/** One cell: row component `from` depends on column component `to`. */
export interface DsmCell {
  from: string;
  to: string;
  /** Symbols (functions, types, routes, manifest lines) that cross from `from` to `to`. */
  count: number;
  state: CellState;
  /** Edge labels, for the tooltip. */
  labels: string[];
  /** First `file:line` of the code edges. */
  evidence: string | null;
  /** Every code edge is a name or text match (imports, HTTP), which the check does not count. */
  inferred: boolean;
}

/** Fan-in, fan-out and instability of one row. */
export interface DsmMetrics {
  fanIn: number;
  fanOut: number;
  /** fanOut / (fanIn + fanOut); 0 when both are 0. */
  instability: number;
}

export type DsmOrder = 'topological' | 'layer' | 'name' | 'instability';

export interface Dsm {
  /** Component folders in row (and column) order. */
  folders: string[];
  /** `from→to` to cell. */
  cells: Map<string, DsmCell>;
  metrics: Map<string, DsmMetrics>;
  /** Rows of a cycle (they cannot be put in dependency order). */
  cyclic: Set<string>;
}

export const cellKey = (from: string, to: string) => `${from}→${to}`;

/** Count of names in a summary label: `a(), b, +4` is 6. */
export function summaryCount(summary: string | null | undefined): number {
  if (!summary) return 0;
  let n = 0;
  for (const part of summary.split(', ')) {
    const more = /^\+(\d+)$/.exec(part.trim());
    n += more ? Number(more[1]) : part.trim() ? 1 : 0;
  }
  return n;
}

/** Symbols one code edge carries. A SCIP edge has calls in `label` (or its types when
 *  there are no calls) and types in `dataType`; an HTTP edge has routes in `label`; a
 *  manifest edge counts once. */
export function edgeCount(edge: Pick<FlowEdge, 'label' | 'dataType' | 'inferred' | 'kind'>): number {
  if (edge.kind !== 'data-flow') return 1;
  if (edge.inferred) return Math.max(1, summaryCount(edge.label));
  if (edge.label && edge.label === edge.dataType) return Math.max(1, summaryCount(edge.dataType));
  return Math.max(1, summaryCount(edge.label) + summaryCount(edge.dataType));
}

/** Code edges between components: not containment, not declared `uses`, not model proposals. */
function isCodeEdge(edge: FlowEdge): boolean {
  return edge.kind !== 'contains' && edge.kind !== 'uses' && edge.kind !== 'proposal';
}

/** An edge `connor check` also counts: a resolved (SCIP) reference or a manifest line.
 *  Import-name matches (`call-import`) and textual HTTP matches are not. */
export function isCheckedEdge(edge: Pick<FlowEdge, 'kind' | 'inferred'>): boolean {
  return (edge.kind === 'data-flow' || edge.kind === 'dependency') && !edge.inferred;
}

/** Builds the matrix from the components graph and an optional check run. */
export function buildDsm(
  nodes: readonly Pick<FlowNode, 'id' | 'folder'>[],
  edges: readonly FlowEdge[],
  check: (Pick<CheckResponse, 'claims' | 'exceptions' | 'diagnostics' | 'cycles'> & Partial<Pick<CheckResponse, 'specs'>>) | null,
  order: DsmOrder = 'topological',
): Dsm {
  const folderOf = new Map(nodes.map((n) => [n.id, n.folder]));
  const all = [...new Set(nodes.map((n) => n.folder))].sort();
  const cells = new Map<string, DsmCell>();
  const cell = (from: string, to: string) => {
    const key = cellKey(from, to);
    let c = cells.get(key);
    if (!c) {
      c = { from, to, count: 0, state: 'code', labels: [], evidence: null, inferred: false };
      cells.set(key, c);
    }
    return c;
  };
  for (const edge of edges) {
    if (!isCodeEdge(edge)) continue;
    const from = folderOf.get(edge.from);
    const to = folderOf.get(edge.to);
    if (!from || !to || from === to) continue;
    const c = cell(from, to);
    c.inferred = (c.count === 0 || c.inferred) && !isCheckedEdge(edge);
    c.count += edgeCount(edge);
    if (edge.label) c.labels.push(edge.label);
    c.evidence ??= edge.evidence ?? null;
  }
  if (check) {
    const overlay = claimsOverlay(check.claims, check.exceptions, check.diagnostics, all, check.cycles);
    for (const o of overlay) {
      // `uses` of a missing folder (C0003) has no row; skip it.
      if (!all.includes(o.from) || !all.includes(o.to)) continue;
      // A `never` claim is not a dependency; only draw it where code reaches the folder.
      if (o.status === 'unchecked' && !cells.has(cellKey(o.from, o.to))) continue;
      cell(o.from, o.to).state = o.status;
    }
  }
  const metrics = new Map<string, DsmMetrics>();
  for (const f of all) metrics.set(f, { fanIn: 0, fanOut: 0, instability: 0 });
  for (const c of cells.values()) {
    if (!isDependency(c)) continue;
    metrics.get(c.from)!.fanOut += 1;
    metrics.get(c.to)!.fanIn += 1;
  }
  for (const m of metrics.values()) {
    m.instability = m.fanIn + m.fanOut === 0 ? 0 : m.fanOut / (m.fanIn + m.fanOut);
  }
  const { order: topo, cyclic } = dependencyOrder(all, cells);
  const folders =
    order === 'name'
      ? all
      : order === 'instability'
        ? [...all].sort((a, b) => metrics.get(a)!.instability - metrics.get(b)!.instability || a.localeCompare(b))
        : order === 'layer'
          ? byLayer(topo, check?.specs ?? [])
          : topo;
  return { folders, cells, metrics, cyclic };
}

/** Rows by spec layer, bottom layer first (so allowed, downward uses sit below the
 *  diagonal); rows with no layer go last. Inside a layer, dependencies first. */
function byLayer(topo: readonly string[], specs: NonNullable<CheckResponse['specs']>): string[] {
  const model = layerModel(specs);
  const rank = (f: string) => {
    const at = layerIndex(model, f);
    return at === null ? Number.MAX_SAFE_INTEGER : model.order.length - at;
  };
  const position = new Map(topo.map((f, i) => [f, i]));
  return [...topo].sort((a, b) => rank(a) - rank(b) || position.get(a)! - position.get(b)!);
}

/** A cell that counts for fan-in, fan-out and order: code the check also counts. A
 *  declared but unused `uses`, a parent into its own child (one scope) and a textual
 *  HTTP match do not. */
export function isDependency(c: Pick<DsmCell, 'from' | 'to' | 'count' | 'inferred'>): boolean {
  return c.count > 0 && !c.inferred && !within(c.to, c.from);
}

/** Rows with their dependencies first, so code edges sit below the diagonal and an edge
 *  above it is part of a cycle. Kahn's algorithm with ties by name; when only cycles are
 *  left, the row with the fewest unplaced dependencies goes next. `cyclic` holds the
 *  members of each cycle (strongly connected components of two or more). */
export function dependencyOrder(
  folders: readonly string[],
  cells: ReadonlyMap<string, Pick<DsmCell, 'from' | 'to' | 'count' | 'inferred'>>,
): { order: string[]; cyclic: Set<string> } {
  const deps = new Map<string, Set<string>>(folders.map((f) => [f, new Set()]));
  for (const c of cells.values()) {
    if (isDependency(c)) deps.get(c.from)?.add(c.to);
  }
  const order: string[] = [];
  const remaining = new Set(folders);
  const open = (f: string) => [...deps.get(f)!].filter((d) => remaining.has(d)).length;
  while (remaining.size > 0) {
    let ready = [...remaining].filter((f) => open(f) === 0).sort();
    if (ready.length === 0) {
      const next = [...remaining].sort((a, b) => open(a) - open(b) || a.localeCompare(b))[0]!;
      ready = [next];
    }
    for (const f of ready) {
      order.push(f);
      remaining.delete(f);
    }
  }
  return { order, cyclic: cycleMembers(folders, deps) };
}

/** Members of strongly connected components with two or more nodes (Tarjan). */
function cycleMembers(folders: readonly string[], deps: ReadonlyMap<string, Set<string>>): Set<string> {
  const index = new Map<string, number>();
  const low = new Map<string, number>();
  const stack: string[] = [];
  const onStack = new Set<string>();
  const out = new Set<string>();
  let next = 0;
  const visit = (v: string) => {
    index.set(v, next);
    low.set(v, next);
    next += 1;
    stack.push(v);
    onStack.add(v);
    for (const w of [...(deps.get(v) ?? [])].sort()) {
      if (!index.has(w)) {
        visit(w);
        low.set(v, Math.min(low.get(v)!, low.get(w)!));
      } else if (onStack.has(w)) {
        low.set(v, Math.min(low.get(v)!, index.get(w)!));
      }
    }
    if (low.get(v) !== index.get(v)) return;
    const scc: string[] = [];
    for (;;) {
      const w = stack.pop()!;
      onStack.delete(w);
      scc.push(w);
      if (w === v) break;
    }
    if (scc.length > 1) for (const w of scc) out.add(w);
  };
  for (const f of folders) if (!index.has(f)) visit(f);
  return out;
}

/** `0.67` style instability text. */
export function instabilityText(m: DsmMetrics): string {
  return m.fanIn + m.fanOut === 0 ? '–' : m.instability.toFixed(2);
}

/** Short row name: the last two path segments. */
export function shortName(folder: string): string {
  if (folder === '.') return '.';
  const parts = folder.split('/');
  return parts.slice(-2).join('/');
}

/** Legend key of a cell: its state, or `inferred` for an unchecked name match. */
export type LegendKey = CellState | 'inferred';

export function legendKey(c: Pick<DsmCell, 'state' | 'inferred'>): LegendKey {
  return c.state === 'code' && c.inferred ? 'inferred' : c.state;
}

/** Row names: the short name, or the whole folder when two short names are the same. */
export function rowNames(folders: readonly string[]): Map<string, string> {
  const seen = new Map<string, number>();
  for (const f of folders) seen.set(shortName(f), (seen.get(shortName(f)) ?? 0) + 1);
  return new Map(folders.map((f) => [f, seen.get(shortName(f))! > 1 ? f : shortName(f)]));
}

/** Counts of cells per legend key (cells with code or a claim). */
export function stateCounts(dsm: Pick<Dsm, 'cells'>): Map<LegendKey, number> {
  const out = new Map<LegendKey, number>();
  for (const c of dsm.cells.values()) out.set(legendKey(c), (out.get(legendKey(c)) ?? 0) + 1);
  return out;
}
