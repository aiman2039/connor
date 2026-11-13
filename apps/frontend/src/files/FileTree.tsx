import { KeyRound, Lock } from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FlowNode } from '../api/types.js';
import { pinPathFor, startPinDrag } from '../api/pinDrag.js';
import { api } from '../api/api.js';
import { describeError } from '../ui/toasts.js';
import { Icon } from '../ui/Icon.js';
import { META_FILE } from './componentFiles.js';
import { fileIcon, folderIcon, folderRole } from './fileIcons.js';
import { StatusIndex, folderTint, statusColor } from './treeColors.js';
import { TreeIcon } from './TreeIcon.js';

/** Pixels per tree level (Terminator's explorer). */
export const TREE_INDENT = 14;
/** Left padding of a depth-0 row. */
const TREE_PAD = 6;

export interface FileTreeProps {
  /** Path of the level the canvas currently shows. Empty string means the component root. */
  activePath: string;
  onOpen: (node: FlowNode) => void;
  /** Right-click on a row: the app's menu at the pointer (#728). */
  onMenu?: (node: FlowNode, x: number, y: number) => void;
}

interface TreeRowProps {
  node: FlowNode;
  depth: number;
  activePath: string;
  expanded: Set<string>;
  loading: Set<string>;
  childrenByPath: Record<string, FlowNode[]>;
  filter: string;
  status: StatusIndex;
  onToggle: (path: string) => void;
  onOpen: (node: FlowNode) => void;
  onMenu?: (node: FlowNode, x: number, y: number) => void;
  /** Path → `read-only` (a tool owns it) or `secret` (`.env*`, listed but never read). */
  marks: Record<string, TreeMark>;
  /** The parent folder is read-only: the row is dimmed, the lock shows only on the top one. */
  inReadOnly?: boolean;
  /** Folders with more entries than the server lists. */
  truncated: ReadonlySet<string>;
}

/** Folders hold at most this many entries in the tree (the server's limit). */
const TREE_LIMIT = 5000;

function MoreNote() {
  return <p className="empty tree-more">More entries than the tree lists ({TREE_LIMIT.toLocaleString()} per folder).</p>;
}

/** How the tree marks an entry it shows but will not let the user change or read. */
export type TreeMark = 'read-only' | 'secret';

/** The marks of one loaded level, by path. */
export function levelMarks(level: { readOnly?: string[]; secrets?: string[] }): Record<string, TreeMark> {
  return {
    ...Object.fromEntries((level.readOnly ?? []).map((p) => [p, 'read-only' as const])),
    ...Object.fromEntries((level.secrets ?? []).map((p) => [p, 'secret' as const])),
  };
}

function matches(node: FlowNode, filter: string): boolean {
  return filter.length === 0 || node.title.toLowerCase().includes(filter);
}

function containsMatch(
  node: FlowNode,
  filter: string,
  childrenByPath: Record<string, FlowNode[]>,
): boolean {
  if (filter.length === 0) return true;
  if (matches(node, filter)) return true;
  const children = childrenByPath[node.folder];
  if (!children) return false;
  return children.some((child) => containsMatch(child, filter, childrenByPath));
}

