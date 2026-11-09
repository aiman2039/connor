import { within } from './chartView.js';
import { childComponents, ownerComponent } from './componentLevel.js';
import type { FlowNode, GraphMode, RepoSearch } from '../api/types.js';

/** Result groups, in display order. */
export type SearchKind = 'level' | 'component' | 'folder' | 'file' | 'symbol';

export const KIND_LABEL: Record<SearchKind, string> = {
  level: 'In this level',
  component: 'Components',
  folder: 'Folders',
  file: 'Files',
  symbol: 'Symbols',
};

const ORDER: SearchKind[] = ['level', 'component', 'folder', 'file', 'symbol'];
/** Results per group at most. */
const GROUP_LIMIT = 8;

export interface SearchResult {
  kind: SearchKind;
  /** Unique within the list. */
  key: string;
  label: string;
  /** Muted text after the label (path, `file:line`). */
  detail: string;
  /** Folder or file path; the file for a symbol. */
  path: string;
  /** Node id (`level`, `component`). */
  id?: string;
  /** 1-based line (`symbol`). */
  line?: number;
}

export interface SearchGroup {
  kind: SearchKind;
  label: string;
  results: SearchResult[];
}

/**
 * Fuzzy score of `text` for `needle` (lowercase); `null` = no match. Every needle char
 * must appear in order. Starts of words, runs, and matches in the last path segment score
 * more; the needle as one piece scores most. Same rules as the backend file search.
 */
export function fuzzyScore(text: string, needle: string): number | null {
  if (!needle) return 0;
  const hay = text.toLowerCase();
  const nameStart = hay.lastIndexOf('/') + 1;
  let score = 0;
  let at = 0;
  let last = -2;
  for (const want of needle) {
    const found = hay.indexOf(want, at);
    if (found < 0) return null;
    score += 1;
    if (last + 1 === found) score += 5;
    if (found === 0 || '/_-. '.includes(hay[found - 1]!)) score += 8;
    if (found >= nameStart) score += 2;
    last = found;
    at = found + 1;
  }
  if (hay.slice(nameStart).includes(needle)) score += 30;
  else if (hay.includes(needle)) score += 15;
  return score;
}

/** Best score of a node over its title and folder; exact and prefix titles win. */
function nodeScore(n: Pick<FlowNode, 'title' | 'folder'>, needle: string): number | null {
  const title = n.title.toLowerCase();
  const byTitle = fuzzyScore(title, needle);
  const byPath = fuzzyScore(n.folder, needle);
  if (byTitle === null && byPath === null) return null;
  const bonus = title === needle ? 100 : title.startsWith(needle) ? 40 : 0;
  return Math.max((byTitle ?? -Infinity) + bonus + 10, byPath ?? -Infinity);
}

