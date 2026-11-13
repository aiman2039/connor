import { useRef, useState, type Dispatch, type MutableRefObject, type SetStateAction } from 'react';
import { api } from '../api/api.js';
import type { CheckSnapshot, FlowEdge, FlowNode, GraphMode, HarnessConfig, StatementProposal } from '../api/types.js';
import { refreshSummary, type Proposal } from '../chart/chartView.js';
import { CHART_PAGE } from '../chart/density.js';
import { type NodeUi, freshUi, syncedUi } from '../chart/nodeUi.js';
import { META_FILE } from '../files/componentFiles.js';
import type { Toast, ToastLevel } from '../ui/toasts.js';
import type { useLayoutState } from './useChartLayout.js';
import type { useNavigation } from './useNavigation.js';

/** The loaded graph: root cards and edges, card review state, and where it came from. */
export function useGraphData() {
  const [rootNodes, setRootNodes] = useState<FlowNode[]>([]);
  const [rootEdges, setRootEdges] = useState<FlowEdge[]>([]);
  /** Components mode: declared `uses` edges (intent), drawn on drilled levels. */
  const rootDeclared = useRef<FlowEdge[]>([]);
  // Read by the drill-down loader, which must not re-create on every graph load.
  const rootGraph = useRef<{ nodes: FlowNode[]; edges: FlowEdge[] }>({ nodes: [], edges: [] });
  rootGraph.current = { nodes: rootNodes, edges: rootEdges };
  const graphModeRef = useRef<GraphMode>('components');
  const [graphMode, setGraphMode] = useState<GraphMode>('components');
  const [ui, setUi] = useState<Record<string, NodeUi>>({});
  const [source, setSource] = useState('repo-static');
  /** Commit the loaded graph was built from; evidence is pinned to it. */
  const [graphCommit, setGraphCommit] = useState('');
  const patchUi = (id: string, patch: Partial<NodeUi>) =>
    setUi((prev) => ({ ...prev, [id]: { ...(prev[id] ?? freshUi()), ...patch } }));
  return { rootNodes, setRootNodes, rootEdges, setRootEdges, rootDeclared, rootGraph, graphModeRef, graphMode, setGraphMode, ui, setUi, patchUi, source, setSource, graphCommit, setGraphCommit };
}

interface ActionDeps {
  graph: ReturnType<typeof useGraphData>;
  nav: ReturnType<typeof useNavigation>;
  layout: ReturnType<typeof useLayoutState>;
  /** The level's nodes, and the selected card with its review state. */
  nodes: FlowNode[];
  selected: FlowNode | null;
  selectedUi: NodeUi;
  goal: string;
  config: HarnessConfig;
  activeScopeFolder: string;
  staleCount: number;
  clearTrace: () => void;
  setGraphSnapshot: (snapshot: CheckSnapshot | null) => void;
  setBusy: (label: string) => void;
  setToasts: Dispatch<SetStateAction<Toast[]>>;
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
  refreshUsage: () => Promise<void>;
  /** Statements a revise or refresh proposed, shown for approval before they are written. */
  addStatements: (added: StatementProposal[] | null | undefined) => void;
}

/** Loading and changing the graph: views, rescan, model expand and revise, proposals,
 *  stale descriptions, approvals and the archify export. */
