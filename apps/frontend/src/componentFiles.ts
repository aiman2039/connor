/** File name of a component's JSONC metadata (`META_FILE` in the backend). */
export const META_FILE = '.connor.jsonc';

/** File name of a component's spec (`SPEC_FILE` in the backend). */
export const SPEC_FILE = '.connor.spec';

/** `name` inside a repo-relative `folder` (`name` alone for the root `.`). */
export function componentFile(folder: string, name: string): string {
  return folder === '.' ? name : `${folder}/${name}`;
}

/** True when a file name holds JSON or JSONC (including the component metadata). */
export function isJsonFile(name: string): boolean {
  return /\.jsonc?$/.test(name);
}
