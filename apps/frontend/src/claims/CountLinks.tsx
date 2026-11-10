import { Fragment } from 'react';
import type { CheckClaim } from '../api/types.js';
import type { Placement } from '../chart/claims.js';
import { placementLinks, verdictLinks, type ClaimsFilter, type CountLink } from './panel.js';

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
 *  each count a link into the claims panel. */
export function ClaimsFooter({
  claims,
  placements,
  onPick,
}: {
  claims: readonly CheckClaim[];
  placements: ReadonlyMap<string, Placement>;
  onPick: (filter: Partial<ClaimsFilter>) => void;
}) {
  const { main, hidden } = placementLinks(placements);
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
    </>
  );
}
