import type { CheckClaim, EvidenceSummary } from '../api/types.js';
import { visibleOwner } from '../chart/chartView.js';
import { CLEAR_NEVER, FLOW_NOT_SELECTED, type Placement } from '../chart/claims.js';

/** The filters of the claims panel; `''` = all. `placement` is `drawn`, `rolled`,
 *  `hidden` (any filter) or `hidden:<filter>`. */
export interface ClaimsFilter {
  verdict: string;
  kind: string;
  component: string;
  placement: string;
}

export const NO_FILTER: ClaimsFilter = { verdict: '', kind: '', component: '', placement: '' };

/** Storage key of the panel's filters. */
export const FILTER_KEY = 'connor.claimsFilter';

/** The stored filters; anything that does not parse gives no filter. */
export function readFilter(raw: string | null): ClaimsFilter {
  try {
    const value: unknown = raw ? JSON.parse(raw) : null;
    if (!value || typeof value !== 'object') return NO_FILTER;
    const field = (key: keyof ClaimsFilter) => {
      const v = (value as Record<string, unknown>)[key];
      return typeof v === 'string' ? v : '';
    };
    return { verdict: field('verdict'), kind: field('kind'), component: field('component'), placement: field('placement') };
  } catch {
    return NO_FILTER;
  }
}

/** `drawn`, `rolled` or `hidden:<filter>`. */
export function placementKey(place: Placement): string {
  return place.kind === 'hidden' ? `hidden:${place.filter}` : place.kind;
}

/** `drawn`, `rolled into apps/cli`, `hidden by drill level`. */
export function placementText(place: Placement): string {
  if (place.kind === 'rolled') return `rolled into ${place.into}`;
  if (place.kind === 'hidden') return `hidden by ${place.filter}`;
  return 'drawn';
}

function placementMatches(key: string, wanted: string): boolean {
  return !wanted || key === wanted || (wanted === 'hidden' && key.startsWith('hidden:'));
}

/** The claims that pass every filter, in check order. A claim with no placement (no
 *  components view) passes only an empty placement filter. */
export function filterClaims(
  claims: readonly CheckClaim[],
  placements: ReadonlyMap<string, Placement>,
  filter: ClaimsFilter,
): CheckClaim[] {
  return claims.filter((c) => {
    const place = placements.get(c.id);
    return (
      (!filter.verdict || c.verdict.state === filter.verdict) &&
      (!filter.kind || c.kind === filter.kind) &&
      (!filter.component || c.component === filter.component) &&
      (!filter.placement || (place !== undefined && placementMatches(placementKey(place), filter.placement)))
    );
  });
}

/** One clickable count: its text and the filter it sets. */
export interface CountLink {
  text: string;
  filter: Partial<ClaimsFilter>;
}

const VERDICTS = ['proven', 'violated', 'open', 'excepted', 'unchecked'] as const;

/** `40 proven`, `2 open`, … of the verdicts present (the footer's `verdictSummary`). */
export function verdictLinks(claims: readonly CheckClaim[]): CountLink[] {
  return VERDICTS.map((state) => ({ state, n: claims.filter((c) => c.verdict.state === state).length }))
    .filter(({ n }) => n > 0)
    .map(({ state, n }) => ({ text: `${n} ${state}`, filter: { verdict: state } }));
}

/** `2 passed`, `1 failed`, `3 not run` of the `holds` evidence (the footer's evidence
 *  part); empty without statements. Each opens the `holds` claims of that verdict. */
export function evidenceLinks(evidence: EvidenceSummary | undefined): CountLink[] {
  if (!evidence) return [];
  const parts: [number, string, string][] = [
    [evidence.passed, 'passed', 'proven'],
    [evidence.failed, 'failed', 'violated'],
    [evidence.notRun, 'not run', 'unchecked'],
  ];
  return parts.filter(([n]) => n > 0).map(([n, text, verdict]) => ({ text: `${n} ${text}`, filter: { kind: 'holds', verdict } }));
}

/** `drawn 40`, `rolled 3`, `hidden 12`, then one link per hiding filter (the footer's
 *  `placementSummary`). */
export function placementLinks(placements: ReadonlyMap<string, Placement>): { main: CountLink[]; hidden: CountLink[] } {
  const keys = [...placements.values()].map(placementKey);
  const count = (pred: (k: string) => boolean) => keys.filter(pred).length;
  const filters = [...new Set(keys.filter((k) => k.startsWith('hidden:')))].sort();
  return {
    main: [
      { text: `drawn ${count((k) => k === 'drawn')}`, filter: { placement: 'drawn' } },
      { text: `rolled ${count((k) => k === 'rolled')}`, filter: { placement: 'rolled' } },
      { text: `hidden ${count((k) => k.startsWith('hidden:'))}`, filter: { placement: 'hidden' } },
    ],
    hidden: filters.map((k) => ({ text: `${count((x) => x === k)} ${k.slice('hidden:'.length)}`, filter: { placement: k } })),
  };
}

/** Names of the filters that hide cards, as the footer shows them. */
export const ROLE_FILTER = 'role filter';
export const HIDDEN_CARDS = 'hidden cards';
export const DRILL_LEVEL = 'drill level';

/** The filter that hides the cards of this view. */
export function hiddenFilterName(roleFilterOn: boolean, cardsHidden: boolean): string {
  return roleFilterOn ? ROLE_FILTER : cardsHidden ? HIDDEN_CARDS : DRILL_LEVEL;
}

/** What `Show` (or the row's chart button) does for one claim. */
export type ShowAction =
  /** Select the edge between two visible folders and center it. */
  | { kind: 'edge'; from: string; to: string }
  /** Select the visible card. */
  | { kind: 'card'; folder: string }
  /** Select the flow (`component:flow`). */
  | { kind: 'flow'; flow: string }
  /** Turn boundaries on and select the card of `folder` on the root level. */
  | { kind: 'boundary'; folder: string }
  | { kind: 'clear-role' }
  | { kind: 'unhide' }
  /** Go to the root level and select the card that holds `folder`. */
  | { kind: 'root'; folder: string };

/** The action for a claim at its place. `null` when there is nothing to show. */
export function showAction(claim: CheckClaim, place: Placement | undefined, visible: readonly string[]): ShowAction | null {
  if (!place) return null;
  if (place.kind === 'rolled') return { kind: 'card', folder: place.into };
  const from = visibleOwner(claim.from, visible);
  const to = visibleOwner(claim.to, visible);
  if (place.kind === 'drawn') {
    // A drawn `never` is a mark on the selected card, not an edge.
    if (claim.kind === 'never' || !from || !to || from === to) return from ? { kind: 'card', folder: from } : null;
    return { kind: 'edge', from, to };
  }
  switch (place.filter) {
    case FLOW_NOT_SELECTED:
      return { kind: 'flow', flow: `${claim.component}:${claim.group ?? ''}` };
    case CLEAR_NEVER:
      return { kind: 'boundary', folder: claim.from };
    case ROLE_FILTER:
      return { kind: 'clear-role' };
    case HIDDEN_CARDS:
      return { kind: 'unhide' };
    default:
      return { kind: 'root', folder: claim.from };
  }
}
