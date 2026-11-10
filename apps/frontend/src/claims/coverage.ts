import type { CheckCoverage, CoverageGap, CoverageRule } from '../api/types.js';

/** The entry-point rule: HTTP route handlers and `entry` lines that a flow names. */
export const ENTRIES_RULE = 'flows for entries';

/** `entries 1/104 in flows · boundary 38/53 · …` (the `connor check -v` line), or `''`. */
export function coverageText(coverage: CheckCoverage | undefined): string {
  if (!coverage || coverage.rules.length === 0) return '';
  return coverage.rules
    .map((r) => (r.rule === ENTRIES_RULE ? `entries ${r.covered}/${r.total} in flows` : `${r.rule} ${r.covered}/${r.total}`))
    .join(' · ');
}

function inside(component: string, folder: string): boolean {
  return folder === '.' || component === folder || component.startsWith(`${folder}/`);
}

/** The gaps of `folder` and the components inside it, rule by rule in report order. */
export function coverageGaps(coverage: CheckCoverage | undefined, folder: string): { rule: CoverageRule; gap: CoverageGap }[] {
  if (!coverage) return [];
  return coverage.rules.flatMap((rule) => rule.gaps.filter((gap) => inside(gap.component, folder)).map((gap) => ({ rule, gap })));
}

/** True when `folder` itself has no `never` line (the `no boundary` card badge). */
export function hasNoBoundary(coverage: CheckCoverage | undefined, folder: string): boolean {
  return coverage?.rules.some((r) => r.rule === 'boundary' && r.gaps.some((g) => g.component === folder)) ?? false;
}

const MISSING: Record<string, string> = {
  boundary: 'no `never` line',
  layer: 'no `layer` line',
  expose: 'no `expose` line, though others use it',
  effects: 'no `effects` line',
  holds: 'no `holds` or `unverified` line',
};

/** One gap in words: `GET /api/check -> run_check: in no flow`, `apps/x: no \`never\` line`. */
export function gapText(rule: string, gap: CoverageGap): string {
  if (rule === ENTRIES_RULE) return `${gap.label}: in no flow`;
  return `${gap.component}: ${MISSING[rule] ?? `no \`${rule}\` line`}`;
}
