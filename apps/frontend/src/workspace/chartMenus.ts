import type { FlowEdge, FlowNode, GraphMode } from '../api/types.js';
import type { OverlayEdge } from '../chart/claims.js';
import { commonFolder, edgeDetails, shortestPath, staleHint, visibleOwner } from '../chart/chartView.js';
import { canDrill } from '../chart/componentLevel.js';
import type { ShowAction } from '../claims/panel.js';
import { META_FILE, SPEC_FILE, componentFile } from '../files/componentFiles.js';
import { LENSES, type Lens } from '../lens/lens.js';
import { cardDrafts, draftItems, overlayDrafts, specListed, type SpecDraft } from '../specedit/specEdit.js';
import type { MenuItem } from '../ui/ContextMenu.js';

/** What the chart's right-click menus read and do. */
export interface MenuContext {
  graphMode: GraphMode;
  nodes: FlowNode[];
  edges: FlowEdge[];
  visibleEdges: FlowEdge[];
  visibleFolders: string[];
  layerOrder: string[];
  intents: Parameters<typeof specListed>[0];
  overlayEdges: readonly OverlayEdge[];
  folderById: Map<string, string>;
  setSpecDraft: (draft: SpecDraft) => void;
  openCard: (node: FlowNode) => void;
  openFileAt: (path: string, line: number) => void;
  /** "Agent here": a new thread scoped to the node. */
  agentHere: (node: FlowNode) => void;
  /** "Agent on common folder": a new thread scoped to `folder`. */
  agentAt: (folder: string) => void;
  askAgent: (ids: string[], extra?: { from: string; to: string }[]) => void;
  /** "Context for this component" (#728): what a thread on the node's scope gets, before Start. */
  contextFor: (node: FlowNode) => void;
  traceable: (node: FlowNode) => boolean;
  traceFrom: (node: FlowNode) => void;
  routeFrom: (node: FlowNode) => void;
  showRoute: (path: string[] | null) => void;
  focus: (node: FlowNode) => void;
  showEvidence: (node: FlowNode) => void;
  copyText: (text: string) => void;
  proposeLinks: (node: FlowNode) => void;
  refreshDescriptions: (folders?: string[]) => void;
  approve: (node: FlowNode) => void;
  hide: (ids: string[]) => void;
  clearSelection: () => void;
  selectEdge: (from: string, to: string) => void;
  /** The Plan lens with an open thread: add a card to the plan, or remove it. */
  plan?: PlanMenu | null;
}

/** "Add to plan" / "Remove from plan" on a card while the Plan lens shows. */
export interface PlanMenu {
  /** The picked step (1-based); `null` = a new step. */
  step: number | null;
  /** True when the plan names the folder or a path under it. */
  has: (folder: string) => boolean;
  add: (folder: string) => void;
  remove: (folder: string) => void;
}

/** The plan items of a card's menu; none outside the Plan lens. */
export function planItems(folder: string, plan: PlanMenu | null | undefined): MenuItem[] {
  if (!plan) return [];
  return [
    {
      label: plan.step === null ? 'Add to plan (new step)' : `Add to plan step ${plan.step}`,
      hint: plan.step === null ? 'Pick a step on the plan board to add to it instead' : undefined,
      onSelect: () => plan.add(folder),
    },
    { label: 'Remove from plan', disabled: !plan.has(folder), onSelect: () => plan.remove(folder) },
    { separator: true },
  ];
}

