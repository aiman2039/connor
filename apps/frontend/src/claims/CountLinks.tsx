import { Fragment } from 'react';
import type { CheckClaim, EvidenceSummary } from '../api/types.js';
import type { Placement } from '../chart/claims.js';
import { evidenceLinks, placementLinks, verdictLinks, type ClaimsFilter, type CountLink } from './panel.js';

/** Counts as links joined by ` · `; a click opens the claims with that filter. */
export function CountLinks({ links, onPick, sep = ' · ' }: { links: readonly CountLink[]; onPick: (filter: Partial<ClaimsFilter>) => void; sep?: string }) {
  return (
    <>
      {links.map((link, i) => (
        <Fragment key={link.text}>
          {i > 0 && sep}
          <button className="linkish count-link" title="Show these claims" onClick={() => onPick(link.filter)}>
            {link.text}
          </button>
        </Fragment>
      ))}
    </>
  );
}

/** The chart footer's ` · rule checks: 40 proven · 3 unchecked`, then ` · tests: 2 passed
 *  · 1 failed`, each count a link into the claims panel. Where the claims sit on the chart
 *  (drawn, rolled into a card, hidden) is in the tooltip: the claims panel filters by it. */
export function ClaimsFooter({
  claims,
  placements,
  evidence,
  onPick,
}: {
  claims: readonly CheckClaim[];
  placements: ReadonlyMap<string, Placement>;
  evidence?: EvidenceSummary;
  onPick: (filter: Partial<ClaimsFilter>) => void;
}) {
  const { main, hidden } = placementLinks(placements);
  const where = [...main, ...hidden].map((l) => l.text).join(', ');
  const tests = evidenceLinks(evidence);
  return (
    <>
      {' · '}
      <button className="linkish count-link" title={`Open the rule checks (claims). On the chart: ${where}`} onClick={() => onPick({})}>
        rule checks
      </button>
      {': '}
      <CountLinks links={verdictLinks(claims)} onPick={onPick} />
      {tests.length > 0 && (
        <>
          {' · tests: '}
          <CountLinks links={tests} onPick={onPick} />
        </>
      )}
    </>
  );
}
