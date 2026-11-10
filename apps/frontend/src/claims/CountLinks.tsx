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

/** The chart footer's ` · claims: 40 proven · … · drawn 40 · rolled 3 · hidden 12 (…)`,
 *  then ` · evidence: 2 passed · 1 failed · 3 not run`, each count a link into the claims
 *  panel. */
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
  const tests = evidenceLinks(evidence);
  return (
    <>
      {' · '}
      <button className="linkish count-link" title="Open the claims panel" onClick={() => onPick({})}>
        claims
      </button>
      {': '}
      <CountLinks links={verdictLinks(claims)} onPick={onPick} />
      {' · '}
      <CountLinks links={main} onPick={onPick} />
      {hidden.length > 0 && (
        <>
          {' ('}
          <CountLinks links={hidden} onPick={onPick} sep=", " />
          {')'}
        </>
      )}
      {tests.length > 0 && (
        <>
          {' · evidence: '}
          <CountLinks links={tests} onPick={onPick} />
        </>
      )}
    </>
  );
}
