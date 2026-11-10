import type { AgentThreadHeader, CheckClaim, CheckDiagnostic } from '../api/types.js';

/** One way to fix a finding: a thread scoped to `scope` with `goal`, and what it changes. */
export interface FixEnd {
  scope: string;
  goal: string;
  /** Which rule the choice changes, or that the rule stays. */
  rule: string;
}

/** Findings only the owner can clear (`connor approve`): an agent never changes approval. */
const OWNER_ONLY = new Set(['C0027', 'C0028']);

/** True when a thread can fix the finding: it has a component, and an agent may fix it. */
export function canFix(d: Pick<CheckDiagnostic, 'code' | 'component'>): boolean {
  return Boolean(d.component) && !OWNER_ONLY.has(d.code);
}

/** The ends a finding can be fixed at, the owning component first. A finding between two
 *  components where either side can change (a hidden symbol, a layer break) offers both,
 *  and names the rule each choice changes. */
export function fixEnds(d: Pick<CheckDiagnostic, 'code' | 'component' | 'target' | 'message'>): FixEnd[] {
  if (!d.component || OWNER_ONLY.has(d.code)) return [];
  const c = d.component;
  const t = d.target ?? '';
  const code = t ? d.code : '';
  switch (code) {
    case 'C0004':
      return [{ scope: c, goal: `Remove the undeclared use of ${t} from ${c} (C0004)`, rule: `the rule stays; to keep the use, declare \`uses ${t}\` instead` }];
    case 'C0010':
      return [{ scope: c, goal: `Remove the call from ${c} to ${t} (C0010)`, rule: `keeps \`never ${t}\` in ${c}` }];
    case 'C0019':
      return [
        { scope: c, goal: `Stop using the symbols ${t} does not expose in ${c} (C0019)`, rule: `keeps the \`expose\` list of ${t}` },
        { scope: t, goal: `Expose what ${c} uses from ${t}, or give it a public way (C0019)`, rule: `changes the \`expose\` list of ${t}` },
      ];
    case 'C0024':
      return [
        { scope: c, goal: `Remove the call from ${c} up to ${t} (C0024)`, rule: 'keeps the layers' },
        { scope: t, goal: `Move what ${c} needs from ${t} to a lower layer (C0024)`, rule: `keeps the layers; changes ${t}` },
      ];
    default:
      return [{ scope: c, goal: `Fix ${d.code} in ${c}: ${oneLine(d.message)}`, rule: 'the rule stays' }];
  }
}

/** True when a thread can make the claim hold: a `holds` or `unverified` statement that
 *  is not proven, or another claim that is violated or open. */
export function claimNeedsFix(claim: Pick<CheckClaim, 'kind' | 'verdict'>): boolean {
  if (claim.kind === 'unverified') return true;
  if (claim.kind === 'holds') return claim.verdict.state !== 'proven' && claim.verdict.state !== 'excepted';
  return claim.verdict.state === 'violated' || claim.verdict.state === 'open';
}

/** The goal of a thread for a claim: a test for a statement, else the claim must hold. */
export function claimGoal(claim: Pick<CheckClaim, 'kind' | 'label' | 'component'>): string {
  if (claim.kind === 'holds' || claim.kind === 'unverified') {
    return `Write a test that proves ${claim.label.replace(/^(holds|unverified)\s+/, '')}`;
  }
  return `Make \`${claim.label}\` hold in ${claim.component}`;
}

function oneLine(text: string): string {
  const line = text.split('\n')[0]!.trim();
  return line.length > 120 ? `${line.slice(0, 119)}…` : line;
}

/** The `[context]` note of a fix thread: the finding or claim, where it is, the witness
 *  path, and the explain page of its code. */
export function fixContext(input: {
  finding?: Pick<CheckDiagnostic, 'code' | 'message' | 'help' | 'file' | 'line'>;
  claim?: Pick<CheckClaim, 'label' | 'file' | 'line' | 'verdict' | 'detail' | 'witness'>;
  rule?: string;
  explain?: string;
}): string {
  const lines: string[] = [];
  const { finding, claim } = input;
  if (finding) {
    lines.push(`Finding ${finding.code} at ${finding.file}${finding.line !== null ? `:${finding.line}` : ''}: ${finding.message}`);
    if (finding.help) lines.push(`Help: ${finding.help}`);
  }
  if (claim) {
    lines.push(`Claim \`${claim.label}\` (${claim.verdict.state}) at ${claim.file}${claim.line !== null ? `:${claim.line}` : ''}`);
    if (claim.detail) lines.push(`Detail: ${claim.detail}`);
    const hops = claim.witness ?? [];
    if (hops.length > 0) {
      lines.push('Witness path:');
      for (const h of hops) lines.push(`- ${h.fromName ?? h.fromFolder ?? '?'} -> ${h.toName} at ${h.file}:${h.line}`);
    }
  }
  if (input.rule) lines.push(`This fix ${input.rule}.`);
  if (input.explain?.trim()) lines.push('', input.explain.trim());
  return lines.join('\n');
}

/** The open (not archived) thread already started for this goal, so a second thread is
 *  not started for one finding. The goal names the components, so it is the key. */
export function openThreadFor(threads: readonly AgentThreadHeader[], goal: string): AgentThreadHeader | null {
  return threads.find((t) => !t.archived && t.goal === goal) ?? null;
}