export function useGraphActions(d: ActionDeps) {
  const { graph, nav, layout, goal, config, setBusy, notify, notifyError } = d;
  const { rootGraph, graphModeRef, setRootNodes, setRootEdges, setUi, setSource } = graph;
  const { trail, goToTrailIndex, levelCache } = nav;

  /** Loads a view. `reload`: read the same view again (the repo changed), keeping the place
   *  and the selection. */
  async function loadGraphMode(mode: GraphMode, { reload = false }: { reload?: boolean } = {}) {
    // Already on this view: nothing to change (and no jump back to the top level).
    if (!reload && mode === graphModeRef.current && rootGraph.current.nodes.length > 0) return;
    const place = trail;
    const stay = place.length > 1;
    graphModeRef.current = mode;
    try {
      const [g, saved] = await Promise.all([api.graph(mode), api.layout(mode)]);
      if (graphModeRef.current !== mode) return;
      // Applied with the new graph, so the old nodes are never laid out under the new view.
      graph.setGraphMode(mode);
      nav.setChartLimit(CHART_PAGE);
      nav.setRevealedIds(new Set());
      d.clearTrace();
      if (!stay) nav.setLevel({ path: '', kind: 'root', nodes: [], edges: [] });
      levelCache.current = {};
      layout.draggedRef.current = new Map();
      layout.setSavedPositions(new Map(Object.entries(saved.positions)));
      rootGraph.current = { nodes: g.nodes, edges: g.edges };
      d.setGraphSnapshot(g.snapshot ?? null);
      setRootNodes(g.nodes);
      setRootEdges(g.edges);
      graph.rootDeclared.current = g.declared ?? [];
      setUi((prev) => ({
        ...prev,
        ...Object.fromEntries(g.nodes.map((n) => [n.id, syncedUi(prev[n.id], n)])),
      }));
      if (stay) void goToTrailIndex(place, place.length - 1);
      else if (!reload) nav.setSelectedId(g.nodes.find((n) => n.entry)?.id ?? g.nodes[0]?.id ?? null);
      setSource(`${g.source} · ${g.mode} · ${g.commit.slice(0, 8)}`);
      graph.setGraphCommit(g.commit);
      if (g.warning) notify(g.warning, 'warn');
    } catch (e) {
      notifyError(e);
    }
  }

  async function exportArchify() {
    try {
      const data = await api.exportArchify(graph.graphMode);
      const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = `connor-${graph.graphMode}.archify.json`;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      notifyError(e);
    }
  }

  async function generateGraph() {
    setBusy('Scanning repository & generating scoped brief…');
    d.setToasts((prev) => prev.filter((t) => t.level !== 'error'));
    try {
      const res = await api.generate(goal, d.activeScopeFolder, config);
      levelCache.current = {};
      rootGraph.current = { nodes: res.nodes, edges: res.edges };
      setRootNodes(res.nodes);
      setRootEdges(res.edges);
      setUi((prev) => ({
        ...prev,
        ...Object.fromEntries(res.nodes.map((n) => [n.id, syncedUi(prev[n.id], n)])),
      }));
      setSource(res.source);
      if (res.warning) notify(res.warning, 'warn');
      // Stay where the user is; the current level is read again from the new graph.
      if (trail.length > 1) void goToTrailIndex(trail, trail.length - 1);
      await d.refreshUsage();
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function expandNode(node: FlowNode) {
    if ((graph.ui[node.id]?.status ?? 'draft') === 'locked') return;
    setBusy(`Expanding "${node.title}"…`);
    try {
      const res = await api.expand(goal, config, node);
      const fresh = res.nodes.filter((c) => !d.nodes.some((n) => n.slug === c.slug));
      const placed = fresh.map((c, i) => ({ ...c, x: node.x - 140 + i * 280, y: node.y + 190 }));
      setRootNodes((prev) => [...prev, ...placed]);
      setRootEdges((prev) => [
        ...prev,
        ...placed.map((c) => ({ from: node.id, to: c.id, kind: 'contains' })),
      ]);
      setUi((prev) => ({ ...prev, ...Object.fromEntries(placed.map((c) => [c.id, freshUi()])) }));
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function reviseNode() {
    const selected = d.selected;
    if (!selected) return;
    if (!d.selectedUi.comments.length) {
      notify(
        `Add a comment on this node first — revision updates only this node and its ${META_FILE}.`,
        'warn',
      );
      return;
    }
    setBusy(`Revising "${selected.title}" & saving ${META_FILE}…`);
    try {
      const res = await api.revise(goal, config, selected, d.selectedUi.comments);
      const patchNode = (n: FlowNode) =>
        n.id === selected.id ? { ...n, ...res.node, hasConnorFile: true } : n;
      setRootNodes((prev) => prev.map(patchNode));
      nav.setLevel((prev) => ({ ...prev, nodes: prev.nodes.map(patchNode) }));
      graph.patchUi(selected.id, { status: 'draft' });
      d.addStatements(res.statements ? [res.statements] : []);
      setSource(res.source);
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  /** Runs a model or approval action on the components view, then reads the graph again. */
  async function graphAction(run: () => Promise<string | null>, label?: string) {
    if (label) setBusy(label);
    try {
      const text = await run();
      if (text) notify(text);
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    } finally {
      if (label) setBusy('');
    }
  }

  async function proposeLinks(node: FlowNode) {
    await graphAction(async () => {
      const r = await api.proposeEdges(node.folder);
      return (
        `${r.added} new proposal(s) from ${node.folder}` +
        (r.rejected.length ? `; ${r.rejected.length} rejected by the validator` : '') +
        (r.added ? ' — review the dashed amber edges' : '')
      );
    }, `Asking the model for hidden links from ${node.folder}…`);
  }

  /** Asks the model to rewrite the descriptions of `folders` (default: every stale one). */
  async function refreshDescriptions(folders?: string[]) {
    setBusy(folders ? `Refreshing ${folders.join(', ')} with the model…` : `Refreshing ${d.staleCount} stale description(s)…`);
    try {
      const result = await api.refreshStale(folders, config.model);
      d.addStatements(result.statements);
      const summary = refreshSummary(result);
      notify(summary.text, summary.level);
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  /** The owner's approval of `node`: stores the current code facts and sets `approved`. */
  async function markFactsReviewed(node: FlowNode) {
    await graphAction(async () => {
      const result = await api.approveFacts(node.folder);
      return `Approved ${node.folder}${result.changes ? ` (changed since the last approval: ${result.changes})` : ''}`;
    });
  }

  async function decideProposal(p: Proposal, approve: boolean) {
    await graphAction(async () => {
      await api.decideInferred(p.fromFolder, p.toFolder, p.evidence, approve);
      return `${approve ? 'Approved' : 'Rejected'} ${p.fromFolder} → ${p.toFolder}`;
    });
  }

  return { loadGraphMode, exportArchify, generateGraph, expandNode, reviseNode, proposeLinks, refreshDescriptions, markFactsReviewed, decideProposal };
}
