import type { CheckClaim, CheckCycle, CheckDiagnostic, CheckException, FlowEdge } from '../api/types.js';
import { visibleOwner } from './chartView.js';

/** How a dependency between two nodes relates to the spec. Worse statuses win. */
export type OverlayStatus = 'ok' | 'unchecked' | 'excepted' | 'unused' | 'undeclared' | 'unexposed' | 'invalid' | 'cycle' | 'forbidden';
const RANK: Record<OverlayStatus, number> = { ok: 0, unchecked: 1, excepted: 2, unused: 3, undeclared: 4, unexposed: 5, invalid: 6, cycle: 7, forbidden: 8 };

export interface OverlayEdge {
  /** Visible folders (nested components roll up to their nearest visible ancestor). */
  from: string;
  to: string;
  status: OverlayStatus;
  /** Underlying component pairs, e.g. `apps/cli → apps/backend/src/spec`. */
  pairs: string[];
  /** Finding codes behind the status (`C0004`, `C0015`, …), sorted; empty for `ok`. */
  codes: string[];
}

/** How each status is drawn and named: the one table for edges and the legend. */
export const OVERLAY_STYLE: Record<OverlayStatus, { color: string; dash?: string; width: number; label: string }> = {
  ok: { color: 'var(--ok)', width: 1.6, label: 'declared and used' },
  unchecked: { color: 'var(--edge-idle)', dash: '2 4', width: 1.4, label: 'not checked' },
  excepted: { color: 'var(--edge-proposal)', dash: '2 2', width: 1.6, label: 'excepted by allow' },
  unused: { color: 'var(--edge-proposal)', dash: '6 4', width: 1.6, label: 'declared, unused' },
  undeclared: { color: 'var(--danger)', width: 2.2, label: 'used, not declared' },
  unexposed: { color: 'var(--danger)', width: 2.2, dash: '4 2', label: 'uses a symbol not exposed' },
  invalid: { color: 'var(--danger)', width: 2.2, dash: '1 3', label: 'invalid uses' },
  cycle: { color: 'var(--danger)', dash: '9 3', width: 2.4, label: 'dependency cycle' },
  forbidden: { color: 'var(--danger)', dash: '2 3', width: 2.6, label: 'forbidden (never, layer)' },
};

/** The finding code of a `uses` claim that is not proven. */
const USES_CODE: Partial<Record<CheckClaim['verdict']['state'], string>> = { open: 'C0005', violated: 'C0003' };

/** The drawn status of a `uses` claim. Only `proven` draws as `ok`. */
function usesStatus(state: CheckClaim['verdict']['state']): OverlayStatus {
  const map: Record<CheckClaim['verdict']['state'], OverlayStatus> = {
    proven: 'ok',
    open: 'unused',
    excepted: 'excepted',
    unchecked: 'unchecked',
    violated: 'invalid',
  };
  return map[state];
}

/** Finding codes drawn as an edge between two components; an `allow` turns them into
 *  `excepted`. */
const EDGE_CODES = new Set(['C0004', 'C0010', 'C0019', 'C0024']);

/** The claims of a check run as edges between visible nodes: every `uses`, the real
 *  dependencies with no `uses` (undeclared, or allowed), and what `never` forbids. */