export function nodeMenu(node: FlowNode, c: MenuContext): MenuItem[] {
  const isFolder = node.kind === 'folder';
  const isFile = node.kind === 'file';
  const components = c.graphMode === 'components';
  const connorFile = (name: string) => componentFile(node.folder, name);
  return [
    ...planItems(node.folder, c.plan),
    { label: isFile ? 'Open file' : 'Drill in', disabled: !canDrill(node), onSelect: () => c.openCard(node) },
    { label: 'Agent here', onSelect: () => c.agentHere(node) },
    { label: 'Agent with this node…', onSelect: () => c.askAgent([node.id]) },
    { label: 'Context for this component', hint: 'System prompt, rules and scope pack', onSelect: () => c.contextFor(node) },
    { separator: true },
    { label: 'Trace from here', disabled: c.graphMode === 'files' || !c.traceable(node), onSelect: () => c.traceFrom(node) },
    { label: 'Route to…', hint: 'Then click the target node', onSelect: () => c.routeFrom(node) },
    { label: 'Focus (up / downstream)', onSelect: () => c.focus(node) },
    { label: 'Show evidence', disabled: !isFolder, onSelect: () => c.showEvidence(node) },
    { separator: true },
    { label: `Open ${META_FILE}`, disabled: !isFolder || !node.hasConnorFile, onSelect: () => c.openFileAt(connorFile(META_FILE), 1) },
    { label: `Open ${SPEC_FILE}`, disabled: !isFolder || !node.hasConnorFile, onSelect: () => c.openFileAt(connorFile(SPEC_FILE), 1) },
    // Rule edits: each opens a reviewed diff of the card's `.connor.md`.
    ...draftItems(components && node.hasConnorFile ? cardDrafts(node.folder, c.visibleFolders, c.layerOrder, specListed(c.intents, node.folder)) : [], c.setSpecDraft),
    { label: 'Copy path', onSelect: () => c.copyText(node.folder) },
    {
      label: 'Propose hidden links (model)',
      hint: 'Ask the model for links the code index cannot see; you review each one',
      disabled: !isFolder || !components,
      onSelect: () => c.proposeLinks(node),
    },
    {
      label: 'Refresh description (model)',
      hint: staleHint(node) ?? 'Rewrite the description from the current code; saved as draft',
      disabled: !isFolder || !components,
      onSelect: () => c.refreshDescriptions([node.folder]),
    },
    {
      label: 'Approve',
      hint: 'The description matches the code: store the current code facts and set status approved (as `connor approve`)',
      disabled: !isFolder || !components,
      onSelect: () => c.approve(node),
    },
    { separator: true },
    { label: 'Hide', onSelect: () => c.hide([node.id]) },
  ];
}

export function selectionMenu(ids: string[], c: MenuContext): MenuItem[] {
  const picked = c.nodes.filter((n) => ids.includes(n.id));
  const folders = picked.map((n) => n.folder);
  const dependencyEdges = c.visibleEdges.filter((e) => e.kind !== 'contains');
  return [
    { label: 'Agent with this selection…', onSelect: () => c.askAgent(ids) },
    {
      label: 'Route between the two',
      disabled: picked.length !== 2,
      onSelect: () => {
        const [a, b] = picked;
        c.showRoute(shortestPath(dependencyEdges, a!.id, b!.id) ?? shortestPath(dependencyEdges, b!.id, a!.id));
      },
    },
    { label: `Agent on common folder (${commonFolder(folders)})`, onSelect: () => c.agentAt(commonFolder(folders)) },
    { label: 'Copy paths', onSelect: () => c.copyText(folders.join('\n')) },
    { separator: true },
    {
      label: `Hide ${picked.length} nodes`,
      onSelect: () => {
        c.hide(ids);
        c.clearSelection();
      },
    },
  ];
}

export function edgeMenu(from: string, to: string, c: MenuContext): MenuItem[] {
  const evidence = edgeDetails(c.edges, from, to).evidence;
  return [
    { label: 'Agent with this edge…', onSelect: () => c.askAgent([from, to], [{ from, to }]) },
    { label: 'Show edge details', onSelect: () => c.selectEdge(from, to) },
    {
      label: evidence[0] ? `Open ${evidence[0].file}${evidence[0].line !== null ? `:${evidence[0].line}` : ''}` : 'Open source line',
      disabled: !evidence[0],
      onSelect: () => c.openFileAt(evidence[0]!.file, evidence[0]!.line ?? 1),
    },
    ...draftItems(overlayDrafts(c.overlayEdges, c.folderById.get(from), c.folderById.get(to)), c.setSpecDraft),
  ];
}

