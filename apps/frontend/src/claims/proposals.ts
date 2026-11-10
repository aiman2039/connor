import type { StatementProposal } from '../api/types.js';

/** The pending proposals after `added`: a newer proposal for a folder replaces the older one. */
export function mergeProposals(pending: StatementProposal[], added: StatementProposal[]): StatementProposal[] {
  const folders = new Set(added.map((p) => p.folder));
  return [...pending.filter((p) => !folders.has(p.folder)), ...added];
}

/** The card heading: what the write changes. */
export function proposalTitle(proposal: StatementProposal): string {
  const n = proposal.lines.length;
  const parts = [
    ...(proposal.purpose ? ['the summary'] : []),
    ...(n > 0 ? [`${n} model statement${n === 1 ? '' : 's'}`] : []),
  ];
  return `Write ${parts.join(' and ')}?`;
}

/** The text of a proposal as a diff of its `.connor.md`: one `+` line per added statement. */
export function proposalDiff(proposal: StatementProposal): string {
  return proposal.lines.map((line) => `+ ${line}`).join('\n');
}