function normalize(query: string): string {
  return query.trim().replace(/^\.\//, '').toLowerCase();
}

/** Nodes ranked for `query`, best first; ties: shorter folder, then folder. */
function rankNodes<T extends Pick<FlowNode, 'title' | 'folder'>>(nodes: readonly T[], query: string): T[] {
  const needle = normalize(query);
  if (!needle) return [];
  return nodes
    .flatMap((n) => {
      const s = nodeScore(n, needle);
      return s === null ? [] : [{ n, s }];
    })
    .sort((a, b) => b.s - a.s || a.n.folder.length - b.n.folder.length || a.n.folder.localeCompare(b.n.folder))
    .map((x) => x.n);
}

/** Ids of the level's nodes that match `query`; empty query = all match (no dimming). */
export function levelMatches(nodes: readonly FlowNode[], query: string): Set<string> | null {
  if (!normalize(query)) return null;
  return new Set(rankNodes(nodes, query).map((n) => n.id));
}

export interface ResultsInput {
  query: string;
  /** Nodes on the canvas now. */
  levelNodes: readonly FlowNode[];
  /** Every component (Components mode root graph); empty in other modes. */
  components: readonly FlowNode[];
  /** Backend folders, files and symbols for the query; `null` while loading. */
  remote: RepoSearch | null;
}

/** Grouped results. A path listed in an earlier group is not repeated in a later one. */
export function searchResults(input: ResultsInput): SearchGroup[] {
  const { query, levelNodes, components, remote } = input;
  if (!normalize(query)) return [];
  const seen = new Set<string>();
  const groups = new Map<SearchKind, SearchResult[]>();
  const add = (r: SearchResult, dedupe = r.path) => {
    const list = groups.get(r.kind) ?? [];
    if (list.length >= GROUP_LIMIT || seen.has(dedupe)) return;
    seen.add(dedupe);
    list.push(r);
    groups.set(r.kind, list);
  };
  for (const n of rankNodes(levelNodes, query)) {
    add({ kind: 'level', key: `level:${n.id}`, label: n.title, detail: n.folder, path: n.folder, id: n.id }, `node:${n.id}`);
  }
  // A component in view is not listed again under Components.
  for (const n of rankNodes(components, query)) {
    if (seen.has(`node:${n.id}`)) continue;
    add({ kind: 'component', key: `component:${n.id}`, label: n.title, detail: n.folder, path: n.folder, id: n.id });
  }
  const componentFolders = new Set(components.map((c) => c.folder));
  for (const f of remote?.folders ?? []) {
    if (componentFolders.has(f)) continue;
    add({ kind: 'folder', key: `folder:${f}`, label: basename(f), detail: f, path: f });
  }
  for (const f of remote?.files ?? []) {
    add({ kind: 'file', key: `file:${f}`, label: basename(f), detail: f, path: f });
  }
  for (const s of remote?.symbols ?? []) {
    const at = `${s.file}:${s.line}`;
    add({ kind: 'symbol', key: `symbol:${at}:${s.name}`, label: s.name, detail: at, path: s.file, line: s.line }, `symbol:${at}:${s.name}`);
  }
  return ORDER.flatMap((kind) => {
    const results = groups.get(kind);
    return results?.length ? [{ kind, label: KIND_LABEL[kind], results }] : [];
  });
}

/** The groups' results in display order (keyboard index). */
export function flatResults(groups: readonly SearchGroup[]): SearchResult[] {
  return groups.flatMap((g) => g.results);
}

function basename(path: string): string {
  return path.slice(path.lastIndexOf('/') + 1);
}

function dirname(path: string): string {
  const i = path.lastIndexOf('/');
  return i < 0 ? '.' : path.slice(0, i);
}

/** Breadcrumb entry; the same shape as the chart trail. */
export interface SearchCrumb {
  path: string;
  label: string;
  kind: 'folder' | 'file';
  view?: 'own';
}

/** Where a result goes: the trail below the root, then the node to select (by id or folder). */
export type SearchTarget =
  | { kind: 'select'; id: string }
  | { kind: 'level'; crumbs: SearchCrumb[]; select: { id?: string; folder?: string } | null }
  | { kind: 'open'; path: string; line: number };

/** Components from the top down to `folder`'s own component, not the repo root `.`. */
function componentChain(components: readonly FlowNode[], folder: string): SearchCrumb[] {
  return components
    .filter((c) => c.folder !== '.' && within(folder, c.folder))
    .sort((a, b) => a.folder.length - b.folder.length)
    .map((c) => ({ path: c.folder, label: c.title, kind: 'folder' as const }));
}

/** Plain folder crumbs for the folders strictly below `from` down to `to` (inclusive). */
function folderCrumbs(from: string, to: string): SearchCrumb[] {
  if (to === '.' || to === from) return [];
  const segments = to.split('/');
  const start = from === '.' || from === '' ? 0 : from.split('/').length;
  return segments.slice(start).map((segment, i) => ({
    path: segments.slice(0, start + i + 1).join('/'),
    label: segment,
    kind: 'folder' as const,
  }));
}

/**
 * The chart level that shows `path` (a file or a folder that is not a component) as a
 * node. Components mode: the owner component's level, its own-files view when it has
 * child components (folders that hold components are skipped, as the own-files view
 * descends into them), then plain folders down to the parent. Other modes: plain folders.
 */
function pathLevel(components: readonly FlowNode[], path: string): SearchCrumb[] {
  const parent = dirname(path);
  const owner = ownerComponent(components, path);
  if (!owner) return folderCrumbs('', parent);
  const crumbs = componentChain(components, owner.folder);
  const ownHasChildren = childComponents(components, owner.folder).length > 0;
  if (ownHasChildren) {
    crumbs.push({ path: owner.folder, label: 'own files', kind: 'folder', view: 'own' });
  }
  for (const crumb of folderCrumbs(owner.folder, parent)) {
    // Shown inside the own-files view, not as a level of their own.
    if (ownHasChildren && components.some((c) => c.folder !== crumb.path && within(c.folder, crumb.path))) continue;
    crumbs.push(crumb);
  }
  return crumbs;
}

/** What choosing `result` does on the chart. */
export function searchTarget(result: SearchResult, components: readonly FlowNode[], mode: GraphMode): SearchTarget {
  if (result.kind === 'level' && result.id) return { kind: 'select', id: result.id };
  if (result.kind === 'symbol') return { kind: 'open', path: result.path, line: result.line ?? 1 };
  const comps = mode === 'components' ? components : [];
  if (result.kind === 'component' && result.id) {
    // The level that lists the component: its nearest outer component, or the root.
    const outer = componentChain(comps, result.path).filter((c) => c.path !== result.path);
    return { kind: 'level', crumbs: outer, select: { id: result.id } };
  }
  // A plain folder that holds components shows them on its own level; nothing to select.
  if (result.kind === 'folder' && comps.some((c) => c.folder !== result.path && within(c.folder, result.path))) {
    const owner = ownerComponent(comps, dirname(result.path));
    const base = owner ? componentChain(comps, owner.folder) : [];
    return { kind: 'level', crumbs: [...base, ...folderCrumbs(owner?.folder ?? '', result.path)], select: null };
  }
  return { kind: 'level', crumbs: pathLevel(comps, result.path), select: { folder: result.path } };
}
