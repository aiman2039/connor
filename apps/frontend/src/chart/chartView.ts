import { SPEC_FILE, componentFile } from '../files/componentFiles.js';
import type { CheckCycle, CheckDiagnostic, ComponentIntent, FlowEdge, FlowNode, GraphDiff, NodeStatus, SpecFlow, SpecView } from '../api/types.js';

/** Stable identity of a directed edge between two nodes. */
export function edgeKey(edge: Pick<FlowEdge, 'from' | 'to'>): string {
  return `${edge.from}→${edge.to}`;
}

/** While a trace is shown, keep only the edges the trace walked (its path), not every
 *  edge that happens to connect two traced nodes. `null` = no trace active. */
export function keepTraceEdges<T extends Pick<FlowEdge, 'from' | 'to'>>(
  edges: T[],
  traceEdges: ReadonlySet<string> | null,
): T[] {
  return traceEdges ? edges.filter((e) => traceEdges.has(edgeKey(e))) : edges;
}

/** How a dependency between two components relates to the spec. Worse statuses win. */
export type OverlayStatus = 'ok' | 'unused' | 'undeclared' | 'cycle' | 'forbidden';
const RANK: Record<OverlayStatus, number> = { ok: 0, unused: 1, undeclared: 2, cycle: 3, forbidden: 4 };

export interface OverlayEdge {
  /** Visible folders (nested components roll up to their nearest visible ancestor). */
  from: string;
  to: string;
  status: OverlayStatus;
  /** Underlying component pairs, e.g. `apps/cli → apps/backend/src/spec`. */
  pairs: string[];
}

/** True when `path` is `folder` or inside it (`.` contains everything). */
export function within(path: string, folder: string): boolean {
  return folder === '.' || path === folder || path.startsWith(`${folder}/`);
}

/** Path depth: `.` is 0, `a/b` is 2. */
function depth(folder: string): number {
  return folder === '.' ? 0 : folder.split('/').length;
}

/** The deepest visible folder that contains `folder`; `null` if none does. */
export function visibleOwner(folder: string, visible: readonly string[]): string | null {
  let best: string | null = null;
  for (const v of visible) {
    if (within(folder, v) && (best === null || depth(v) > depth(best))) best = v;
  }
  return best;
}

/** Folder a finding belongs to: its component, else the folder of its file. */
export function findingFolder(d: Pick<CheckDiagnostic, 'component' | 'file'>): string {
  if (d.component) return d.component;
  const cut = d.file.lastIndexOf('/');
  return cut > 0 ? d.file.slice(0, cut) : '.';
}

/** Declared and real dependencies, colored by their check status and rolled up to the
 *  visible nodes. Edges that stay inside one visible node are dropped. */
export function violationOverlay(
  intents: readonly ComponentIntent[],
  diagnostics: readonly CheckDiagnostic[],
  visible: readonly string[],
  cycles: readonly Pick<CheckCycle, 'edges'>[] = [],
): OverlayEdge[] {
  const pairs = new Map<string, OverlayStatus>();
  const set = (from: string, to: string, status: OverlayStatus) => {
    const key = `${from}→${to}`;
    const prev = pairs.get(key);
    if (!prev || RANK[status] > RANK[prev]) pairs.set(key, status);
  };
  for (const intent of intents) for (const to of intent.uses) set(intent.component, to, 'ok');
  for (const d of diagnostics) {
    if (!d.component || !d.target) continue;
    if (d.code === 'C0005') set(d.component, d.target, 'unused');
    if (d.code === 'C0004') set(d.component, d.target, 'undeclared');
    if (d.code === 'C0010') set(d.component, d.target, 'forbidden');
  }
  for (const cycle of cycles) for (const e of cycle.edges) set(e.from, e.to, 'cycle');
  const rolled = new Map<string, OverlayEdge>();
  for (const [key, status] of pairs) {
    const [from, to] = key.split('→') as [string, string];
    const vFrom = visibleOwner(from, visible);
    const vTo = visibleOwner(to, visible);
    if (!vFrom || !vTo || vFrom === vTo) continue;
    const rkey = `${vFrom}→${vTo}`;
    const edge = rolled.get(rkey) ?? { from: vFrom, to: vTo, status, pairs: [] };
    if (RANK[status] > RANK[edge.status]) edge.status = status;
    edge.pairs.push(`${from} → ${to}`);
    rolled.set(rkey, edge);
  }
  return [...rolled.values()].sort((a, b) => (a.from + a.to).localeCompare(b.from + b.to));
}

