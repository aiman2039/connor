import { useCallback, useRef, useState, type MutableRefObject } from 'react';
import { api } from '../api/api.js';
import type { ExploredLevel, FlowEdge, FlowNode, GraphMode } from '../api/types.js';
import { CHART_PAGE } from '../chart/density.js';
import { EXTERNAL_KIND, OWN_FILES_KIND, canDrill, childComponents, componentLevel, edgesWithin, expandParts, ownerComponent, splitOwnEntries } from '../chart/componentLevel.js';
import type { ToastLevel } from '../ui/toasts.js';
import { ROOT_TRAIL, pathCrumbs, type LevelState, type TrailEntry } from './trail.js';

interface NavDeps {
  graphModeRef: MutableRefObject<GraphMode>;
  /** The loaded root graph; read by the loader, which must not re-create on every load. */
  rootGraph: MutableRefObject<{ nodes: FlowNode[]; edges: FlowEdge[] }>;
  /** Components mode: declared `uses` edges (intent), drawn on drilled levels. */
  rootDeclared: MutableRefObject<FlowEdge[]>;
  setBusy: (label: string) => void;
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
  /** Shows the Inspector tab in the right dock. */
  showInspector: () => void;
}

/** The drill-down: the breadcrumb, the level on screen, and what is selected on it. */
export function useNavigation({ graphModeRef, rootGraph, rootDeclared, setBusy, notify, notifyError, showInspector }: NavDeps) {
  const [level, setLevel] = useState<LevelState>({ path: '', kind: 'root', nodes: [], edges: [] });
  const [trail, setTrail] = useState<TrailEntry[]>([ROOT_TRAIL]);
  const levelCache = useRef<Record<string, ExploredLevel>>({});
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [treeSelected, setTreeSelected] = useState<FlowNode | null>(null);
  /** Nodes in the box / Cmd-click selection (the primary one is `selectedId`). */
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  /** Edge shown in the Inspector: source and target node ids. */
  const [selectedEdge, setSelectedEdge] = useState<{ from: string; to: string } | null>(null);
  const [chartLimit, setChartLimit] = useState(CHART_PAGE);
  const [revealedIds, setRevealedIds] = useState<Set<string>>(new Set());
  /** Line the center editor should reveal (evidence links). */
  const [revealLine, setRevealLine] = useState<number | null>(null);

  /** Loads one drill-down level, or the component root when `index` is 0. */
  const goToTrailIndex = useCallback(
    async (nextTrail: TrailEntry[], index: number) => {
      const entry = nextTrail[index];
      if (!entry) return;
      setTrail(nextTrail.slice(0, index + 1));
      setTreeSelected((prev) => (prev?.folder === entry.path ? prev : null));
      setSelectedId(null);
      setSelectedIds(new Set());
      setSelectedEdge(null);
      setChartLimit(CHART_PAGE);
      setRevealedIds(new Set());
      if (entry.kind === 'root') {
        setLevel({ path: '', kind: 'root', nodes: [], edges: [] });
        return;
      }
      const key = `${graphModeRef.current}:${entry.view ?? ''}:${entry.path}`;
      const cached = levelCache.current[key];
      if (cached) {
        setLevel({ path: cached.path, kind: cached.kind, nodes: cached.nodes, edges: cached.edges });
        return;
      }
      setBusy(`Reading ${entry.path}…`);
      try {
        const res = await loadLevel(entry);
        levelCache.current[key] = res;
        setLevel({ path: res.path, kind: res.kind, nodes: res.nodes, edges: res.edges });
        if (res.truncated) notify(`Level '${res.path}' was truncated to keep the canvas readable.`, 'warn');
      } catch (e) {
        notifyError(e);
      } finally {
        setBusy('');
      }
    },
    [],
  );

  /** One drill level. Components mode: a folder that holds components shows those
   *  components and the edges between them (from the root graph); its other files are one
   *  own-files node. Everything else is the plain explorer level. */
  async function loadLevel(entry: TrailEntry): Promise<ExploredLevel> {
    if (graphModeRef.current === 'functions' && entry.kind === 'folder') {
      const inside = rootGraph.current.nodes.filter((n) => n.folder === entry.path || n.folder.startsWith(`${entry.path}/`));
      const ids = new Set(inside.map((n) => n.id));
      const links = rootGraph.current.edges.filter((e) => ids.has(e.from) && ids.has(e.to));
      return { path: entry.path, kind: 'folder', nodes: inside, edges: links, truncated: false };
    }
    const components = graphModeRef.current === 'components' ? rootGraph.current.nodes : [];
    const children = entry.kind === 'folder' ? childComponents(components, entry.path) : [];
    if (children.length === 0) {
      const first = await api.explore(entry.path);
      // Inside a component: its folders and files are its parts, with their import links.
      const inside = entry.kind === 'folder' && ownerComponent(components, entry.path) !== null;
      return inside ? expandParts(first, (folder) => api.explore(folder)) : first;
    }
    // Files and plain folders outside the child components, one explorer call per folder.
    const childFolders = children.map((c) => c.folder);
    const own: FlowNode[] = [];
    const explored: ExploredLevel[] = [];
    let queue = [entry.path];
    for (let depth = 0; queue.length > 0 && depth < 6; depth++) {
      const levels = await Promise.all(queue.map((p) => api.explore(p)));
      explored.push(...levels);
      queue = [];
      for (const lvl of levels) {
        const split = splitOwnEntries(lvl, childFolders);
        own.push(...split.own);
        queue.push(...split.descend);
      }
    }
    const truncated = explored.some((l) => l.truncated);
    if (entry.view === 'own') {
      return { path: entry.path, kind: 'folder', nodes: own, edges: edgesWithin(explored, own), truncated };
    }
    const built = componentLevel({
      path: entry.path,
      components,
      edges: rootGraph.current.edges,
      declared: rootDeclared.current,
      ownEntries: own,
    });
    return { path: entry.path, kind: 'folder', nodes: built?.nodes ?? [], edges: built?.edges ?? [], truncated };
  }

  const drillIntoNode = useCallback(
    (node: FlowNode) => {
      if (!canDrill(node)) return;
      setTreeSelected(null);
      if (node.kind === EXTERNAL_KIND) {
        // A stub for an outside component: go to that component's own level.
        const nextTrail = [ROOT_TRAIL, ...pathCrumbs(node.folder, () => 'folder')];
        void goToTrailIndex(nextTrail, nextTrail.length - 1);
        return;
      }
      const entry: TrailEntry = {
        path: node.folder,
        label: node.kind === OWN_FILES_KIND ? 'own files' : node.title,
        kind: node.kind === 'file' ? 'file' : 'folder',
        ...(node.kind === OWN_FILES_KIND ? { view: 'own' as const } : {}),
      };
      const nextTrail = [...trail, entry];
      void goToTrailIndex(nextTrail, nextTrail.length - 1);
    },
    [trail, goToTrailIndex],
  );

  /** Sidebar tree entry: rebuilds the breadcrumb from the path, then loads that level. */
  const openFromTree = useCallback(
    (node: FlowNode) => {
      const crumbs = pathCrumbs(node.folder, (isLeaf) => (isLeaf && node.kind === 'file' ? 'file' : 'folder'));
      setTreeSelected(node);
      setSelectedId(null);
      showInspector();
      const nextTrail = [ROOT_TRAIL, ...crumbs];
      void goToTrailIndex(nextTrail, nextTrail.length - 1);
    },
    [goToTrailIndex],
  );

  /** Opens `path` in the center editor and reveals `line`. */
  const openFileAt = useCallback(
    (path: string, line: number) => {
      const nextTrail = [ROOT_TRAIL, ...pathCrumbs(path, (isLeaf) => (isLeaf ? 'file' : 'folder'))];
      setRevealLine(null);
      void goToTrailIndex(nextTrail, nextTrail.length - 1).then(() => setRevealLine(line));
    },
    [goToTrailIndex],
  );

  /** A plain click on a card: select it and show the Inspector. */
  const selectNode = (id: string) => {
    setTreeSelected(null);
    setSelectedEdge(null);
    setSelectedId(id);
    showInspector();
  };
  /** A search pick: select only that card and show the Inspector. */
  const revealSelect = (id: string) => {
    setSelectedEdge(null);
    setSelectedIds(new Set());
    setTreeSelected(null);
    setSelectedId(id);
    showInspector();
  };
  /** Shows one edge in the inspector; clears node and tree selection so the inspector shows it. */
  const selectEdge = (from: string, to: string) => {
    setSelectedId(null);
    setSelectedIds(new Set());
    setTreeSelected(null);
    setSelectedEdge({ from, to });
    showInspector();
  };
  /** "Focus" from a card's menu, or a claim's card: select it, keep the tab. */
  const focusNode = (id: string | null) => {
    setSelectedEdge(null);
    setSelectedId(id);
  };
  /** "Show evidence" from a card's menu: select it and show the Inspector. */
  const showEvidence = (id: string) => {
    focusNode(id);
    showInspector();
  };
  /** A click on the empty canvas. */
  const clearSelection = () => {
    setSelectedId(null);
    setSelectedIds(new Set());
    setSelectedEdge(null);
  };

  return {
    selectNode,
    revealSelect,
    selectEdge,
    clearSelection,
    focusNode,
    showEvidence,
    level,
    setLevel,
    trail,
    levelCache,
    selectedId,
    setSelectedId,
    treeSelected,
    setTreeSelected,
    selectedIds,
    setSelectedIds,
    selectedEdge,
    setSelectedEdge,
    chartLimit,
    setChartLimit,
    revealedIds,
    setRevealedIds,
    revealLine,
    goToTrailIndex,
    drillIntoNode,
    openFromTree,
    openFileAt,
  };
}
