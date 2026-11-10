import { useState } from 'react';
import { api } from '../api/api.js';
import type { StatementProposal } from '../api/types.js';
import { mergeProposals, proposalDiff, proposalTitle } from './proposals.js';

/** A model's changes to a `.connor.md`: the old and new summary (`purpose`) and the exact
 *  statement lines the write adds, with the same approval text an agent's spec write shows.
 *  Nothing is written until accepted. */
export function StatementApproval({
  proposal,
  onAccept,
  onReject,
  rejectLabel = 'Reject',
}: {
  proposal: StatementProposal;
  onAccept: () => void;
  onReject: () => void;
  rejectLabel?: string;
}) {
  return (
    <div className="card approval-banner">
      <h3>{proposalTitle(proposal)}</h3>
      <p>
        <code>{proposal.path}</code>
      </p>
      {proposal.purpose && (
        <div className="statement-purpose">
          <p className="note">
            Summary now (<code>{proposal.purpose.file}</code>): {proposal.purpose.old ?? '(none)'}
          </p>
          <p>New summary: {proposal.purpose.new}</p>
        </div>
      )}
      {proposal.lines.length > 0 && <pre className="statement-diff diff-add">{proposalDiff(proposal)}</pre>}
      <p className="note">{proposal.reason}</p>
      <div className="row">
        <button className="primary" onClick={onAccept}>
          Accept
        </button>
        <button className="danger" onClick={onReject}>
          {rejectLabel}
        </button>
      </div>
    </div>
  );
}

/** The changes a chart revise or refresh proposed, waiting for the user. `onWritten` runs
 *  after an accepted change is written (e.g. to reload the chart). */
export function useProposedStatements(
  notify: (text: string) => void,
  onError: (e: unknown) => void,
  onWritten?: () => void,
) {
  const [pending, setPending] = useState<StatementProposal[]>([]);
  const drop = (folder: string) => setPending((prev) => prev.filter((p) => p.folder !== folder));
  async function accept(proposal: StatementProposal) {
    try {
      await api.acceptStatements(proposal.folder, proposal.statements, proposal.purpose?.new);
      drop(proposal.folder);
      notify(`Updated ${proposal.path}`);
      onWritten?.();
    } catch (e) {
      onError(e);
    }
  }
  return {
    pending,
    add: (added: StatementProposal[] | null | undefined) => setPending((prev) => mergeProposals(prev, added ?? [])),
    accept: (proposal: StatementProposal) => void accept(proposal),
    reject: (proposal: StatementProposal) => drop(proposal.folder),
  };
}

/** Every pending proposal, each with Accept and Reject. */
export function PendingStatements({ statements }: { statements: ReturnType<typeof useProposedStatements> }) {
  return (
    <>
      {statements.pending.map((p) => (
        <StatementApproval
          key={p.folder}
          proposal={p}
          onAccept={() => statements.accept(p)}
          onReject={() => statements.reject(p)}
        />
      ))}
    </>
  );
}
