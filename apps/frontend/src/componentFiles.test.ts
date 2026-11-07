import { describe, expect, it } from 'vitest';
import { META_FILE, SPEC_FILE, componentFile, isJsonFile } from './componentFiles.js';

describe('component files', () => {
  it('names the metadata file .connor.jsonc', () => {
    expect(META_FILE).toBe('.connor.jsonc');
    expect(SPEC_FILE).toBe('.connor.spec');
  });

  it('joins a folder and a file name', () => {
    expect(componentFile('.', META_FILE)).toBe('.connor.jsonc');
    expect(componentFile('apps/cli', META_FILE)).toBe('apps/cli/.connor.jsonc');
    expect(componentFile('apps/cli', SPEC_FILE)).toBe('apps/cli/.connor.spec');
  });

  it('treats .json and .jsonc as JSON, not the spec', () => {
    expect(isJsonFile(META_FILE)).toBe(true);
    expect(isJsonFile('package.json')).toBe(true);
    expect(isJsonFile(SPEC_FILE)).toBe(false);
    expect(isJsonFile('.connor')).toBe(false);
  });
});