export function claimsOverlay(
  claims: readonly CheckClaim[],
  exceptions: readonly CheckException[],
  diagnostics: readonly CheckDiagnostic[],
  visible: readonly string[],
  cycles: readonly Pick<CheckCycle, 'edges'>[] = [],
): OverlayEdge[] {
  const pairs = new Map<string, { status: OverlayStatus; codes: Set<string> }>();
  const set = (from: string, to: string, status: OverlayStatus, code?: string) => {
    const key = `${from}→${to}`;
    const prev = pairs.get(key) ?? { status, codes: new Set<string>() };
    if (RANK[status] > RANK[prev.status]) prev.status = status;
    if (code) prev.codes.add(code);
    pairs.set(key, prev);
  };
  for (const c of claims) {
    if (c.kind === 'uses') set(c.from, c.to, usesStatus(c.verdict.state), USES_CODE[c.verdict.state]);
    if (c.kind === 'never' && c.verdict.state === 'unchecked') set(c.from, c.to, 'unchecked');
  }
  for (const d of diagnostics) {
    if (!d.component || !d.target) continue;
    if (d.code === 'C0004') set(d.component, d.target, 'undeclared', d.code);
    if (d.code === 'C0010') set(d.component, d.target, 'forbidden', d.code);
    // A dependency that goes up the layers or breaks a tag rule.
    if (d.code === 'C0024') set(d.component, d.target, 'forbidden', d.code);
    // A reach into a symbol the target does not `expose`.
    if (d.code === 'C0019') set(d.component, d.target, 'unexposed', d.code);
  }
  for (const e of exceptions) if (EDGE_CODES.has(e.code)) set(e.component, e.target, 'excepted', e.code);
  for (const cycle of cycles) for (const e of cycle.edges) set(e.from, e.to, 'cycle', 'C0015');
  const rolled = new Map<string, OverlayEdge>();
  for (const [key, { status, codes }] of pairs) {
    const [from, to] = key.split('→') as [string, string];
    const vFrom = visibleOwner(from, visible);
    const vTo = visibleOwner(to, visible);
    if (!vFrom || !vTo || vFrom === vTo) continue;
    const rkey = `${vFrom}→${vTo}`;
    const edge = rolled.get(rkey) ?? { from: vFrom, to: vTo, status, pairs: [], codes: [] };
    if (RANK[status] > RANK[edge.status]) edge.status = status;
    edge.pairs.push(`${from} → ${to}`);
    edge.codes = [...new Set([...edge.codes, ...codes])].sort();
    rolled.set(rkey, edge);
  }
  return [...rolled.values()].sort((a, b) => (a.from + a.to).localeCompare(b.from + b.to));
}

/** The dependency edges an overlay does not already draw (between visible nodes, by
 *  folder), so turning the overlay on keeps every code fact on the chart. */
export function uncoveredEdges<T extends Pick<FlowEdge, 'from' | 'to' | 'kind'>>(
  edges: readonly T[],
  overlay: readonly Pick<OverlayEdge, 'from' | 'to'>[],
  folderOf: (id: string) => string | undefined,
): T[] {
  const drawn = new Set(overlay.map((o) => `${o.from}→${o.to}`));
  return edges.filter((e) => e.kind === 'contains' || !drawn.has(`${folderOf(e.from)}→${folderOf(e.to)}`));
}

/** Where one claim is on the chart. */
export type Placement =
  | { kind: 'drawn' }
  | { kind: 'rolled'; into: string }
  | { kind: 'hidden'; filter: string };

/** What decides which claims can be shown on this view. */
export interface PlacementView {
  visible: readonly string[];
  /** `component:flow` of the selected flow; `''` for none. */
  selectedFlow: string;
  /** Name of the filter that hides nodes (for example the drill level). */
  hiddenFilter: string;
  /** Schematic: `from→to` visible pairs whose proven `uses` one band down are hidden. */
  quiet?: ReadonlySet<string>;
  /** Boundaries on: the visible folder of the selected card, whose proven `never`
   *  claims are drawn as marks. Absent or `null`: no marks. */
  boundaryOf?: string | null;
}

/** A card the selected card's spec says it never reaches. */
export interface ForbiddenMark {
  folder: string;
  /** Every `never` behind the mark is `never direct` (chains do not count). */
  direct: boolean;
}

/** The proven `never` rules of the selected card, as marks on visible cards. */
export interface BoundaryMarks {
  /** Cards the selected card never reaches. */
  forbidden: ForbiddenMark[];
  /** Cards whose `never` covers the selected card. */
  forbiddenFor: string[];
}

/** The two visible ends of a proven `never` claim, when they are different cards. */
function neverEnds(claim: CheckClaim, visible: readonly string[]): [string, string] | null {
  if (claim.kind !== 'never' || claim.verdict.state !== 'proven') return null;
  const from = visibleOwner(claim.from, visible);
  const to = visibleOwner(claim.to, visible);
  return from && to && from !== to ? [from, to] : null;
}

/** Marks for the proven `never` rules that touch the selected visible folder. A proven
 *  `never` means no dependency exists, so it marks cards, not edges. */
export function boundaryMarks(claims: readonly CheckClaim[], selected: string | null, visible: readonly string[]): BoundaryMarks {
  const forbidden = new Map<string, boolean>();
  const forbiddenFor = new Set<string>();
  if (!selected) return { forbidden: [], forbiddenFor: [] };
  for (const claim of claims) {
    const ends = neverEnds(claim, visible);
    if (ends?.[0] === selected) forbidden.set(ends[1], (forbidden.get(ends[1]) ?? true) && claim.direct === true);
    else if (ends?.[1] === selected) forbiddenFor.add(ends[0]);
  }
  return {
    forbidden: [...forbidden.entries()].map(([folder, direct]) => ({ folder, direct })).sort((a, b) => a.folder.localeCompare(b.folder)),
    forbiddenFor: [...forbiddenFor].sort(),
  };
}

