import { PathIcon } from '../files/TreeIcon.js';

interface Props {
  /** The open files, in the order they were opened. */
  files: readonly string[];
  /** The file the editor shows; `null` = the chart (or another view) shows. */
  active: string | null;
  onOpen: (path: string) => void;
  onClose: (path: string) => void;
}

/** Adds `path` to the open files (at the end); already open = unchanged. */
export function withOpenFile(files: readonly string[], path: string): string[] {
  return files.includes(path) ? [...files] : [...files, path];
}

/** The file to show after `path` closes: the next open file, else the one before it, else
 *  none (the chart). Only matters when `path` is the one shown. */
export function afterClose(files: readonly string[], path: string): string | null {
  const index = files.indexOf(path);
  const rest = files.filter((f) => f !== path);
  if (index < 0 || rest.length === 0) return null;
  return rest[Math.min(index, rest.length - 1)] ?? null;
}

/** The left rail's Open tab: one click switches the editor to a
 *  file, ✕ closes it. Files stay open while the chart shows. */
export function OpenFiles({ files, active, onOpen, onClose }: Props) {
  if (files.length === 0) return <p className="open-files-empty">No open files. Open one from Files or the chart.</p>;
  return (
    <section className="open-files" aria-label="Open files">
      <ul>
        {files.map((path) => {
          const name = path.slice(path.lastIndexOf('/') + 1);
          const dir = path.slice(0, Math.max(0, path.lastIndexOf('/')));
          return (
            <li key={path} className={path === active ? 'on' : ''}>
              <button type="button" className="open-file" title={path} aria-current={path === active ? 'page' : undefined} onClick={() => onOpen(path)}>
                <PathIcon path={path} folder={false} size={13} />
                <span className="open-file-name">{name}</span>
                {dir && <span className="open-file-dir">{dir}</span>}
              </button>
              <button type="button" className="ghost open-file-close" aria-label={`Close ${path}`} title="Close" onClick={() => onClose(path)}>
                ×
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
