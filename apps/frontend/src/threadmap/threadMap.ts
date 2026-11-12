import type { AgentThreadHeader, ChangeRequest, GraphDiff } from '../api/types.js';
import { visibleOwner } from '../chart/chartView.js';

/** What the chart needs to know about one agent thread. */
export interface ThreadMapData {
  thread: Pick<AgentThreadHeader, 'id' | 'scope'>;
  /** Files the thread's worktree changed against its base; `null` = unknown (no worktree). */
  files: string[] | null;
  /** Declared dependencies (`uses`) the thread added or removed; `null` = unknown. */
  diff: Pick<GraphDiff, 'addedNodes' | 'addedEdges' | 'removedEdges'> | null;
  /** Change requests (`request_change`), any thread's; only this thread's open ones are drawn. */
  requests: readonly Pick<ChangeRequest, 'from_thread' | 'component' | 'title' | 'status'>[];
  /** All threads; this thread's delegated children are drawn. */
  threads: readonly Pick<AgentThreadHeader, 'id' | 'parent' | 'delegated_by_call' | 'scope' | 'goal' | 'title' | 'archived'>[];
}

export type ThreadEdgeKind = 'added' | 'removed' | 'request' | 'delegate';

/** One arrow of the thread overlay, between visible nodes. */
export interface ThreadEdge {
  from: string;
  to: string;
  kind: ThreadEdgeKind;
  /** The first item's text; `count` says how many items share the arrow. */
  label: string;
  count: number;
}

/** The thread overlay at the current level. */
export interface ThreadMap {
  /** The visible node that holds the thread's scope; `null` = not on this level. */
  scope: string | null;
  /** Visible node → count of changed files under it. */
  touched: Map<string, number>;
  edges: ThreadEdge[];
  /** Changed files with no visible node (outside the level). */
  hiddenFiles: number;
  /** The worktree diff is unknown (a thread in the main tree, or a removed worktree). */
  noWorktree: boolean;
}

/** How a node is marked: inside the scope, touched, or both. */
export type ThreadMark = 'scope' | 'touched' | 'both';

/** The parent folder of a repo-relative file; `.` for a file at the root. */
export function folderOf(file: string): string {
  const cut = file.lastIndexOf('/');
  return cut > 0 ? file.slice(0, cut) : '.';
}

/** The thread overlay for the visible nodes: scope, touched nodes, and arrows for the
 *  declared dependencies the thread added or removed, its open change requests and its
 *  delegated sub-agents. Arrows inside one visible node are dropped. */
export function threadMap(data: ThreadMapData, visible: readonly string[]): ThreadMap {
  const scopeFolder = data.thread.scope ?? '.';
  const scope = visibleOwner(scopeFolder, visible);
  const touched = new Map<string, number>();
  let hiddenFiles = 0;
  for (const file of data.files ?? []) {
    const owner = visibleOwner(folderOf(file), visible);
    if (owner) touched.set(owner, (touched.get(owner) ?? 0) + 1);
    else hiddenFiles += 1;
  }
  const edges = new Map<string, ThreadEdge>();
  const add = (fromFolder: string, toFolder: string, kind: ThreadEdgeKind, label: string) => {
    const from = visibleOwner(fromFolder, visible);
    const to = visibleOwner(toFolder, visible);
    if (!from || !to || from === to) return;
    const key = `${kind}|${from}|${to}`;
    const seen = edges.get(key);
    if (seen) seen.count += 1;
    else edges.set(key, { from, to, kind, label, count: 1 });
  };
  for (const [from, to] of data.diff?.removedEdges ?? []) add(from, to, 'removed', 'uses removed');
  for (const [from, to] of data.diff?.addedEdges ?? []) add(from, to, 'added', 'uses added');
  for (const r of data.requests) {
    if (r.from_thread === data.thread.id && r.status === 'open') add(scopeFolder, r.component, 'request', `request: ${r.title}`);
  }
  for (const t of data.threads) {
    if (t.parent === data.thread.id && t.delegated_by_call && !t.archived) {
      add(scopeFolder, t.scope ?? '.', 'delegate', `delegate: ${t.title ?? t.goal}`);
    }
  }
  return { scope, touched, edges: [...edges.values()], hiddenFiles, noWorktree: data.files === null };
}

/** The text drawn on an arrow: `request: fix x (+2 more)`. */
export function threadEdgeLabel(e: Pick<ThreadEdge, 'label' | 'count'>): string {
  return e.count > 1 ? `${e.label} (+${e.count - 1} more)` : e.label;
}

/** How the overlay marks the node of `folder`; `undefined` = not marked. */
export function threadMark(map: ThreadMap, folder: string): ThreadMark | undefined {
  const inScope = map.scope === folder;
  const touched = map.touched.has(folder);
  if (inScope && touched) return 'both';
  if (inScope) return 'scope';
  return touched ? 'touched' : undefined;
}

/** Stroke of each arrow kind. */
export const THREAD_EDGE_STYLE: Record<ThreadEdgeKind, { color: string; dash?: string; label: string }> = {
  added: { color: 'var(--ok)', label: 'uses added' },
  removed: { color: 'var(--danger)', dash: '6 4', label: 'uses removed' },
  request: { color: 'var(--warn)', dash: '4 3', label: 'change request' },
  delegate: { color: 'var(--accent)', dash: '1 4', label: 'delegated' },
};

/** The arrow kinds that `edges` draw, in legend order. */
export function threadKindsDrawn(edges: readonly Pick<ThreadEdge, 'kind'>[]): ThreadEdgeKind[] {
  const kinds = new Set(edges.map((e) => e.kind));
  return (Object.keys(THREAD_EDGE_STYLE) as ThreadEdgeKind[]).filter((k) => kinds.has(k));
}

/** Footer text: `thread: scope a · 3 touched · 1 added · 1 request`. */
export function threadSummary(map: ThreadMap): string {
  const count = (kind: ThreadEdgeKind) => map.edges.filter((e) => e.kind === kind).length;
  const parts = [
    map.scope ? `scope ${map.scope}` : 'scope not on this level',
    map.noWorktree ? 'no worktree diff' : `${map.touched.size} touched`,
  ];
  if (map.hiddenFiles > 0) parts.push(`${map.hiddenFiles} file(s) off this level`);
  const kinds: [ThreadEdgeKind, string][] = [
    ['added', 'added'],
    ['removed', 'removed'],
    ['request', 'request(s)'],
    ['delegate', 'delegated'],
  ];
  for (const [kind, word] of kinds) {
    const n = count(kind);
    if (n > 0) parts.push(`${n} ${word}`);
  }
  return `thread: ${parts.join(' · ')}`;
}

/** Option label of a thread in the overlay's list. */
export function threadLabel(t: Pick<AgentThreadHeader, 'title' | 'goal' | 'preview' | 'id' | 'scope' | 'status'>): string {
  const name = t.title || t.goal || t.preview || t.id;
  const status = t.status && t.status !== 'idle' ? ` · ${t.status}` : '';
  return `${name} · ${t.scope ?? '.'}${status}`;
}
