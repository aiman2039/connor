import type { CheckDiagnostic } from '../api/types.js';
import { visibleOwner } from './chartView.js';

/** C0019 findings behind a dependency between two drawn folders: uses of symbols that the
 *  target does not `expose`. Nested components roll up to the drawn folder. */
export function unexposedUses(diagnostics: readonly CheckDiagnostic[], from: string, to: string): CheckDiagnostic[] {
  return diagnostics.filter(
    (d) =>
      d.code === 'C0019' &&
      !!d.component &&
      !!d.target &&
      visibleOwner(d.component, [from]) === from &&
      visibleOwner(d.target, [to]) === to,
  );
}

/** True when a piece of evidence (`file:line`) is the first use that a C0019 finding names. */
export function isUnexposed(findings: readonly CheckDiagnostic[], file: string, line: number | null): boolean {
  return findings.some((d) => d.file === file && d.line === line);
}
