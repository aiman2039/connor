import { useState } from 'react';
import { api } from '../api/api.js';
import type { StatementProposal } from '../api/types.js';
import { mergeProposals, proposalDiff } from './proposals.js';

/** Statements a model proposed for a `.connor.md`, shown as the exact lines the write adds,
 *  with the same approval text an agent's spec write shows. Nothing is written until accepted. */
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
      <h3>Write {proposal.lines.length} model statement{proposal.lines.length === 1 ? '' : 's'}?</h3>
      <p>
        <code>{proposal.path}</code>
      </p>
      <pre className="statement-diff diff-add">{proposalDiff(proposal)}</pre>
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

/** The statements a chart revise or refresh proposed, waiting for the user. */
export function useProposedStatements(notify: (text: string) => void, onError: (e: unknown) => void) {
  const [pending, setPending] = useState<StatementProposal[]>([]);
  const drop = (folder: string) => setPending((prev) => prev.filter((p) => p.folder !== folder));
  async function accept(proposal: StatementProposal) {
    try {
      await api.acceptStatements(proposal.folder, proposal.statements);
      drop(proposal.folder);
      notify(`Added ${proposal.lines.length} unverified statement(s) to ${proposal.path}`);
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