/** What the canvas menu reads and does. */
export interface CanvasMenuContext {
  graphMode: GraphMode;
  lens: Lens;
  heatOn: boolean;
  compareOn: boolean;
  compareBase: string;
  staleCount: number;
  hiddenCount: number;
  arrange: () => void;
  resetPositions: () => void;
  fitView: () => void;
  setLens: (lens: Lens) => void;
  toggleHeat: () => void;
  toggleMatrix: () => void;
  toggleCompare: () => void;
  refreshStale: () => void;
  exportArchify: () => void;
  showHidden: () => void;
}

export function canvasMenu(c: CanvasMenuContext): MenuItem[] {
  const off = c.graphMode !== 'components';
  return [
    { label: 'Arrange', onSelect: c.arrange },
    { label: 'Reset positions', hint: 'Forget moved nodes and lay out fresh', onSelect: c.resetPositions },
    { label: 'Fit view', onSelect: c.fitView },
    { separator: true },
    ...LENSES.map((l, i) => ({ label: `Lens: ${l.label}`, hint: `${i + 1}`, disabled: off || l.id === c.lens, onSelect: () => c.setLens(l.id) })),
    { label: `${c.heatOn ? 'Hide' : 'Show'} change heat`, disabled: off, onSelect: c.toggleHeat },
    { label: 'Dependency matrix', disabled: off, onSelect: c.toggleMatrix },
    { label: `${c.compareOn ? 'Hide' : 'Show'} compare with ${c.compareBase}`, disabled: off, onSelect: c.toggleCompare },
    { label: `Refresh stale (${c.staleCount})`, disabled: c.staleCount === 0, onSelect: c.refreshStale },
    { separator: true },
    { label: 'Export for archify (JSON)', hint: 'Graph as archify JSON for the archify diagram tool', onSelect: c.exportArchify },
    { label: `Show ${c.hiddenCount} hidden node(s)`, disabled: c.hiddenCount === 0, onSelect: c.showHidden },
  ];
}

/** What a claim's `Select` / `Show` changes on the chart. */
export interface ClaimActionContext {
  visibleNodes: FlowNode[];
  rootFolders: string[];
  /** Brings these cards into view. */
  center: (ids: string[]) => void;
  /** Selects an edge and keeps the Claims tab open. */
  selectEdge: (from: string, to: string) => void;
  /** Selects one card (or none) without changing the tab. */
  focusCard: (id: string | null) => void;
  showFlow: (flow: string) => void;
  clearRole: () => void;
  unhide: () => void;
  showBoundaries: () => void;
  openOnChart: (folder: string) => void;
}

/** A claim's `Select` / `Show` in the Claims tab; the tab stays open. */
export function runClaimAction(action: ShowAction, c: ClaimActionContext) {
  const idOf = (folder: string) => c.visibleNodes.find((n) => n.folder === folder)?.id;
  const center = (ids: (string | undefined)[]) => c.center(ids.filter((id) => id !== undefined));
  if (action.kind === 'edge') {
    const [from, to] = [idOf(action.from), idOf(action.to)];
    if (!from || !to) return;
    c.selectEdge(from, to);
    center([from, to]);
  } else if (action.kind === 'card') {
    c.focusCard(idOf(action.folder) ?? null);
    center([idOf(action.folder)]);
  } else if (action.kind === 'flow') c.showFlow(action.flow);
  else if (action.kind === 'clear-role') c.clearRole();
  else if (action.kind === 'unhide') c.unhide();
  else {
    if (action.kind === 'boundary') c.showBoundaries();
    c.openOnChart(visibleOwner(action.folder, c.rootFolders) ?? action.folder);
  }
}
