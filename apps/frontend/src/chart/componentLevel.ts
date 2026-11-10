import { visibleOwner, within } from './chartView.js';
import type { ExploredLevel, FlowEdge, FlowNode } from '../api/types.js';

/** Node kind of the one node that groups a level's files outside its child components. */
export const OWN_FILES_KIND = 'own-files';
/** Node kind of a stub for a component outside the drilled folder. */
export const EXTERNAL_KIND = 'external';

/** True for nodes the chart can drill into. */
export function canDrill(node: Pick<FlowNode, 'kind'>): boolean {
  const kind = node.kind ?? 'folder';
  return kind === 'folder' || kind === 'file' || kind === OWN_FILES_KIND || kind === EXTERNAL_KIND;
}

/** Components strictly inside `path` with no other such component between `path` and
 *  them, sorted by folder. Folders that are not components (e.g. `src`) are skipped. */
export function childComponents(components: readonly FlowNode[], path: string): FlowNode[] {
  const inside = components.filter((c) => c.folder !== path && within(c.folder, path));
  return inside
    .filter((c) => !inside.some((d) => d.folder !== c.folder && within(c.folder, d.folder)))
    .sort((a, b) => a.folder.localeCompare(b.folder));
}

/** The deepest component whose folder is `path` or contains it. */
export function ownerComponent(components: readonly FlowNode[], path: string): FlowNode | null {
  let best: FlowNode | null = null;
  for (const c of components) {
    // `.` (length 1) is shorter than every other folder, so the deepest one wins.
    if (within(path, c.folder) && (!best || c.folder.length > best.folder.length)) best = c;
  }
  return best;
}

/** One explored folder split for the own-files node: entries that belong to no child
 *  component (`own`), and plain folders that hold child components (`descend` into them). */
export function splitOwnEntries(
  level: Pick<ExploredLevel, 'nodes'>,
  childFolders: readonly string[],
): { own: FlowNode[]; descend: string[] } {
  const own: FlowNode[] = [];
  const descend: string[] = [];
  for (const n of level.nodes) {
    if (childFolders.includes(n.folder) || isComponentMeta(n)) continue;
    if (n.kind === 'folder' && childFolders.some((c) => within(c, n.folder))) descend.push(n.folder);
    else own.push(n);
  }
  return { own, descend };
}

/** Path of `folder` below `path`: `src/lib.rs` for `apps/backend` + `apps/backend/src/lib.rs`. */
function relativeTo(folder: string, path: string): string {
  if (path === '.') return folder;
  return folder.startsWith(`${path}/`) ? folder.slice(path.length + 1) : folder;
}

/** Up to `max` names, then `+N`. */
function summarize(names: readonly string[], max: number): string {
  const head = names.slice(0, max).join(', ');
  return names.length > max ? `${head}, +${names.length - max}` : head;
}

export interface ComponentLevelInput {
  /** The drilled folder. */
  path: string;
  /** Every component of the components graph (root data). */
  components: readonly FlowNode[];
  /** Code edges of the components graph. */
  edges: readonly FlowEdge[];
  /** Declared `uses` edges (`GraphResponse.declared`). */
  declared: readonly FlowEdge[];
  /** Files and plain folders under `path` that are in no child component. */
  ownEntries: readonly FlowNode[];
}

/** Merges edges with the same ends and kind: labels, types and marks joined, first evidence kept. */
function mergeEdges(edges: readonly FlowEdge[]): FlowEdge[] {
  const out = new Map<string, { edge: FlowEdge; labels: string[]; types: string[] }>();
  const parts = (s: string | null | undefined) => (s ? s.split(', ').filter((p) => !/^\+\d+$/.test(p)) : []);
  for (const e of edges) {
    const key = `${e.from}→${e.to}→${e.kind ?? ''}`;
    const prev = out.get(key);
    if (!prev) {
      out.set(key, { edge: { ...e }, labels: parts(e.label), types: parts(e.dataType) });
      continue;
    }
    for (const l of parts(e.label)) if (!prev.labels.includes(l)) prev.labels.push(l);
    for (const t of parts(e.dataType)) if (!prev.types.includes(t)) prev.types.push(t);
    prev.edge.inferred = Boolean(prev.edge.inferred && e.inferred);
    if (e.marks?.length) prev.edge.marks = [...new Set([...(prev.edge.marks ?? []), ...e.marks])];
  }
  return [...out.values()]
    .map(({ edge, labels, types }) => ({
      ...edge,
      label: labels.length ? summarize(labels, 3) : (edge.label ?? null),
      dataType: types.length ? summarize(types, 4) : (edge.dataType ?? null),
    }))
    .sort((a, b) => `${a.from} ${a.to} ${a.kind ?? ''}`.localeCompare(`${b.from} ${b.to} ${b.kind ?? ''}`));
}

/**
 * One Components-mode drill level for `path`, or `null` when no component is inside it
 * (then the plain folder view applies). Nodes: the child components, one own-files node
 * for the rest of the folder, and one stub per outside component an edge reaches.
 * Edges: code edges rolled up to those nodes, plus declared `uses` for pairs without a
 * code edge. Edges that do not touch a child component are dropped.
 */
