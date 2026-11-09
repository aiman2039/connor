import { useCallback, useEffect, useMemo, useState } from 'react';
import type { FlowNode } from '../api/types.js';
import { api } from '../api/api.js';
import { describeError } from '../ui/toasts.js';
import { Icon } from '../ui/Icon.js';
import { META_FILE } from './componentFiles.js';

export interface FileTreeProps {
  /** Path of the level the canvas currently shows. Empty string means the component root. */
  activePath: string;
  onOpen: (node: FlowNode) => void;
}

interface TreeRowProps {
  node: FlowNode;
  depth: number;
  activePath: string;
  expanded: Set<string>;
  loading: Set<string>;
  childrenByPath: Record<string, FlowNode[]>;
  filter: string;
  onToggle: (path: string) => void;
  onOpen: (node: FlowNode) => void;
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
  const { node, depth, activePath, expanded, loading, childrenByPath, filter, onToggle, onOpen } =
    props;
  const isFolder = node.kind !== 'file';
  const isOpen = expanded.has(node.folder);
  const children = childrenByPath[node.folder] ?? [];
  const isLoading = loading.has(node.folder);
  const isActive = activePath === node.folder;

  if (!containsMatch(node, filter, childrenByPath)) return null;

  return (
    <>
      <div
        className={`tree-row${isActive ? ' active' : ''}${isOpen ? ' open' : ''}`}
        style={{ paddingLeft: 6 + depth * 12 }}
      >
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
        <button className="tree-label" onClick={() => onOpen(node)} title={node.folder}>
          <span className={`tree-glyph${isFolder ? ' folder' : ''}`}><Icon name={isFolder ? 'folder' : 'file'} size={14} /></span>
          <span className="tree-name">{node.title}</span>
          {node.hasConnorFile && <span className="tree-dot" title={`${META_FILE} metadata`} />}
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
              onToggle={onToggle}
              onOpen={onOpen}
            />
          ))}
          {!isLoading && children.length === 0 && (
            <div className="tree-empty" style={{ paddingLeft: 18 + depth * 12 }}>
              empty
            </div>
          )}
        </>
      )}
    </>
  );
}

export function FileTree({ activePath, onOpen }: FileTreeProps) {
  const [childrenByPath, setChildrenByPath] = useState<Record<string, FlowNode[]>>({});
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [error, setError] = useState('');

  /** Loads one folder. While the backend is unreachable or restarting (5xx, network),
   * retries with backoff (1, 2, 4, 8 s) before showing the error with a Retry button. */
  const load = useCallback(async (path: string, attempt = 0): Promise<void> => {
    setLoading((prev) => new Set(prev).add(path));
    try {
      const level = await api.explore(path === '' ? '.' : path);
      setChildrenByPath((prev) => ({ ...prev, [path]: level.nodes }));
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
            onToggle={toggle}
            onOpen={onOpen}
          />
        ))}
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