/** A box behind the visible cards of one dependency cycle. */
export interface CycleHull {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  label: string;
}

const HULL_PAD = 14;

/** One hull per cycle that still shows two or more cards at this level. `cards` are the
 *  cards on the canvas, by folder. Members roll up to their nearest visible folder. */
export function cycleHulls(
  cycles: readonly Pick<CheckCycle, 'id' | 'members'>[],
  cards: readonly { folder: string; x: number; y: number }[],
  size: { width: number; height: number },
): CycleHull[] {
  const visible = cards.map((c) => c.folder);
  return cycles.flatMap((cycle) => {
    const owners = new Set(cycle.members.flatMap((m) => visibleOwner(m, visible) ?? []));
    const boxes = cards.filter((c) => owners.has(c.folder));
    if (boxes.length < 2) return [];
    const x = Math.min(...boxes.map((b) => b.x)) - HULL_PAD;
    const y = Math.min(...boxes.map((b) => b.y)) - HULL_PAD;
    return [
      {
        id: `hull-${cycle.id}`,
        x,
        y,
        width: Math.max(...boxes.map((b) => b.x)) + size.width + HULL_PAD - x,
        height: Math.max(...boxes.map((b) => b.y)) + size.height + HULL_PAD - y,
        label: `cycle · ${cycle.members.length} components`,
      },
    ];
  });
}

/** Number of findings per visible folder. */
export function findingsByFolder(
  diagnostics: readonly CheckDiagnostic[],
  visible: readonly string[],
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const d of diagnostics) {
    const owner = visibleOwner(findingFolder(d), visible);
    if (owner) counts.set(owner, (counts.get(owner) ?? 0) + 1);
  }
  return counts;
}

/** One flow step drawn on the chart. */
export interface FlowStepEdge {
  from: string;
  to: string;
  /** `1. execute → run` */
  label: string;
  /** No code behind the step (C0011). */
  open: boolean;
}

/** Identifies a flow across specs: `component:flow`. */
export function flowKey(spec: Pick<SpecView, 'component'>, flow: Pick<SpecFlow, 'name'>): string {
  return `${spec.component}:${flow.name}`;
}

/** Numbered step edges between visible nodes, plus the visible folders the flow touches.
 *  Steps inside one visible node keep their number but draw no edge. */
export function flowOverlay(
  spec: Pick<SpecView, 'component'>,
  flow: SpecFlow,
  diagnostics: readonly CheckDiagnostic[],
  visible: readonly string[],
): { edges: FlowStepEdge[]; nodes: Set<string> } {
  const specFile = componentFile(spec.component, SPEC_FILE);
  const openLines = new Set(
    diagnostics
      .filter((d) => d.code === 'C0011' && d.target === flow.name && d.file === specFile)
      .map((d) => d.line),
  );
  const edges: FlowStepEdge[] = [];
  const nodes = new Set<string>();
  flow.steps.forEach((step, index) => {
    const from = visibleOwner(step.from.folder, visible);
    const to = visibleOwner(step.to.folder, visible);
    if (from) nodes.add(from);
    if (to) nodes.add(to);
    if (!from || !to || from === to) return;
    const fromSym = step.from.symbol ?? '';
    const toSym = step.to.symbol ?? '';
    const text = fromSym || toSym ? `${fromSym}${fromSym && toSym ? ' → ' : ''}${toSym}` : 'uses';
    edges.push({ from, to, label: `${index + 1}. ${text}`, open: openLines.has(step.line) });
  });
  return { edges, nodes };
}

/** Nodes reachable from `start` following edges forward (`down`) or backward (`up`),
 *  excluding `start`. */
export function reachable(
  edges: readonly Pick<FlowEdge, 'from' | 'to'>[],
  start: string,
  direction: 'down' | 'up',
): Set<string> {
  const out = new Set<string>();
  const queue = [start];
  while (queue.length > 0) {
    const cur = queue.shift()!;
    for (const e of edges) {
      const [here, next] = direction === 'down' ? [e.from, e.to] : [e.to, e.from];
      if (here === cur && next !== start && !out.has(next)) {
        out.add(next);
        queue.push(next);
      }
    }
  }
  return out;
}

/** Shortest directed path from `from` to `to` (node ids, both ends included), or `null`.
 *  Neighbors are visited in sorted order, so ties resolve the same way every time. */
