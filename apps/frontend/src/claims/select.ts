import type { CheckClaim, CheckException } from '../api/types.js';
import { visibleOwner, within } from '../chart/chartView.js';

/** Claims under one heading: `uses`, `never`, `expose`, `flow <name>`, `machine <name>`,
 *  `forbid`, `guard`, `holds`, `unverified`. */
export interface ClaimGroup {
  title: string;
  claims: CheckClaim[];
}

const KIND_ORDER: Record<CheckClaim['kind'], number> = { uses: 0, never: 1, expose: 2, flow_step: 3, transition: 4, forbid: 5, guard: 6, holds: 7, unverified: 8 };

function groupTitle(claim: CheckClaim): string {
  if (claim.kind === 'flow_step') return `flow ${claim.group ?? ''}`.trim();
  if (claim.kind === 'transition') return `machine ${claim.group ?? ''}`.trim();
  return claim.kind;
}

/** `claims` in groups, in a fixed order: `uses`, `never`, `expose`, each flow, each machine (by
 *  name), `forbid`, `holds`, `unverified`; inside a group by label. */
export function groupClaims(claims: readonly CheckClaim[]): ClaimGroup[] {
  const sorted = [...claims].sort(
    (a, b) =>
      KIND_ORDER[a.kind] - KIND_ORDER[b.kind] ||
      (a.group ?? '').localeCompare(b.group ?? '') ||
      a.label.localeCompare(b.label) ||
      a.component.localeCompare(b.component) ||
      a.id.localeCompare(b.id),
  );
  const groups: ClaimGroup[] = [];
  for (const claim of sorted) {
    const title = groupTitle(claim);
    const last = groups[groups.length - 1];
    if (last?.title === title) last.claims.push(claim);
    else groups.push({ title, claims: [claim] });
  }
  return groups;
}

/** The claims of the component `folder` and of the components inside it, grouped. */
export function claimsForCard(claims: readonly CheckClaim[], folder: string): ClaimGroup[] {
  return groupClaims(claims.filter((c) => within(c.component, folder)));
}

/** What one chart edge stands for: its claims, and the allowed findings with no claim of
 *  their own (an allowed undeclared dependency, for example). */
export interface EdgeRules {
  groups: ClaimGroup[];
  exceptions: CheckException[];
}

/** The claims and exceptions behind the edge `edge.from → edge.to` between visible
 *  folders: the ones whose two ends roll up to the edge's two ends. */
export function claimsForEdge(
  claims: readonly CheckClaim[],
  exceptions: readonly CheckException[],
  edge: { from: string; to: string },
  visible: readonly string[],
): EdgeRules {
  const onEdge = (from: string, to: string) => visibleOwner(from, visible) === edge.from && visibleOwner(to, visible) === edge.to;
  const mine = claims.filter((c) => onEdge(c.from, c.to));
  // An allow that excepts a claim already shows as that claim's verdict.
  const covered = (e: CheckException) =>
    mine.some((c) => c.verdict.state === 'excepted' && c.component === e.component && within(e.target, c.to));
  return {
    groups: groupClaims(mine),
    exceptions: exceptions.filter((e) => onEdge(e.component, e.target) && !covered(e)),
  };
}
