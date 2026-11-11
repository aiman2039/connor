/** Pin by drag (#728): a file-tree row or a chart card starts the drag, the agent
 *  composer takes the drop and pins the file into the thread's system prompt. */

/** The drag type a file-tree row or a chart card sets. */
export const PIN_MIME = 'application/x-connor-pin';

/** The file a drag pins: a file pins itself; a component folder pins its `.connor.md`. */
export function pinPathFor(path: string, kind: 'file' | 'component'): string {
  if (kind === 'file') return path;
  const folder = path.replace(/\/+$/, '');
  return folder === '.' || folder === '' ? '.connor.md' : `${folder}/.connor.md`;
}

/** Starts a pin drag. */
export function startPinDrag(dt: DataTransfer, path: string): void {
  dt.setData(PIN_MIME, path);
  dt.setData('text/plain', path);
  dt.effectAllowed = 'copy';
}

/** True while a drag carries a pin. */
export function carriesPin(types: readonly string[]): boolean {
  return types.includes(PIN_MIME);
}