function TreeRow(props: TreeRowProps) {
  const { node, depth, activePath, expanded, loading, childrenByPath, filter, status, onToggle, onOpen, onMenu, marks, inReadOnly = false, truncated } =
    props;
  const mark = marks[node.folder];
  const readOnly = mark === 'read-only';
  const secret = mark === 'secret';
  const isFolder = node.kind !== 'file';
  const isOpen = expanded.has(node.folder);
  const children = childrenByPath[node.folder] ?? [];
  const isLoading = loading.has(node.folder);
  const isActive = activePath === node.folder;

  if (!containsMatch(node, filter, childrenByPath)) return null;

  const vcs = status.of(node.folder, isFolder);
  const ignored = vcs?.status === 'ignored';
  const tint = isFolder ? folderTint(folderRole(node.title, ignored)) : {};
  const icon = isFolder
    ? ({ kind: 'lucide', name: folderIcon(node.title, isOpen, ignored) } as const)
    : fileIcon(node.title);

  return (
    <>
      <div
        className={`tree-row${isActive ? ' active' : ''}${isOpen ? ' open' : ''}${tint.fill ? ' tinted' : ''}${readOnly ? ' read-only' : ''}${secret ? ' secret' : ''}`}
        style={{ paddingLeft: TREE_PAD + depth * TREE_INDENT, ['--row-fill' as string]: tint.fill }}
      >
        {Array.from({ length: depth }, (_, level) => (
          <span
            key={level}
            className="tree-guide"
            style={{ left: TREE_PAD + level * TREE_INDENT + TREE_INDENT / 2 }}
          />
        ))}
        {isFolder ? (
          <button
            className="tree-chevron"
            aria-label={isOpen ? 'Collapse' : 'Expand'}
            onClick={(e) => {
              e.stopPropagation();
              onToggle(node.folder);
            }}
          >
            {isLoading ? '·' : <Icon name={isOpen ? 'chevronDown' : 'chevronRight'} size={12} />}
          </button>
        ) : (
          <span className="tree-chevron spacer" />
        )}
        <button
          className="tree-label"
          draggable={!isFolder || node.hasConnorFile}
          onDragStart={(e) => startPinDrag(e.dataTransfer, pinPathFor(node.folder, isFolder ? 'component' : 'file'))}
          onClick={() => !secret && onOpen(node)}
          onContextMenu={(e) => {
            if (!onMenu) return;
            e.preventDefault();
            onMenu(node, e.clientX, e.clientY);
          }}
          title={secret ? `${node.folder} · secret (.env*): listed, never read` : readOnly ? `${node.folder} · read-only: a tool owns it (git, Connor, a build)` : node.folder}
        >
          <span className={`tree-glyph${isFolder ? ' folder' : ''}`} style={{ color: tint.icon }}>
            <TreeIcon icon={icon} />
          </span>
          <span className="tree-name" style={{ color: vcs ? statusColor(vcs.status) : undefined }}>
            {node.title}
          </span>
          {node.hasConnorFile && <span className="tree-dot" title={`${META_FILE} metadata`} />}
          {readOnly && !inReadOnly && (
            <span className="tree-mark" aria-label="read-only">
              <Lock size={11} aria-hidden="true" />
            </span>
          )}
          {secret && (
            <span className="tree-mark secret" aria-label="secret">
              <KeyRound size={11} aria-hidden="true" />
            </span>
          )}
          {vcs?.letter && (
            <span className="tree-status" style={{ color: statusColor(vcs.status) }} title={vcs.status}>
              {vcs.letter}
            </span>
          )}
        </button>
      </div>

      {isFolder && isOpen && (
        <>
          {children.map((child) => (
            <TreeRow
              key={child.id}
              node={child}
              depth={depth + 1}
              activePath={activePath}
              expanded={expanded}
              loading={loading}
              childrenByPath={childrenByPath}
              filter={filter}
              status={status}
              onToggle={onToggle}
              onOpen={onOpen}
              onMenu={onMenu}
              marks={marks}
              inReadOnly={readOnly}
              truncated={truncated}
            />
          ))}
          {truncated.has(node.folder) && <MoreNote />}
          {!isLoading && children.length === 0 && (
            <div className="tree-empty" style={{ paddingLeft: TREE_PAD + 16 + (depth + 1) * TREE_INDENT }}>
              empty
            </div>
          )}
        </>
      )}
    </>
  );
}