export function shortestPath(
  edges: readonly Pick<FlowEdge, 'from' | 'to'>[],
  from: string,
  to: string,
): string[] | null {
  if (from === to) return [from];
  const next = new Map<string, string[]>();
  for (const e of edges) next.set(e.from, [...(next.get(e.from) ?? []), e.to]);
  for (const list of next.values()) list.sort();
  const prev = new Map<string, string>([[from, from]]);
  const queue = [from];
  while (queue.length > 0) {
    const cur = queue.shift()!;
    for (const n of next.get(cur) ?? []) {
      if (prev.has(n)) continue;
      prev.set(n, cur);
      if (n === to) {
        const path = [to];
        while (path[0] !== from) path.unshift(prev.get(path[0]!)!);
        return path;
      }
      queue.push(n);
    }
  }
  return null;
}

/** Edge keys along a path of node ids. */
export function pathEdgeKeys(path: readonly string[]): Set<string> {
  const keys = new Set<string>();
  for (let i = 1; i < path.length; i++) keys.add(edgeKey({ from: path[i - 1]!, to: path[i]! }));
  return keys;
}

/** Roles present among `nodes`, sorted. */
export function rolesOf(nodes: readonly { role?: string | null }[]): string[] {
  return [...new Set(nodes.map((n) => n.role).filter((r): r is string => !!r))].sort();
}

/** Nodes whose role is in `roles`; everything when `roles` is empty. Nodes without a
 *  role (non-component views) always stay. */
export function filterByRole<T extends { role?: string | null }>(nodes: T[], roles: ReadonlySet<string>): T[] {
  return roles.size === 0 ? nodes : nodes.filter((n) => !n.role || roles.has(n.role));
}

/** One piece of source evidence for a node: an outgoing edge and where the code is. */
export interface Evidence {
  to: string;
  label: string;
  file: string;
  line: number | null;
  kind?: string;
}

export function displayScope(folder: string): string {
  return folder === '.' ? 'repo root' : folder;
}

export interface EvidenceGroup {
  title: string;
  items: Evidence[];
  /** Starts closed: long and rarely the first thing to read. */
  collapsed: boolean;
}

const TEST_FILE = /(^|\/)tests?\/|[._]test\.|_tests?\.rs$/;

/** Evidence by what each link is. Groups without items are left out. */
export function groupEvidence(
  evidence: readonly Evidence[],
  folder: string,
  folderOf: (id: string) => string | undefined,
): EvidenceGroup[] {
  const titles = ['Depends on', 'Sends data to', 'Internal modules', 'Exercised by tests'] as const;
  const buckets = new Map<string, Evidence[]>(titles.map((t) => [t, []]));
  for (const ev of evidence) {
    const title = TEST_FILE.test(ev.file)
      ? 'Exercised by tests'
      : folderOf(ev.to)?.startsWith(`${folder}/`)
        ? 'Internal modules'
        : ev.kind === 'data-flow'
          ? 'Sends data to'
          : 'Depends on';
    buckets.get(title)!.push(ev);
  }
  return titles.flatMap((title) => {
    const items = buckets.get(title)!;
    return items.length ? [{ title, items, collapsed: title === 'Exercised by tests' }] : [];
  });
}

/** `file` without the component folder and its `src/`. */
export function evidencePath(file: string, folder: string): string {
  const own = file.startsWith(`${folder}/`) ? file.slice(folder.length + 1) : file;
  return own.startsWith('src/') ? own.slice(4) : own;
}

/** Evidence of the edges leaving `nodeId`, sorted by file and line. `file:line` strings
 *  that do not parse are kept with `line = null`. */
export function evidenceFor(
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'evidence' | 'label' | 'kind'>[],
  nodeId: string,
): Evidence[] {
  return edges
    .filter((e) => e.from === nodeId && e.kind !== 'contains' && e.evidence)
    .map((e) => {
      const m = /^(.*?):(\d+)(?:\s.*)?$/.exec(e.evidence!);
      return { to: e.to, label: e.label ?? e.kind ?? '', file: m ? m[1]! : e.evidence!, line: m ? Number(m[2]) : null, kind: e.kind };
    })
    .sort((a, b) => a.file.localeCompare(b.file) || (a.line ?? 0) - (b.line ?? 0));
}

/** Lines `line ± radius` of `text`, numbered, with `▶` on `line`. */
export function snippet(text: string, line: number, radius = 4): string {
  const lines = text.split('\n');
  const start = Math.max(1, line - radius);
  const end = Math.min(lines.length, line + radius);
  const out: string[] = [];
  for (let n = start; n <= end; n++) out.push(`${n === line ? '▶' : ' '}${String(n).padStart(5)}  ${lines[n - 1]}`);
  return out.join('\n');
}

