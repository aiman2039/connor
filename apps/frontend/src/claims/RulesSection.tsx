import type { CheckResponse } from '../api/types.js';
import { ClaimList } from './ClaimList.js';
import { claimsForCard, claimsForEdge } from './select.js';

/** What the inspector needs to list the rules of a card or an edge. */
export interface RulesContext {
  /** The last check run; `null` before the first one. */
  check: CheckResponse | null;
  checking: boolean;
  /** Folders of the visible cards (an edge's claims roll up to them). */
  visible: readonly string[];
  runCheck: () => void;
  onOpen: (file: string, line: number) => void;
}

type Target = { folder: string } | { edge: { from: string; to: string } };

/** The `Rules` section of the inspector: the claims of a card (and of the components
 *  inside it) or of an edge, each with its verdict. */
export function RulesSection({ rules, target }: { rules: RulesContext; target: Target }) {
  const { check } = rules;
  const found = check
    ? 'folder' in target
      ? { groups: claimsForCard(check.claims, target.folder), exceptions: [] }
      : claimsForEdge(check.claims, check.exceptions, target.edge, rules.visible)
    : null;
  const count = found ? found.groups.reduce((n, g) => n + g.claims.length, 0) + found.exceptions.length : 0;
  return (
    <div className="inspector-section">
      <h4>Rules{found ? ` · ${count}` : ''}</h4>
      {!found && (
        <div className="row">
          <button disabled={rules.checking} onClick={rules.runCheck}>
            {rules.checking ? 'Checking…' : 'Run the check'}
          </button>
        </div>
      )}
      {found && count === 0 && (
        <p className="muted">{'folder' in target ? 'No spec claims in this component.' : 'No spec claims on this edge.'}</p>
      )}
      {found && count > 0 && (
        <ClaimList groups={found.groups} exceptions={found.exceptions} home={'folder' in target ? target.folder : target.edge.from} onOpen={rules.onOpen} />
      )}
    </div>
  );
}
