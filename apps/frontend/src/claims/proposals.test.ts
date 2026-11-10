import { describe, expect, it } from 'vitest';
import type { StatementProposal } from '../api/types.js';
import { mergeProposals, proposalDiff } from './proposals.js';

const proposal = (folder: string, statements: string[]): StatementProposal => ({
  folder,
  path: `${folder}/.connor.md`,
  statements,
  lines: statements.map((s) => `unverified "${s}" reason "proposed by model"`),
  reason: '`.connor.md` defines the component; changes need approval',
});

describe('statement proposals', () => {
  it('keeps one proposal per folder, the newest', () => {
    const merged = mergeProposals([proposal('a', ['x']), proposal('b', ['y'])], [proposal('a', ['z'])]);
    expect(merged.map((p) => [p.folder, p.statements[0]])).toEqual([
      ['b', 'y'],
      ['a', 'z'],
    ]);
  });

  it('shows the exact lines a write adds', () => {
    expect(proposalDiff(proposal('a', ['Saves once', 'Never retries']))).toBe(
      '+ unverified "Saves once" reason "proposed by model"\n+ unverified "Never retries" reason "proposed by model"',
    );
  });
});