/** Changed-file counts rolled up to visible folders, scaled to 0..1 (hottest = 1). */
export function heatByFolder(
  counts: Readonly<Record<string, number>>,
  visible: readonly string[],
): Map<string, number> {
  const rolled = new Map<string, number>();
  for (const [folder, n] of Object.entries(counts)) {
    const owner = visibleOwner(folder, visible);
    if (owner) rolled.set(owner, (rolled.get(owner) ?? 0) + n);
  }
  const max = Math.max(0, ...rolled.values());
  return new Map([...rolled].map(([f, n]) => [f, max > 0 ? n / max : 0]));
}

/** A diff edge rolled up to visible nodes. */
export interface DiffEdge {
  from: string;
  to: string;
  change: 'added' | 'removed';
}

/** Added/removed dependency edges between visible nodes (an edge both added and removed
 *  between the same visible pair shows as added) and the visible nodes that are new. */
export function compareOverlay(
  diff: Pick<GraphDiff, 'addedNodes' | 'addedEdges' | 'removedEdges'>,
  visible: readonly string[],
): { edges: DiffEdge[]; addedNodes: Set<string> } {
  const out = new Map<string, DiffEdge>();
  const add = (pair: readonly [string, string], change: DiffEdge['change']) => {
    const from = visibleOwner(pair[0], visible);
    const to = visibleOwner(pair[1], visible);
    if (!from || !to || from === to) return;
    const key = `${from}\u2192${to}`;
    if (!out.has(key) || change === 'added') out.set(key, { from, to, change });
  };
  diff.removedEdges.forEach((e) => add(e, 'removed'));
  diff.addedEdges.forEach((e) => add(e, 'added'));
  const addedNodes = new Set(diff.addedNodes.filter((f) => visible.includes(f)));
  return { edges: [...out.values()], addedNodes };
}


/** Everything known about the dependency between two nodes, for the edge inspector. */
export interface EdgeDetails {
  kinds: string[];
  labels: string[];
  types: string[];
  evidence: Evidence[];
  inferred: boolean;
}

/** All non-containment edges from `from` to `to`, merged. */
export function edgeDetails(
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'label' | 'dataType' | 'evidence' | 'inferred'>[],
  from: string,
  to: string,
): EdgeDetails {
  const matching = edges.filter((e) => e.from === from && e.to === to && e.kind !== 'contains');
  const uniq = (xs: (string | null | undefined)[]) => [...new Set(xs.filter((x): x is string => !!x))].sort();
  return {
    kinds: uniq(matching.map((e) => e.kind)),
    labels: uniq(matching.map((e) => e.label)),
    types: uniq(matching.map((e) => e.dataType)),
    evidence: evidenceFor(matching, from),
    inferred: matching.some((e) => e.inferred),
  };
}

/** Applies React Flow `select` changes to a selection set (box select, Cmd/Shift-click). */
export function applySelect(
  current: ReadonlySet<string>,
  changes: readonly { type: string; id?: string; selected?: boolean }[],
): Set<string> {
  const next = new Set(current);
  for (const c of changes) {
    if (c.type !== 'select' || !c.id) continue;
    if (c.selected) next.add(c.id);
    else next.delete(c.id);
  }
  return next;
}

/** Deepest folder containing all `folders` (`.` when they share nothing). */
export function commonFolder(folders: readonly string[]): string {
  if (folders.length === 0) return '.';
  const parts = folders.map((f) => (f === '.' ? [] : f.split('/')));
  const shared: string[] = [];
  for (let i = 0; ; i++) {
    const seg = parts[0]![i];
    if (seg === undefined || parts.some((p) => p[i] !== seg)) break;
    shared.push(seg);
  }
  return shared.length ? shared.join('/') : '.';
}

/** One model-proposed edge awaiting review. */
export interface Proposal {
  fromFolder: string;
  toFolder: string;
  label: string;
  dataType: string | null;
  evidence: string;
}

