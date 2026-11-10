import { describe, expect, it } from 'vitest';
import type { StatementProposal } from '../api/types.js';
import { mergeProposals, proposalDiff, proposalTitle } from './proposals.js';

const proposal = (folder: string, statements: string[]): StatementProposal => ({
  folder,
  path: `${folder}/.connor.md`,
  statements,
  lines: statements.map((s) => `unverified "${s}" reason "proposed by model"`),
  reason: '`.connor.md` defines the component; changes need approval',
  purpose: null,
});

describe('statement proposals', () => {
  it('keeps one proposal per folder, the newest', () => {
    const merged = mergeProposals([proposal('a', ['x']), proposal('b', ['y'])], [proposal('a', ['z'])]);
    expect(merged.map((p) => [p.folder, p.statements[0]])).toEqual([
      ['b', 'y'],
      ['a', 'z'],
    ]);
  });

  it('names what the write changes', () => {
    expect(proposalTitle(proposal('a', ['x']))).toBe('Write 1 model statement?');
    const both = { ...proposal('a', ['x', 'y']), purpose: { old: 'Old', new: 'New', file: 'a/.connor.md' } };
    expect(proposalTitle(both)).toBe('Write the summary and 2 model statements?');
    expect(proposalTitle({ ...proposal('a', []), purpose: { old: null, new: 'New', file: 'a/.connor.jsonc' } })).toBe('Write the summary?');
  });

  it('shows the exact lines a write adds', () => {
    expect(proposalDiff(proposal('a', ['Saves once', 'Never retries']))).toBe(
      '+ unverified "Saves once" reason "proposed by model"\n+ unverified "Never retries" reason "proposed by model"',
    );
  });
});
