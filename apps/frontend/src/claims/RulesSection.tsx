import type { CheckResponse } from '../api/types.js';
import { ClaimList } from './ClaimList.js';
import { coverageGaps, gapText } from './coverage.js';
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
  /** Runs the `holds` tests of one component (`Run evidence`). */
  runEvidence: (folder: string) => void;
  /** The component whose evidence runs now, if any. */
  runningEvidence: string | null;
}

type Target = { folder: string } | { edge: { from: string; to: string } };

/** The `Rules` section of the inspector: the claims of a card (and of the components
 *  inside it) or of an edge, each with its verdict; for a card also what its specs leave
 *  out (spec coverage: entry points in no flow, missing `never` and other lines). */
export function RulesSection({ rules, target }: { rules: RulesContext; target: Target }) {
  const { check } = rules;
  const found = check
    ? 'folder' in target
      ? { groups: claimsForCard(check.claims, target.folder), exceptions: [] }
      : claimsForEdge(check.claims, check.exceptions, target.edge, rules.visible)
    : null;
  const count = found ? found.groups.reduce((n, g) => n + g.claims.length, 0) + found.exceptions.length : 0;
  const gaps = check && 'folder' in target ? coverageGaps(check.coverage, target.folder) : [];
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
      {'folder' in target && found?.groups.some((g) => g.title === 'holds') && (
        <div className="row">
          <button
            disabled={rules.runningEvidence !== null}
            title="Run the tests that prove this component's statements (in the sandbox)"
            onClick={() => rules.runEvidence(target.folder)}
          >
            {rules.runningEvidence === target.folder ? 'Running evidence…' : 'Run evidence'}
          </button>
        </div>
      )}
      {gaps.length > 0 && (
        <>
          <h5 className="coverage-head">Not covered · {gaps.length}</h5>
          <ul className="coverage-gaps">
            {gaps.map(({ rule, gap }) => (
              <li key={`${rule.rule}|${gap.file}|${gap.line ?? ''}|${gap.label}`}>
                <button
                  className="linkish"
                  title={`${gap.file}${gap.line !== null ? `:${gap.line}` : ''}${rule.required ? `, required (\`require ${rule.rule}\`)` : ''}${gap.baselined ? ', known gap (connor-coverage.json)' : ''}`}
                  onClick={() => rules.onOpen(gap.file, gap.line ?? 1)}
                >
                  {gapText(rule.rule, gap)}
                </button>
                {rule.required && !gap.baselined && <span className="coverage-new"> new</span>}
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