export function componentLevel(input: ComponentLevelInput): { nodes: FlowNode[]; edges: FlowEdge[] } | null {
  const { path, components, edges, declared, ownEntries } = input;
  const children = childComponents(components, path);
  if (children.length === 0) return null;
  const childFolders = children.map((c) => c.folder);
  const byId = new Map(components.map((c) => [c.id, c]));
  const owner = ownerComponent(components, path);
  const ownId = `own:${path}`;
  const hasOwn = ownEntries.length > 0;
  const stubs = new Map<string, FlowNode>();
  const childIds = new Set(children.map((c) => c.id));

  const place = (id: string): string | null => {
    const c = byId.get(id);
    if (!c) return null;
    if (c.folder !== path && within(c.folder, path)) {
      const folder = visibleOwner(c.folder, childFolders);
      return folder ? (children.find((x) => x.folder === folder)?.id ?? null) : null;
    }
    if (owner && c.id === owner.id) return hasOwn ? ownId : null;
    const stubId = `ext:${c.id}`;
    if (!stubs.has(stubId)) {
      stubs.set(stubId, {
        ...c,
        id: stubId,
        slug: stubId,
        kind: EXTERNAL_KIND,
        oneLiner: `outside this level · ${c.folder}`,
        paragraph: c.oneLiner,
        spec: [],
        status: 'draft',
        freshness: { state: 'unreviewed' },
        childCount: 0,
      });
    }
    return stubId;
  };

  const placed = (list: readonly FlowEdge[]) =>
    list.flatMap((e) => {
      if (e.kind === 'contains') return [];
      const from = place(e.from);
      const to = place(e.to);
      if (!from || !to || from === to) return [];
      if (!childIds.has(from) && !childIds.has(to)) return [];
      return [{ ...e, from, to }];
    });

  const code = placed(edges);
  const pairs = new Set(code.map((e) => `${e.from}→${e.to}`));
  const intent = placed(declared).filter((e) => !pairs.has(`${e.from}→${e.to}`));
  const levelEdges = mergeEdges([...code, ...intent]);

  // A stub stays only when an edge that was kept reaches it.
  const used = new Set(levelEdges.flatMap((e) => [e.from, e.to]));
  const nodes: FlowNode[] = [...children];
  if (hasOwn) {
    const names = ownEntries.map((n) => relativeTo(n.folder, path)).sort();
    nodes.push({
      ...(owner ?? children[0]!),
      id: ownId,
      slug: ownId,
      folder: path,
      parent: null,
      title: `${owner?.title ?? path} (own files)`,
      oneLiner: summarize(names, 6),
      paragraph: `Files under '${path}' that are in no child component.`,
      spec: [],
      kind: OWN_FILES_KIND,
      status: 'draft',
      freshness: { state: 'unreviewed' },
      hasConnorFile: false,
      hasAgentsMd: false,
      childCount: ownEntries.length,
      role: null,
    });
  }
  for (const stub of [...stubs.values()].sort((a, b) => a.folder.localeCompare(b.folder))) {
    if (used.has(stub.id)) nodes.push(stub);
  }
  return { nodes, edges: levelEdges };
}

/** Edges of explored folders that stay between `entries`. */
export function edgesWithin(levels: readonly Pick<ExploredLevel, 'edges'>[], entries: readonly FlowNode[]): FlowEdge[] {
  const ids = new Set(entries.map((n) => n.id));
  return levels.flatMap((l) => l.edges).filter((e) => ids.has(e.from) && ids.has(e.to));
}

/** Drops the repo root card when it has no dependency edges: Home already stands for it. */
export function withoutIdleRoot<T extends Pick<FlowNode, 'id' | 'folder'>>(
  nodes: readonly T[],
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind'>[],
): T[] {
  return nodes.filter(
    (n) => n.folder !== '.' || edges.some((e) => e.kind !== 'contains' && (e.from === n.id || e.to === n.id)),
  );
}

/** True when the explorer can list definitions in this file (Rust, TypeScript, JavaScript). */
export function hasSymbols(path: string): boolean {
  return /\.(rs|tsx?|mts|cts|jsx?|mjs|cjs)$/.test(path);
}

/** Sort key that puts folders and code before config and docs. */
export function codeRank(node: { kind?: string | null; folder?: string }): number {
  return node.kind === 'file' && !hasSymbols(node.folder ?? '') ? 1 : 0;
}

/** A component's own `.connor.*` files: its Inspector lists them, they are not parts of it. */
function isComponentMeta(node: Pick<FlowNode, 'kind' | 'folder'>): boolean {
  return node.kind === 'file' && /(^|\/)\.connor\.(jsonc|md)$/.test(node.folder);
}

/** Most parts a leaf component opens with; larger folders stay one card. */
export const PARTS_LIMIT = 32;

/** The parts of a component with no child components: folders are opened while the
 *  total stays within `limit`, and the import links between the parts are kept. `src` is
 *  only a wrapper around the code, so it always opens; the chart shows large levels in sections. */
export async function expandParts(
  first: ExploredLevel,
  explore: (folder: string) => Promise<ExploredLevel>,
  limit = PARTS_LIMIT,
): Promise<ExploredLevel> {
  const explored = [first];
  let parts = [...first.nodes];
  const src = parts.find((n) => n.kind === 'folder' && n.folder.endsWith('/src'));
  if (src) {
    const level = await explore(src.folder);
    parts = [...parts.filter((n) => n.id !== src.id), ...level.nodes];
    explored.push(level);
  }
  for (let depth = 0; depth < 4; depth++) {
    const folders = parts.filter((n) => n.kind === 'folder');
    if (folders.length === 0) break;
    const levels = await Promise.all(folders.map((f) => explore(f.folder)));
    const children = levels.flatMap((level) => level.nodes);
    if (parts.length - folders.length + children.length > limit) break;
    const opened = new Set(folders.map((f) => f.id));
    parts = [...parts.filter((n) => !opened.has(n.id)), ...children];
    explored.push(...levels);
  }
  parts = parts.filter((n) => !isComponentMeta(n));
  return { ...first, nodes: parts, edges: edgesWithin(explored, parts), truncated: explored.some((level) => level.truncated) };
}
