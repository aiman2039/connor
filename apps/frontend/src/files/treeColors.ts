/**
 * Colours of the file tree: folder roles and git status, as CSS variables of `styles.css`
 * (`--tree-*`, dark in `:root`, light under `[data-theme='light']`).
 */
import type { TreeGitStatus, TreeStatus } from '../api/types.js';
import type { FolderRole } from './fileIcons.js';

/** Icon tint and optional row background of a folder role; plain folders keep the theme colour. */
export interface FolderTint {
  icon?: string;
  fill?: string;
}

/** Source: blue icon. Test and excluded: green or orange icon on a faint row of the same colour. */
export function folderTint(role: FolderRole): FolderTint {
  switch (role) {
    case 'source':
      return { icon: 'var(--tree-source)' };
    case 'test':
      return { icon: 'var(--tree-test)', fill: 'var(--tree-test-fill)' };
    case 'excluded':
      return { icon: 'var(--tree-excluded)', fill: 'var(--tree-excluded-fill)' };
    case 'plain':
      return {};
  }
}

export function statusColor(status: TreeGitStatus): string {
  return `var(--git-${status})`;
}

export const STATUS_LETTER: Record<TreeGitStatus, string> = {
  added: 'A',
  modified: 'M',
  deleted: 'D',
  untracked: 'U',
  ignored: 'I',
};

/** What the tree shows for one path: the colour, and the letter when the path has its own status. */
export interface PathStatus {
  status: TreeGitStatus;
  letter?: string;
}

/** Status lookups for the tree rows, built once per `GET /api/explore/status`. */
export class StatusIndex {
  private readonly own = new Map<string, TreeGitStatus>();
  /** Untracked or ignored folders: everything inside takes their status. */
  private readonly wholeDirs: Array<[string, TreeGitStatus]> = [];
  /** Folders with a changed (not ignored) path inside. */
  private readonly changedDirs = new Set<string>();

  constructor(status: TreeStatus | null) {
    for (const entry of status?.entries ?? []) {
      this.own.set(entry.path, entry.status);
      if (entry.dir) this.wholeDirs.push([`${entry.path}/`, entry.status]);
      if (entry.status === 'ignored') continue;
      const parts = entry.path.split('/');
      for (let i = 1; i < parts.length; i += 1) this.changedDirs.add(parts.slice(0, i).join('/'));
    }
  }

  /** `path` is workspace-relative with `/`. */
  of(path: string, isFolder: boolean): PathStatus | null {
    const own = this.own.get(path);
    if (own) return { status: own, letter: STATUS_LETTER[own] };
    const whole = this.wholeDirs.find(([dir]) => path.startsWith(dir));
    // Inside an ignored folder only the folder itself carries the letter.
    if (whole) return whole[1] === 'ignored' ? { status: 'ignored' } : { status: whole[1], letter: STATUS_LETTER[whole[1]] };
    if (isFolder && this.changedDirs.has(path)) return { status: 'modified' };
    return null;
  }
}