/** Proven `never` claims between two different visible cards (shown as a count when no
 *  card is selected). */
export function boundaryCount(claims: readonly CheckClaim[], visible: readonly string[]): number {
  return claims.filter((c) => neverEnds(c, visible) !== null).length;
}

/** Filter name for a clear `never`: nothing reaches the folder, so there is no edge. */
export const CLEAR_NEVER = 'never not reached';
/** Filter name for proven `uses` one band down that the schematic hides. */
export const ADJACENT_BAND = 'adjacent band';
/** Filter name for flow steps of a flow that is not selected. */
export const FLOW_NOT_SELECTED = 'flow not selected';

/** Where each claim goes: drawn as an edge, rolled into a drawn node, or hidden by a
 *  named filter. Every claim gets exactly one place. */
export function placeClaims(claims: readonly CheckClaim[], view: PlacementView): Map<string, Placement> {
  const out = new Map<string, Placement>();
  for (const claim of claims) out.set(claim.id, placement(claim, view));
  return out;
}

function placement(claim: CheckClaim, view: PlacementView): Placement {
  const hidden: Placement = { kind: 'hidden', filter: view.hiddenFilter };
  const from = visibleOwner(claim.from, view.visible);
  const to = visibleOwner(claim.to, view.visible);
  if (claim.kind === 'transition') return from ? { kind: 'rolled', into: from } : hidden;
  if (claim.kind === 'never' && claim.verdict.state === 'proven') {
    const ends = view.boundaryOf ? neverEnds(claim, view.visible) : null;
    return ends?.includes(view.boundaryOf ?? '') ? { kind: 'drawn' } : { kind: 'hidden', filter: CLEAR_NEVER };
  }
  if (claim.kind === 'flow_step' && `${claim.component}:${claim.group ?? ''}` !== view.selectedFlow) {
    return { kind: 'hidden', filter: FLOW_NOT_SELECTED };
  }
  if (!from || !to) return hidden;
  if (claim.kind === 'uses' && view.quiet?.has(`${from}→${to}`)) return { kind: 'hidden', filter: ADJACENT_BAND };
  return from === to ? { kind: 'rolled', into: from } : { kind: 'drawn' };
}

/** `drawn 40 · rolled 3 · hidden 12 (9 flow not selected, 3 never not reached)`. */
export function placementSummary(placements: ReadonlyMap<string, Placement>): string {
  const count = { drawn: 0, rolled: 0 };
  const hidden = new Map<string, number>();
  for (const place of placements.values()) {
    if (place.kind === 'hidden') hidden.set(place.filter, (hidden.get(place.filter) ?? 0) + 1);
    else count[place.kind] += 1;
  }
  const filters = [...hidden.entries()].sort((a, b) => a[0].localeCompare(b[0])).map(([f, n]) => `${n} ${f}`);
  const total = filters.length ? ` (${filters.join(', ')})` : '';
  return `drawn ${count.drawn} · rolled ${count.rolled} · hidden ${[...hidden.values()].reduce((a, b) => a + b, 0)}${total}`;
}

/** `40 proven · 2 open · 1 excepted` of the verdict states present. */
export function verdictSummary(claims: readonly CheckClaim[]): string {
  const counts = new Map<string, number>();
  for (const c of claims) counts.set(c.verdict.state, (counts.get(c.verdict.state) ?? 0) + 1);
  return ['proven', 'violated', 'open', 'excepted', 'unchecked']
    .filter((s) => counts.has(s))
    .map((s) => `${counts.get(s)} ${s}`)
    .join(' · ');
}

/** `holds` statements of one card: how many are proven, violated, and all of them. */
export interface StatementCount {
  proven: number;
  violated: number;
  total: number;
}

/** The `holds` claims per component folder (exact folder, not rolled up: a statement
 *  belongs to the component whose spec says it). Empty when `on` is false (the overlay
 *  is off) or there is no check run. */
export function statementCounts(claims: readonly CheckClaim[] | undefined, on = true): Map<string, StatementCount> {
  const out = new Map<string, StatementCount>();
  if (!on || !claims) return out;
  for (const c of claims) {
    if (c.kind !== 'holds') continue;
    const count = out.get(c.component) ?? { proven: 0, violated: 0, total: 0 };
    count.total += 1;
    if (c.verdict.state === 'proven') count.proven += 1;
    if (c.verdict.state === 'violated') count.violated += 1;
    out.set(c.component, count);
  }
  return out;
}