/** Unapproved proposals (`kind: 'proposed'`) grouped by the visible nodes they roll up to. */
export function proposalsByVisiblePair(
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'label' | 'dataType' | 'evidence'>[],
  folderOf: (id: string) => string | undefined,
  visible: readonly string[],
): Map<string, { from: string; to: string; items: Proposal[] }> {
  const out = new Map<string, { from: string; to: string; items: Proposal[] }>();
  for (const e of edges) {
    if (e.kind !== 'proposed' || !e.evidence) continue;
    const fromFolder = folderOf(e.from);
    const toFolder = folderOf(e.to);
    if (!fromFolder || !toFolder) continue;
    const from = visibleOwner(fromFolder, visible);
    const to = visibleOwner(toFolder, visible);
    if (!from || !to || from === to) continue;
    const key = `${from}→${to}`;
    const group = out.get(key) ?? { from, to, items: [] };
    group.items.push({ fromFolder, toFolder, label: e.label ?? '', dataType: e.dataType ?? null, evidence: e.evidence });
    out.set(key, group);
  }
  return out;
}

/** Context text for an agent from chart nodes and the edges between them (with evidence),
 * e.g. "Selected on the chart:\n- connor-backend (apps/backend)\n...". */
export function selectionContext(
  nodes: readonly Pick<FlowNode, 'id' | 'title' | 'folder'>[],
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'label' | 'dataType' | 'evidence' | 'inferred'>[],
  ids: readonly string[],
  extraEdges: readonly { from: string; to: string }[] = [],
): string {
  const picked = nodes.filter((n) => ids.includes(n.id));
  const title = (id: string) => nodes.find((n) => n.id === id)?.title ?? id;
  const pairs = new Map<string, { from: string; to: string }>();
  for (const e of edges) {
    if (e.kind !== 'contains' && ids.includes(e.from) && ids.includes(e.to)) pairs.set(`${e.from}->${e.to}`, e);
  }
  for (const e of extraEdges) pairs.set(`${e.from}->${e.to}`, e);
  const lines = ['Selected on the chart:'];
  for (const n of picked) lines.push(`- ${n.title} (${n.folder})`);
  for (const { from, to } of pairs.values()) {
    const d = edgeDetails(edges, from, to);
    const what = [...d.kinds, ...d.types].join(', ');
    lines.push(`- edge ${title(from)} -> ${title(to)}${what ? `: ${what}` : ''}`);
    for (const ev of d.evidence.slice(0, 5)) lines.push(`  - ${ev.file}${ev.line !== null ? `:${ev.line}` : ''} ${ev.label}`.trimEnd());
  }
  return lines.join('\n');
}

/** `POST /api/graph/refresh` result. */
export interface RefreshResult {
  refreshed: string[];
  failed: { component: string; error: string }[];
}

type WithFreshness = Pick<FlowNode, 'freshness'>;

const isStale = (node: WithFreshness): boolean => node.freshness.state === 'stale';

/** Folders of the stale nodes, sorted. */
export function staleFolders(nodes: readonly Pick<FlowNode, 'folder' | 'freshness'>[]): string[] {
  return nodes
    .filter(isStale)
    .map((n) => n.folder)
    .sort();
}

/** True when the Stale overlay is on and the node is not stale (it is drawn faded). */
export function dimmedForStale(node: WithFreshness, staleOverlay: boolean): boolean {
  return staleOverlay && !isStale(node);
}

/** The stale badge of a chart card. `show` is false outside components mode. */
export function staleBadge({ freshness }: WithFreshness, show: boolean): { stale: boolean; staleReason: string | null } {
  return freshness.state === 'stale' && show ? { stale: true, staleReason: freshness.reason } : { stale: false, staleReason: null };
}

/** Why the node is stale, for a menu hint; `null` when it is not. */
export function staleHint({ freshness }: WithFreshness): string | null {
  return freshness.state === 'stale' ? `Stale: ${freshness.reason}` : null;
}

/** Status text for the inspector. A component never reviewed against the code says so. */
export function statusLabel(status: NodeStatus, { freshness }: WithFreshness): string {
  return freshness.state === 'unreviewed' ? `${status} · unreviewed` : status;
}

/** One toast line for a refresh result, and its level. */
export function refreshSummary(result: RefreshResult): { text: string; level: 'info' | 'warn' } {
  const done = result.refreshed.length;
  const failed = result.failed.length;
  if (done === 0 && failed === 0) return { text: 'No stale components to refresh.', level: 'info' };
  const parts: string[] = [];
  if (done > 0) parts.push(`Refreshed ${done} description(s) as draft: ${result.refreshed.join(', ')}`);
  if (failed > 0) {
    const first = result.failed[0]!;
    parts.push(`${failed} failed (${first.component}: ${first.error})`);
  }
  return { text: parts.join('; '), level: failed > 0 ? 'warn' : 'info' };
}
