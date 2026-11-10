import { describe, expect, it } from 'vitest';
import type { CheckDiagnostic } from '../api/types.js';
import { isUnexposed, unexposedUses } from './exposure.js';

const finding = (component: string, target: string, code = 'C0019'): CheckDiagnostic => ({
  file: `${component}/lib.rs`,
  line: 2,
  code,
  message: `\`${component}\` uses \`other\` of \`${target}\``,
  help: null,
  component,
  target,
});

describe('unexposedUses', () => {
  it('keeps C0019 findings between the drawn folders, nested ones rolled up', () => {
    const all = [finding('a', 'b'), finding('a/x', 'b/y'), finding('b', 'a'), finding('a', 'b', 'C0004'), finding('c', 'b')];
    expect(unexposedUses(all, 'a', 'b').map((d) => d.file)).toEqual(['a/lib.rs', 'a/x/lib.rs']);
  });

  it('marks the evidence a finding names', () => {
    const found = [finding('a', 'b')];
    expect(isUnexposed(found, 'a/lib.rs', 2)).toBe(true);
    expect(isUnexposed(found, 'a/lib.rs', 3)).toBe(false);
  });
});
