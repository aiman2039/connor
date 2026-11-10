import type { CheckDiagnostic } from '../api/types.js';
import type { OverlayEdge } from '../chart/claims.js';

/** One finding code on an edge and the diagnostics of `connor check` behind it. */
export interface EdgeFinding {
  code: string;
  diagnostics: CheckDiagnostic[];
}

/** The codes of a check overlay edge, each with the diagnostics of its component pairs.
 *  A cycle finding (C0015) names the cycle, so it matches by its source component. */
export function edgeFindings(edge: Pick<OverlayEdge, 'codes' | 'pairs'>, diagnostics: readonly CheckDiagnostic[]): EdgeFinding[] {
  const pairs = new Set(edge.pairs);
  const sources = new Set(edge.pairs.map((p) => p.split(' → ')[0]));
  return edge.codes.map((code) => ({
    code,
    diagnostics: diagnostics.filter(
      (d) =>
        d.code === code &&
        d.component !== null &&
        (pairs.has(`${d.component} → ${d.target}`) || (code === 'C0015' && sources.has(d.component))),
    ),
  }));
}