export function FileTree({ activePath, onOpen, onMenu }: FileTreeProps) {
  const [childrenByPath, setChildrenByPath] = useState<Record<string, FlowNode[]>>({});
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [error, setError] = useState('');
  const [status, setStatus] = useState(() => new StatusIndex(null));
  const [marks, setMarks] = useState<Record<string, TreeMark>>({});
  const [truncated, setTruncated] = useState<ReadonlySet<string>>(new Set());

  // Status colours: read on mount and each time the window gets focus. Best effort.
  useEffect(() => {
    let live = true;
    const read = () =>
      void api
        .treeStatus()
        .then((reply) => live && setStatus(new StatusIndex(reply)))
        .catch(() => undefined);
    read();
    window.addEventListener('focus', read);
    return () => {
      live = false;
      window.removeEventListener('focus', read);
    };
  }, []);

  /** Loads one folder. While the backend is unreachable or restarting (5xx, network),
   * retries with backoff (1, 2, 4, 8 s) before showing the error with a Retry button. */
  const load = useCallback(async (path: string, attempt = 0): Promise<void> => {
    setLoading((prev) => new Set(prev).add(path));
    try {
      // `all`: the tree shows the folder as it is (build output, .git, Connor's folders).
      const level = await api.explore(path === '' ? '.' : path, true);
      setChildrenByPath((prev) => ({ ...prev, [path]: level.nodes }));
      setMarks((prev) => ({ ...prev, ...levelMarks(level) }));
      setTruncated((prev) => {
        const next = new Set(prev);
        if (level.truncated) next.add(path);
        else next.delete(path);
        return next;
      });
      setError('');
    } catch (e) {
      const text = describeError(e);
      if (text.startsWith('Backend unreachable') && attempt < 4) {
        setError(`${text}; retrying…`);
        await new Promise((r) => window.setTimeout(r, 1000 * 2 ** attempt));
        return load(path, attempt + 1);
      }
      setError(text);
    } finally {
      setLoading((prev) => {
        const next = new Set(prev);
        next.delete(path);
        return next;
      });
    }
  }, []);

  useEffect(() => {
    void load('');
    setExpanded((prev) => new Set(prev).add(''));
  }, [load]);

  // Keep the tree open along the path the canvas currently shows.
  useEffect(() => {
    if (!activePath) return;
    const segments = activePath.split('/');
    const ancestors = segments.map((_, index) => segments.slice(0, index + 1).join('/'));
    setExpanded((prev) => new Set([...prev, '', ...ancestors]));
    for (const path of ancestors) {
      void load(path);
    }
  }, [activePath, load]);

  const toggle = useCallback(
    (path: string) => {
      setExpanded((prev) => {
        const next = new Set(prev);
        if (next.has(path)) {
          next.delete(path);
        } else {
          next.add(path);
          if (!childrenByPath[path]) void load(path);
        }
        return next;
      });
    },
    [childrenByPath, load],
  );

  const rootChildren = useMemo(() => childrenByPath[''] ?? [], [childrenByPath]);
  const normalizedFilter = filter.trim().toLowerCase();

  return (
    <div className="file-tree">
      <input
        className="tree-filter"
        value={filter}
        placeholder="Filter loaded entries…"
        onChange={(e) => setFilter(e.target.value)}
      />
      <div className="tree-scroll">
        {rootChildren.map((node) => (
          <TreeRow
            key={node.id}
            node={node}
            depth={0}
            activePath={activePath}
            expanded={expanded}
            loading={loading}
            childrenByPath={childrenByPath}
            filter={normalizedFilter}
            status={status}
            onToggle={toggle}
            onOpen={onOpen}
            onMenu={onMenu}
            marks={marks}
            truncated={truncated}
          />
        ))}
        {truncated.has('') && <MoreNote />}
        {rootChildren.length === 0 && !error && <p className="empty">Loading repository tree…</p>}
        {error && (
          <div className="empty tree-error">
            <p>{error}</p>
            {!error.endsWith('retrying…') && (
              <button className="sm" onClick={() => void load('')}>
                Retry
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
