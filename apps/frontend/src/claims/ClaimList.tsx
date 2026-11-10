import type { ReactNode } from 'react';
import type { CheckClaim, CheckException } from '../api/types.js';
import { hopPlace, hopText } from '../flowplay/playback.js';
import type { ClaimGroup } from './select.js';
import { FixClaim } from '../fixthread/FixButtons.js';
import { StatementEditButton } from '../specedit/SpecButtons.js';

/** The second line of a claim row: the `excepted` reason, the `unchecked` why, else the
 *  detail (evidence or the finding's message). */
export function claimNote(claim: Pick<CheckClaim, 'verdict' | 'detail' | 'witness'>): string {
  if (claim.verdict.state === 'excepted') return allowedText(claim.verdict);
  if (claim.verdict.state === 'unchecked') return claim.verdict.why;
  // A proven claim's detail is its evidence, which the witness row already shows.
  if (claim.verdict.state === 'proven' && (claim.witness ?? []).length > 0) return '';
  return claim.detail ?? '';
}

/** What the tier chip of a `holds` claim says on hover; `''` for a claim with no tier. */
export function tierTitle(claim: Pick<CheckClaim, 'tier'>): string {
  switch (claim.tier) {
    case 'example':
      return 'Evidence tier: example (plain tests)';
    case 'property':
      return 'Evidence tier: property (a property-based test: proptest, quickcheck, bolero or fast-check)';
    case 'proof':
      return 'Evidence tier: proof (a Kani bounded model-checking harness)';
    default:
      return '';
  }
}

/** `allowed: <reason> (until 2027-01-31, issue #12)`: an `allow` with its end and issue. */
export function allowedText(allow: Pick<CheckException, 'reason' | 'until' | 'issue'>): string {
  const extra = [allow.until && `until ${allow.until}`, allow.issue && `issue ${allow.issue}`].filter(Boolean);
  return `allowed: ${allow.reason}${extra.length ? ` (${extra.join(', ')})` : ''}`;
}

interface Props {
  groups: readonly ClaimGroup[];
  /** Allowed findings with no claim of their own. */
  exceptions?: readonly CheckException[];
  /** The folder the list is about: a claim of another component names its component. */
  home?: string;
  onOpen: (file: string, line: number) => void;
  /** A line of more controls under the claim (the claims panel puts its chart actions here). */
  actions?: (claim: CheckClaim) => ReactNode;
}

/** One row per claim: verdict chip and label (opens the `.connor.md` line), the note, and
 *  the witness call sites of a proven claim (each opens the code). */
export function ClaimList({ groups, exceptions = [], home, onOpen, actions }: Props) {
  return (
    <div className="claim-list">
      {groups.map((group) => (
        <div key={group.title} className="claim-group">
          <div className="claim-group-title">{group.title}</div>
          <ul>
            {group.claims.map((claim) => {
              const note = claimNote(claim);
              return (
                <li key={claim.id} className="claim-row">
                  <div className="claim-row-head">
                    <span className={`flow-verdict verdict-${claim.verdict.state}`}>{claim.verdict.state}</span>
                    {claim.tier && (
                      <span className={`claim-tier tier-${claim.tier}`} title={tierTitle(claim)}>
                        {claim.tier}
                      </span>
                    )}
                    <button
                      className="linkish mono claim-label"
                      title={`Open ${claim.file}${claim.line !== null ? `:${claim.line}` : ''}`}
                      onClick={() => onOpen(claim.file, claim.line ?? 1)}
                    >
                      {home !== undefined && claim.component !== home && <span className="claim-owner">{claim.component}: </span>}
                      {claim.label}
                    </button>
                  </div>
                  {actions?.(claim)}
                  <FixClaim claim={claim} />
                  <StatementEditButton claim={claim} />
                  {note && <div className="claim-note">{note}</div>}
                  {(claim.witness ?? []).length > 0 && (
                    <div className="claim-witness" aria-label="Witness call sites">
                      {claim.witness!.map((hop, i) => (
                        <span key={`${hop.file}:${hop.line}:${i}`}>
                          <span className="claim-hop">{hop.fromName ? hopText(hop) : `→ ${hop.toName}`}</span>{' '}
                          <button className="linkish mono" title={`Open the call site ${hop.file}:${hop.line}`} onClick={() => onOpen(hop.file, hop.line)}>
                            {hopPlace(hop)}
                          </button>
                        </span>
                      ))}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      ))}
      {exceptions.length > 0 && (
        <div className="claim-group">
          <div className="claim-group-title">allowed without a claim</div>
          <ul>
            {exceptions.map((e) => (
              <li key={`${e.code}:${e.component}:${e.target}`} className="claim-row">
                <div className="claim-row-head">
                  <span className="flow-verdict verdict-excepted">excepted</span>
                  <button
                    className="linkish mono claim-label"
                    title={`Open ${e.file}${e.line !== null ? `:${e.line}` : ''}`}
                    onClick={() => onOpen(e.file, e.line ?? 1)}
                  >
                    {e.code} {e.target}
                  </button>
                </div>
                <div className="claim-note">{allowedText(e)}</div>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
