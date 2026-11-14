import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AgentPanel, type AgentScopeRequest } from './agent/AgentPanel.js';
import { CommandPalette } from './commands/CommandMenu.js';
import { ChartSearch, useSearchReveal } from './chart/ChartSearch.js';
import { levelMatches, searchTarget, type SearchResult } from './chart/searchRank.js';

/** CodeMirror is large; load the editor only when a file opens. */
const FileEditor = lazy(() => import('./files/FileEditor.js'));
import { byAttention, scopeForNode, statusPrefix, type AgentCenterKind, type AgentCenterRequest } from './agent/agentView.js';
import { ContextMenu, type MenuItem } from './ui/ContextMenu.js';
import { commonFolder, selectionContext, flowKey, rolesOf, staleFolders } from './chart/chartView.js';
import { hasLayers, layerModel } from './layers/layers.js';
import { droppedLayer, pinSuffix } from './schematic/schematic.js';
import { boundaryCount } from './chart/claims.js';
import { ChartLegend } from './lens/ChartLegend.js';
import { MarkLegend } from './lens/MarkLegend.js';
import { laneBoxes } from './layers/lanes.js';
import { laneRfNode } from './layers/LaneNode.js';
import { ChartToolbar, ShowFilters, type FilterProps } from './lens/ChartToolbar.js';
import { layerLens, lensLegend, needsCheck, type Lens } from './lens/lens.js';
import { useLens } from './lens/useLens.js';
import { FixThreadContext, useFixThreads } from './fixthread/FixButtons.js';
import { SpecEditContext, SpecEditDialog } from './specedit/SpecEditDialog.js';
import { layerDraft, type SpecDraft } from './specedit/specEdit.js';
import { FlowPlayback } from './flowplay/FlowPlayback.js';
import { PlanBoard } from './agent/panel/PlanBoard.js';
import { PlanCanvas, PlanModeSwitch } from './agent/panel/PlanCanvas.js';
import { PlanPreviewDialog } from './agent/panel/PlanPreviewDialog.js';
import { planOffLevel, planSummary } from './threadmap/planMap.js';
import { toggleStepFolder } from './agent/panel/planEdit.js';
import { threadSummary } from './threadmap/threadMap.js';
import { type Node, type ReactFlowInstance } from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import { defaultConfig, type EdgeMark, type FlowNode, type HarnessConfig, type PlanProposal } from './api/types.js';
import { addFolder, planNames, removeFolder } from './agent/panel/planEdit.js';
import { api } from './api/api.js';
import { componentHues } from './ui/hue.js';
import { untrustedNotice } from './workspace/setupSteps.js';
import { taskGroup } from './workspace/taskGroups.js';
import { StartPage, startAreas } from './workspace/StartPage.js';
import { useUiMode } from './ui/uiMode.js';
import { Icon } from './ui/Icon.js';
import { readStored, writeStored } from './ui/safeStorage.js';
import { ToastStack } from './ui/ToastStack.js';
import { useToasts } from './ui/useToasts.js';
import { usePanels } from './ui/usePanels.js';
import { FileTree } from './files/FileTree.js';
import { clearOverviewPins, columnsFor, gridCard } from './chart/overviewLayout.js';
import { cycleHullNodes } from './chart/FrameNode.js';
import { UsagePage } from './providers/UsagePage.js';
import { ProvidersTab } from './providers/ProvidersTab.js';
import { InspectorTab, openLabel } from './InspectorTab.js';
import { ScopedQueue } from './ScopedQueue.js';
import { MachineList } from './machines/MachineList.js';
import { findMachine, machineViewKey } from './machines/machineView.js';
import { MachineDiagram } from './machines/MachineDiagram.js';
import { SettingsTab } from './SettingsTab.js';
import { displayScope } from './chart/chartView.js';
import { CHART_MAX, CHART_PAGE, edgeTypeFor, hubFanIn, offscreenCards, sharedCards, sharedFanIn, withoutHubFanIn, type OutsidePref, type View } from './chart/density.js';
import { ClaimsPanel } from './claims/ClaimsPanel.js';
import { ClaimsFooter } from './claims/CountLinks.js';
import { coverageText } from './claims/coverage.js';
import { useEvidenceRun } from './claims/useEvidenceRun.js';
import { NO_FILTER, type ClaimsFilter, type ShowAction } from './claims/panel.js';
import { useClaimsFilter } from './claims/useClaimsFilter.js';
import { PendingStatements, StatementApproval, useProposedStatements } from './claims/StatementApproval.js';
import { useChartOverlays } from './workspace/useChartOverlays.js';
import { useGraphActions, useGraphData } from './workspace/useGraphActions.js';
import { copyText, paletteCommands, useAgentRequest, useCommandPalette, useFilePreview, useNewThreadKey } from './workspace/usePreviews.js';
import { useAttention } from './attention/useAttention.js';
import { FleetBoard } from './attention/FleetBoard.js';
import { CenterTabBar } from './workspace/CenterTabBar.js';
import { activeCenter, centerTabs, type CenterView } from './workspace/centerTabs.js';
import { inspectorTab } from './workspace/Dock.js';
import { freshUi } from './chart/nodeUi.js';
import { canDrill, childComponents, hasSymbols, ownerComponent } from './chart/componentLevel.js';
import { TopBar, type AppTab } from './workspace/toolbar/TopBar.js';
import { useHealth, useUsage } from './workspace/useHealth.js';
import { checkIsStale, useCheck } from './workspace/useCheck.js';
import { useQueue } from './workspace/useQueue.js';
import { useChangeData } from './workspace/useChangeData.js';
import { useNavigation } from './workspace/useNavigation.js';
import { useChartPrefs, useRouteTrace } from './workspace/useChartPrefs.js';
import { ROOT_TRAIL, chartFootText } from './workspace/trail.js';
import { childCounts } from './workspace/levelNodes.js';
import { useLevelView } from './workspace/useLevelView.js';
import { cardRfNode, frameRfNodes } from './workspace/chartNodes.js';
import { canvasRfEdges, codeEdgeModel } from './workspace/canvasModel.js';
import { canvasMenu, edgeMenu, nodeMenu, runClaimAction, selectionMenu, type MenuContext } from './workspace/chartMenus.js';
import { ChartCanvas } from './workspace/ChartCanvas.js';
import { ChartFooter } from './workspace/ChartFooter.js';
import { LayoutRows } from './workspace/LayoutRows.js';
import { afterClose, OpenFiles, withOpenFile } from './workspace/OpenFiles.js';
import { Drawer, type DrawerTab } from './workspace/Drawer.js';
import { ToolbarNav } from './workspace/toolbar/ToolbarNav.js';
import { CanvasChips } from './workspace/CanvasChips.js';
import { accountApi } from './commands/accountCommands.js';
import { Dock, type RightTab } from './workspace/Dock.js';
import { ViewSwitch, type GraphView } from './workspace/toolbar/ViewSwitch.js';
import { MarkToggles, ZoomControls } from './workspace/toolbar/ChartHeader.js';
import { ALL_MARKS, attentionCount, chartSummary, markedPairs, toggleMark } from './workspace/toolbar/headerModel.js';
import { fitChart, useElkLayout, useFitEffects, useLayoutState, usePaneSize } from './workspace/useChartLayout.js';

export default function App() {
  const [activeTab, setActiveTab] = useState<AppTab>('workspace');
  const uiMode = useUiMode();
  const [goal, setGoal] = useState('');
  const [config, setConfig] = useState<HarnessConfig>(defaultConfig);
  const graph = useGraphData();
  const { rootNodes, rootEdges, rootDeclared, rootGraph, graphModeRef, graphMode, ui, patchUi, source, graphCommit } = graph;
  const [busy, setBusy] = useState('');
  // Simple mode: the setup checklist says the repo is not trusted, not a toast per request.
  const { toasts, setToasts, notify, notifyError, dismissToast } = useToasts(uiMode.mode === 'simple' ? untrustedNotice : undefined);
  const [rightTab, setRightTab] = useState<RightTab>('agent');
  /** A chart pick shows the Inspector, except over an Agent tab that waits for an approval. */
  const showInspectorRef = useRef(() => setRightTab('inspector'));
  const nav = useNavigation({ graphModeRef, rootGraph, rootDeclared, setBusy, notify, notifyError, showInspector: () => showInspectorRef.current() });
  const { level, setLevel, trail, levelCache, selectedId, setSelectedId, treeSelected, setTreeSelected, selectedIds, setSelectedIds, selectedEdge, setSelectedEdge } = nav;
  const { chartLimit, setChartLimit, revealedIds, setRevealedIds, goToTrailIndex, drillIntoNode, openFromTree, openFileAt } = nav;
  const [drawerTab, setDrawerTab] = useState<DrawerTab>('files');
  const prefs = useChartPrefs();
  const { layoutDir, nodeDetail, edgeShape, spacing, showHierarchyEdges, showDependencyEdges, showDataFlowEdges } = prefs;
  const [descOpenFor, setDescOpenFor] = useState<string | null>(null);
  const panels = usePanels();
  const { drawerOpen, setDrawerOpen, dockOpen, setDockOpen, drawerW, dockW, panelCommit, setPanelCommit } = panels;
  const [flowInstance, setFlowInstance] = useState<ReactFlowInstance | null>(null);
  const layoutState = useLayoutState();
  const { overviewLayoutData, elkPositions, setElkPositions, layoutVersion, draggedRef, setSavedPositions } = layoutState;
  const { checkData, setCheckData, checking, refreshCheck, graphSnapshot, setGraphSnapshot } = useCheck(notifyError);
  /** Layer view: components in bands by their spec `layer`. */
  const [byLayer, setByLayer] = useState(false);
  const layers = useMemo(() => layerModel(checkData?.specs ?? []), [checkData]);
  const layersKnown = hasLayers(layers);
  const paneRef = useRef<HTMLDivElement>(null);
  /** The lens: what the edge colors mean (one at a time; components view only). */
  const [lens, setLens] = useLens(paneRef, graphMode === 'components');
  /** The `machine` block shown as a state diagram in the center view. */
  const [openMachine, setOpenMachine] = useState<{ component: string; name: string } | null>(null);
  /** Boundaries: mark the cards a proven `never` of the selected card covers. */
  const [showBoundaries, setShowBoundaries] = useState(true);
  /** Stale overlay: fade the components whose code facts did not change. */
  const [showStale, setShowStale] = useState(false);
  /** `component:flow` of the declared flow drawn on the chart; '' for none. */
  const [selectedFlow, setSelectedFlow] = useState('');
  /** Flow playback: the picked step of the selected flow; `null` = all steps. */
  const [flowStep, setFlowStep] = useState<number | null>(null);
  /** The one active agent thread: the Threads drawer, the Agent tab, the Queue tab and
   * the Thread lens all show it; null before the first thread is known. */
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  /** Plan lens: the picked step of the active thread's plan (1-based); `null` = all. */
  const [planStep, setPlanStep] = useState<number | null>(null);
  /** Preview plan: the dialog with what approving passes to the agent. */
  const [planPreview, setPlanPreview] = useState(false);
  /** The Plan tab shows the plan on the components chart instead of its own canvas. */
  const [planOnChart, setPlanOnChart] = useState(false);
  /** The chart's legend (marks, line kinds) under the chart: closed by default, remembered. */
  const [legendOpen, setLegendOpen] = useState(() => readStored('connor.legendOpen') === '1');
  const toggleLegend = () =>
    setLegendOpen((open) => {
      writeStored('connor.legendOpen', open ? '0' : '1');
      return !open;
    });
  /** Bumped when the user saved the plan (the panel or a card's menu): the Plan lens reloads it. */
  const [planNonce, setPlanNonce] = useState(0);
  /** The lens to go back to when the Chart tab is picked on the Plan tab. */
  const lensBeforePlan = useRef<Lens>('schematic');
  /** A request to the Agent panel from the plan board: approve the plan, or ask about it. */
  const [planAction, setPlanAction] = useState<{ kind: 'approve' | 'ask'; nonce: number } | null>(null);
  useEffect(() => setPlanStep(null), [activeThreadId]);
  /** Component roles to show; empty = all. */
  const [roleFilter, setRoleFilter] = useState<Set<string>>(new Set());
  /** The visible folders of the latest render, for the change loaders' messages. */
  const foldersRef = useRef<string[]>([]);
  const change = useChangeData({ setBusy, notify, notifyError, checkData, refreshCheck, visibleFolders: () => foldersRef.current });
  const { heatData, diffData, runtimeData, runtimeCompare, compareBase, trendData } = change;

  // Node inspector comment draft
  const [nodeCommentDraft, setNodeCommentDraft] = useState('');
  // After an accepted model change is written, the chart reloads in its mode.
  const proposedStatements = useProposedStatements(notify, notifyError, () => void loadGraphMode(graphModeRef.current));
  const evidenceRun = useEvidenceRun(setCheckData, notifyError);
  const healthInfo = useHealth();
  const { modelLabel, healthState, refreshHealth } = healthInfo;
  /** The agent's context and settings views render here, in place of the chart. */
  const [agentCenterSlot, setAgentCenterSlot] = useState<HTMLDivElement | null>(null);
  /** The agent view in the center pane (diff, review or another), or null. */
  const [agentCenter, setAgentCenter] = useState<AgentCenterKind | null>(null);
  const agentCenterOpen = agentCenter !== null;
  /** The center tab bar asks the Agent panel to show its diff or review, or to close its views. */
  const [centerRequest, setCenterRequest] = useState<AgentCenterRequest | null>(null);
  /** Open right-click menu. */
  const [menu, setMenu] = useState<{ x: number; y: number; title: string; items: MenuItem[] } | null>(null);
  /** Nodes hidden from the canvas with "Hide". */
  const [hiddenIds, setHiddenIds] = useState<Set<string>>(new Set());
  const agent = useAgentRequest<AgentScopeRequest>(() => setRightTab('agent'));
  /** The left rail's Attention list. */
  const attention = useAttention();
  /** `New thread` (rail button, ⌘N): the Agent tab's new-thread dialog. */
  const newThread = () => {
    setActiveTab('workspace');
    setDockOpen(true);
    agent.ask({ scope: '.', goal: '', newThread: true });
  };
  useNewThreadKey(newThread);
  /** The new-thread dialog for `scope`; it shows the context the thread will get (#728). */
  const newThreadAt = (scope: string, title?: string) => {
    setActiveTab('workspace');
    setDockOpen(true);
    agent.ask({ scope, goal: '', newThread: true, title });
  };
  const contextFor = (node: FlowNode) => newThreadAt(scopeForNode(node), 'Context for this component');
  const { commandCatalog, paletteOpen, setPaletteOpen, agentCommand, runPaletteCommand } = useCommandPalette({
    openClaims: () => openClaims({}),
    showAgent: () => {
      setRightTab('agent');
      setDockOpen(true);
    },
    rescan: () => void generateGraph(),
    toggleMode: () => uiMode.setMode(uiMode.mode === 'simple' ? 'expert' : 'simple'),
  });

  const { usageTotals, usageLogs, usageThreads, queueModels, refreshUsage } = useUsage(refreshHealth);

  const queue = useQueue({ goal, config, setBusy, notify, notifyError, refreshUsage, showQueueTab: () => setRightTab('queue'), onThread: setActiveThreadId });
  const { agentThreads, threadQueue, blockedTarget, refreshAgentThreads, selectQueueThread, openQueueAtScope, submitQueue } = queue;

  const activeScopeFolder = threadQueue?.scope ?? '.';
  const activeBlocked = agentThreads.some((t) => t.id === activeThreadId && t.status === 'blocked');
  showInspectorRef.current = () => setRightTab((tab) => inspectorTab(tab, activeBlocked));
  /** The Fleet / Needs-You board in the center pane. */
  const [fleetOpen, setFleetOpen] = useState(false);
  /** Simple mode's start page (Home); it opens first. */
  const [homeOpen, setHomeOpen] = useState(() => uiMode.mode === 'simple');
  const openFleet = () => {
    setActiveTab('workspace');
    setFleetOpen(true);
    void refreshAgentThreads();
  };
  const visibleAgentThreads = byAttention(agentThreads.filter((t) => !t.archived && !t.delegated_by_call));
  // The browser tab says how many tasks need the user: "(2) Connor · …".
  const needsYou = visibleAgentThreads.filter((t) => taskGroup(t) === 'needs').length;
  useEffect(() => {
    const base = document.title.replace(/^\(\d+\) /, '');
    document.title = needsYou > 0 ? `(${needsYou}) ${base}` : base;
  }, [needsYou]);

  // Root shows the component skeleton; every drilled level replaces it with real folder contents.
  const nodes = level.kind === 'root' ? rootNodes : level.nodes;
  const edges = level.kind === 'root' ? rootEdges : level.edges;
  const route = useRouteTrace({ selectedId, graphMode, nodes, notify, notifyError });
  const { routeFrom, setRouteFrom, routePath, setRoutePath, routeNodes, routeEdges, traceOrder, traceEdges, toggleRoute, clearTrace, runTrace } = route;

  const selected = useMemo(
    () => nodes.find((n) => n.id === selectedId) ?? treeSelected,
    [nodes, selectedId, treeSelected],
  );
  const preview = useFilePreview(selected);
  const selectedUi = selectedId ? (ui[selectedId] ?? freshUi()) : freshUi();
  /** The chart's zoom, for the header's percent. */
  const [zoom, setZoom] = useState(1);
  /** The viewport after the last pan, zoom or fit: the footer counts the cards off-screen. */
  const [viewport, setViewport] = useState<View | null>(null);
  /** "Fit all" was asked on this level: later fits (resizes, layouts) keep every card on screen. */
  const fitAllRef = useRef(false);
  /** `Show edges`: the edge marks drawn (declared, in code, runtime). */
  const [shownMarks, setShownMarks] = useState<ReadonlySet<EdgeMark>>(ALL_MARKS);
  /** Node under the pointer; on dense levels its edges are highlighted. */
  const [hoverId, setHoverId] = useState<string | null>(null);
  /** Stubs for components outside the drilled folder: `auto` hides them on dense levels. */
  const [outsidePref, setOutsidePref] = useState<OutsidePref>('auto');

  useEffect(() => {
    void loadGraphMode('components');

    void refreshAgentThreads().then((list) => {
      const main = readStored('connor.mainThread');
      const first = list.find((t) => t.id === main) ?? list.find((t) => !t.archived && !t.delegated_by_call);
      if (first) setActiveThreadId((current) => current ?? first.id);
    });

    void refreshUsage();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshUsage, refreshAgentThreads]);

  // The Queue tab follows the active thread.
  useEffect(() => {
    if (activeThreadId && threadQueue?.threadId !== activeThreadId) void selectQueueThread(activeThreadId);
    // Only a new active thread loads its queue.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeThreadId]);


  /** Layer view: lays the components out by spec layer; needs the specs of a check run. */
  function toggleByLayer() {
    setByLayer((on) => !on);
    if (!byLayer && !checkData && !checking) void refreshCheck();
  }

  /** The graph view switch: the components, or every function. */
  function pickView(view: GraphView) {
    if (view !== graphMode) void loadGraphMode(view);
  }

  // The check overlay is on by default in the components view, so load its data once.
  useEffect(() => {
    if (graphMode === 'components' && needsCheck(lens) && !checkData && !checking) void refreshCheck();
  }, [graphMode, lens, checkData, checking]);

  /** A rule edit from the chart, shown as a reviewed diff (nothing is written before Apply). */
  const [specDraft, setSpecDraft] = useState<SpecDraft | null>(null);
  // `Open a thread to fix` on a finding or claim: a thread scoped to the owning component.
  const fixThreads = useFixThreads(agentThreads, {
    open: (threadId) => agent.ask({ scope: '.', goal: '', threadId }),
    refresh: () => refreshAgentThreads(),
    onError: notifyError,
  });

  /** Opens the Agent tab with a new thread scoped to `scope` (no question first). */
  const agentAt = (scope: string) => agent.ask({ scope, goal });

  const rootChildCounts = useMemo(() => childCounts(rootNodes), [rootNodes]);

  const { allLevelNodes, shownNodes, dense, hideOutside, outsideCount, visibleNodes, visibleIds, visibleEdges, visibleFolders } = useLevelView({
    nodes,
    edges,
    levelKind: level.kind,
    graphMode,
    traceOrder,
    traceEdges,
    roleFilter,
    show: { hierarchy: showHierarchyEdges, dependency: showDependencyEdges, dataFlow: showDataFlowEdges },
    chartLimit,
    revealedIds,
    hiddenIds,
    outsidePref,
  });
  // Every chart level is a grid with routed edges; only an open file has no chart.
  const overview = level.kind !== 'file';
  const paneSize = usePaneSize(paneRef, overview, flowInstance, () => setPanelCommit((n) => n + 1));
  const card = gridCard(nodeDetail, shownNodes.length, graphMode === 'components');
  const gridColumns = columnsFor(card, layoutDir === 'DOWN' ? paneSize.width : paneSize.height, layoutDir);
  const edgeType = edgeTypeFor(edgeShape, false);
  // Dense levels: the undeclared fan-in of widely used cards is drawn on focus only and
  // left out of the layout, so it takes no lanes (#717).
  // Components whose spec says `shared` (#723): a badge on every level, not fan-in edges.
  const sharedFolders = useMemo(() => new Set((checkData?.specs ?? []).filter((s) => s.shared != null).map((s) => s.component)), [checkData]);
  const shared = useMemo(() => (overview ? sharedCards(visibleNodes, sharedFolders) : new Set<string>()), [overview, visibleNodes, sharedFolders]);
  const hubs = useMemo(() => {
    const out = dense && overview ? hubFanIn(visibleEdges, visibleNodes.length) : new Map<string, number>();
    for (const id of shared) out.set(id, 0);
    for (const [id, n] of sharedFanIn(visibleEdges, shared)) out.set(id, n);
    return out;
  }, [dense, overview, visibleEdges, visibleNodes.length, shared]);
  const layoutEdges = useMemo(() => withoutHubFanIn(visibleEdges, hubs, null, shared), [visibleEdges, hubs, shared]);
  foldersRef.current = visibleFolders;
  const overlays = useChartOverlays({
    graphMode,
    lens,
    checkData,
    nodes,
    edges,
    visibleNodes,
    visibleEdges,
    visibleFolders,
    layers,
    byLayer: byLayer && layersKnown && layerLens(lens),
    selectedFlow,
    // The thread lens draws the active thread; its diff loads only while the lens shows.
    overlayThread: lens === 'thread' ? (activeThreadId ?? '') : '',
    // The plan lens draws the active thread's plan; it loads only while the lens shows.
    overlayPlan: lens === 'plan' ? (activeThreadId ?? '') : '',
    planNonce,
    planStep,
    agentThreads,
    notifyError,
    diffData,
    runtimeData,
    runtimeCompare,
    heatData,
    trendData,
    showBoundaries,
    selectedId,
    roleFilter,
    hiddenIds,
  });
  const { view, layerParts, schematic, layoutParts, shown, overlayEdges, folderById, proposals, boundariesOn, boundaryOf, claimPlacements } = overlays;
  // Narrowed here, so `checkData` is known when the overlay shows.
  const overlayActive = view.check !== null && checkData !== null;
  const { flow: flowView, compare: diffView, runtime: runtimeView, thread: threadView, plan: planView } = view;
  const flowCurrent = flowView && flowStep !== null && flowStep < flowView.steps.length ? flowStep : null;
  const claimCount = checkData?.claims.length ?? 0;
  const [claimsFilter, setClaimsFilter] = useClaimsFilter();
  /** Opens the Claims tab with `filter` set (the footer counts, the palette). */
  const openClaims = (filter: Partial<ClaimsFilter>) => {
    setClaimsFilter({ ...NO_FILTER, ...filter });
    setPaletteOpen(false);
    setRightTab('claims');
    setDockOpen(true);
  };
  const checkStale = checkIsStale(overlayActive, graphSnapshot, checkData);

  /** Home: back to the top-level components, nothing selected, whole graph in view. Overlays stay. */
  const flowRef = useRef<ReactFlowInstance | null>(null);
  flowRef.current = flowInstance;
  /** Fits the view after a layout, a panel resize or Home. Set on each render. */
  const fitChartRef = useRef<(duration: number) => void>(() => {});
  function goHome() {
    clearTrace();
    setSelectedId(null);
    setSelectedIds(new Set());
    setSelectedEdge(null);
    setTreeSelected(null);
    void goToTrailIndex(trail, 0);
    // The level change re-runs the layout; fit again once it settles (also when already home).
    window.setTimeout(() => fitChartRef.current(250), 350);
  }

  const machineOpen = findMachine(checkData?.specs, openMachine);
  // The open state machine diagram takes the center view; opening its spec leaves it.
  const machineCenter = machineOpen && checkData && (
    <MachineDiagram
      key={machineViewKey(machineOpen)}
      {...machineOpen}
      check={checkData}
      onOpenFile={(path, line) => {
        setOpenMachine(null);
        openFileAt(path, line);
      }}
      onClose={() => setOpenMachine(null)}
    />
  );

  // The center tab bar (#658): which view covers the chart, and one click (or Esc) back.
  const atFile = level.kind === 'file';
  /** The files opened in the editor (Explorer › Open files); they stay open while the chart shows. */
  const [openFiles, setOpenFiles] = useState<string[]>([]);
  useEffect(() => {
    if (level.kind === 'file') setOpenFiles((files) => withOpenFile(files, level.path));
  }, [level]);
  /** Closes a file; the editor moves to the next open file, or back to the chart. */
  const closeFile = (path: string) => {
    setOpenFiles((files) => files.filter((f) => f !== path));
    if (level.kind !== 'file' || level.path !== path) return;
    const next = afterClose(openFiles, path);
    if (next) openFileAt(next, 1);
    else void goToTrailIndex(trail, Math.max(0, trail.length - 2));
  };
  const activeWorktree = agentThreads.find((t) => t.id === activeThreadId)?.worktree;
  const simpleMode = uiMode.mode === 'simple';
  const center = activeCenter({ page: activeTab === 'workspace' ? null : activeTab, fleet: fleetOpen, agent: agentCenter, machine: Boolean(machineCenter), file: atFile, home: homeOpen && simpleMode });
  const centerTabList = centerTabs(center, { thread: activeThreadId !== null, worktree: Boolean(activeWorktree), file: atFile ? level.path : null, home: simpleMode });
  /** A thread changed outside the Agent panel (its model, on the Providers page): it reloads it. */
  const [threadReload, setThreadReload] = useState<{ id: string; nonce: number } | null>(null);
  /** A thread deleted from the rail; the Agent panel closes it if open. */
  const [deletedThread, setDeletedThread] = useState<{ id: string; notice: string; nonce: number } | null>(null);
  const deleteThreadFromRail = async (id: string, force: boolean): Promise<'done' | 'dirty'> => {
    try {
      const done = await accountApi.deleteThread(id, force);
      setDeletedThread({ id, notice: done.notice, nonce: Date.now() });
      if (activeThreadId === id) setActiveThreadId(null);
      notify(done.notice);
      await refreshAgentThreads();
      return 'done';
    } catch (e) {
      if (!force && String(e).includes('409')) return 'dirty';
      notifyError(e);
      return 'done';
    }
  };

  /** Opens a thread in the Agent tab (a rail row, Attention, Fleet's Open). */
  const openThread = (id: string) => {
    setActiveThreadId(id);
    setRightTab('agent');
    setDockOpen(true);
    setFleetOpen(false);
  };
  /** A thread search result: the transcript line to scroll to once the thread is open. */
  const [revealEntry, setRevealEntry] = useState<{ id: string; index: number; nonce: number } | null>(null);
  const openThreadAt = (id: string, index: number | null) => {
    openThread(id);
    if (index !== null) setRevealEntry({ id, index, nonce: Date.now() });
  };

  const pickCenter = (view: CenterView) => {
    if (view === 'providers' || view === 'usage' || view === 'settings') return setActiveTab(view);
    if (view === 'plan') return showPlanCanvas(planStep);
    // Chart from the Plan tab: back to the lens that was on before.
    if (view === 'chart' && lens === 'plan') setLens(lensBeforePlan.current);
    // Any other tab leaves a top-bar page.
    setActiveTab('workspace');
    const askAgent = (v: AgentCenterRequest['view']) => setCenterRequest({ view: v, nonce: Date.now() });
    setFleetOpen(false);
    setOpenMachine(null);
    setHomeOpen(view === 'home');
    if (view === 'home') {
      if (agentCenterOpen) askAgent('close');
      if (atFile) void goToTrailIndex(trail, Math.max(0, trail.length - 2));
      return;
    }
    if (view === 'diff' || view === 'review') {
      setRightTab('agent');
      setDockOpen(true);
      return askAgent(view);
    }
    if (agentCenterOpen) askAgent('close');
    if (view === 'fleet') return openFleet();
    if (view === 'chart' && atFile) void goToTrailIndex(trail, Math.max(0, trail.length - 2));
  };

  /** The plan canvas: the components chart with the Plan lens, whatever covered it
   *  (a page, Fleet, an agent view, a file, the functions view). */
  const showPlanCanvas = (step: number | null) => {
    if (lens !== 'plan') lensBeforePlan.current = lens;
    setPlanStep(step);
    setLens('plan');
    pickCenter('chart');
    if (graphMode !== 'components') void loadGraphMode('components');
  };

  /** A card's open action: files with no definitions go straight to the editor. */
  const openCard = (node: FlowNode) => {
    if (node.kind === 'file' && !hasSymbols(node.folder)) openFileAt(node.folder, 1);
    else drillIntoNode(node);
  };

  /** `/components` "Open on chart": back to the component root with the component selected and in view. */
  const openOnChart = useCallback(
    (folder: string) => {
      const node = rootNodes.find((n) => n.folder === folder);
      void goToTrailIndex([ROOT_TRAIL], 0).then(() => {
        if (!node) {
          notify(`${folder} is not on the chart.`, 'warn');
          return;
        }
        setSelectedId(node.id);
        window.setTimeout(() => void flowRef.current?.fitView({ nodes: [{ id: node.id }], padding: 0.6, maxZoom: 1.15, duration: 250 }), 350);
      });
    },
    [rootNodes, goToTrailIndex],
  );

  // Chart search: the live query dims the level; a pick drills to the result's level.
  const [searchQuery, setSearchQuery] = useState('');
  const searchDim = useMemo(() => levelMatches(visibleNodes, searchQuery), [visibleNodes, searchQuery]);
  const searchComponents = graphMode === 'components' ? rootNodes : [];
  const searchReveal = useSearchReveal({
    nodes: visibleNodes,
    flow: flowInstance,
    layoutVersion,
    onSelect: nav.revealSelect,
  });
  const pickSearchResult = (result: SearchResult) => {
    const target = searchTarget(result, searchComponents, graphMode);
    if (target.kind === 'open') return openFileAt(target.path, target.line);
    // A found card may be outside the section on screen: add it before revealing.
    const reveal = (pick: { id?: string; folder?: string }) => {
      setRevealedIds((prev) => new Set([...prev, ...(pick.id ? [pick.id] : []), ...(pick.folder ? [pick.folder] : [])]));
      searchReveal.reveal(pick);
    };
    if (target.kind === 'select') return reveal({ id: target.id });
    const nextTrail = [ROOT_TRAIL, ...target.crumbs];
    void goToTrailIndex(nextTrail, nextTrail.length - 1).then(() => target.select && reveal(target.select));
  };

  /** Stale components of the components view (any drill level shows the same set). */
  const staleList = useMemo(() => (graphMode === 'components' ? staleFolders(rootNodes) : []), [graphMode, rootNodes]);

  const { loadGraphMode, exportArchify, generateGraph, expandNode, reviseNode, proposeLinks, refreshDescriptions, markFactsReviewed, decideProposal } = useGraphActions({
    graph,
    nav,
    layout: layoutState,
    nodes,
    selected,
    selectedUi,
    goal,
    config,
    activeScopeFolder,
    staleCount: staleList.length,
    clearTrace,
    setGraphSnapshot,
    setBusy,
    setToasts,
    notify,
    notifyError,
    refreshUsage,
    addStatements: proposedStatements.add,
  });

  /** Opens the Agent tab asking whether to start a new thread or continue one, with the
   * selection (nodes, and edges between them or `extra`) as context. */
  const askAgent = (ids: string[], extra: { from: string; to: string }[] = []) => {
    const folders = nodes.filter((n) => ids.includes(n.id)).map(scopeForNode);
    agent.ask({ scope: commonFolder(folders), goal, context: selectionContext(nodes, edges, ids, extra), ask: true });
  };

  const { selectEdge } = nav;

  const claimRules = { check: checkData, checking, visible: visibleFolders, runCheck: () => void refreshCheck(), onOpen: openFileAt, runEvidence: evidenceRun.run, runningEvidence: evidenceRun.running };
  /** A claim's `Select` / `Show` in the Claims tab; the tab stays open. */
  const claimAction = (action: ShowAction) =>
    runClaimAction(action, {
      visibleNodes,
      rootFolders: rootNodes.map((n) => n.folder),
      center: (ids) => window.setTimeout(() => void flowRef.current?.fitView({ nodes: ids.map((id) => ({ id })), padding: 0.6, maxZoom: 1.15, duration: 250 }), 50),
      selectEdge: (from, to) => {
        selectEdge(from, to);
        setRightTab('claims');
      },
      focusCard: nav.focusNode,
      showFlow: (flow) => {
        setSelectedFlow(flow);
        setLens('flow');
      },
      clearRole: () => setRoleFilter(new Set()),
      unhide: () => setHiddenIds(new Set()),
      showBoundaries: () => {
        setLens('rules');
        setShowBoundaries(true);
      },
      openOnChart,
    });

  const traceable = (node: FlowNode | null | undefined) => Boolean(node && rootNodes.some((n) => n.id === node.id));
  const menuContext: MenuContext = {
    graphMode,
    nodes,
    edges,
    visibleEdges,
    visibleFolders,
    layerOrder: layers.order,
    intents: checkData?.intents,
    overlayEdges,
    folderById,
    setSpecDraft,
    openCard,
    openFileAt,
    agentHere: (node) => agentAt(scopeForNode(node)),
    agentAt,
    askAgent,
    contextFor,
    traceable,
    traceFrom: (node) => {
      setSelectedId(node.id);
      void runTrace(node.id);
    },
    routeFrom: (node) => route.startRoute(node.id),
    showRoute: route.showRoute,
    focus: (node) => nav.focusNode(node.id),
    showEvidence: (node) => nav.showEvidence(node.id),
    copyText: (text) => copyText(text, notify),
    proposeLinks: (node) => void proposeLinks(node),
    refreshDescriptions: (folders) => void refreshDescriptions(folders),
    approve: (node) => void markFactsReviewed(node),
    hide: (ids) => setHiddenIds((prev) => new Set([...prev, ...ids])),
    clearSelection: () => setSelectedIds(new Set()),
    selectEdge,
    plan:
      lens === 'plan' && activeThreadId && graphMode === 'components'
        ? {
            step: planStep,
            has: (folder) => planNames(overlays.planProposal, folder),
            add: (folder) => saveCanvasPlan(addFolder(overlays.planProposal, folder, planStep), `Added ${folder} to the plan`),
            remove: (folder) => overlays.planProposal && saveCanvasPlan(removeFolder(overlays.planProposal, folder), `Removed ${folder} from the plan`),
          }
        : null,
  };

  /** The Plan tab: the components chart with the Plan lens and nothing over it. */
  const planTab = activeTab === 'workspace' && center === 'chart' && lens === 'plan' && graphMode === 'components';

  /** A run or a request is in progress on the open thread: the plan cannot change. */
  const planLocked = agentThreads.some((t) => t.id === activeThreadId && (t.status === 'working' || t.status === 'blocked'));
  /** The Plan tab on its own canvas (the default), not on the chart. */
  const planCanvas = planTab && !planOnChart;

  // The Plan tab adds a Plan tab to the right panel but does not switch it (no jumping);
  // leaving the Plan tab goes back to the Agent tab there, and the next visit starts on the
  // plan canvas again.
  useEffect(() => {
    if (planTab) return;
    setRightTab((tab) => (tab === 'plan' ? 'agent' : tab));
    setPlanOnChart(false);
  }, [planTab]);
  /** The open thread's name: the plan on the Plan tab belongs to it. */
  const planThread = (() => {
    const t = agentThreads.find((x) => x.id === activeThreadId);
    return t ? t.title || t.goal || t.preview || t.id : null;
  })();

  /** A click on a card. On the Plan tab with a step picked, the card goes into that step
   *  (or out of it); else the card is selected as usual. */
  function pickCard(id: string) {
    const folder = nodes.find((n) => n.id === id)?.folder;
    const plan = overlays.planProposal;
    if (!planTab || planStep === null || !plan || !folder || !plan.steps[planStep - 1]) return nav.selectNode(id);
    const toggled = toggleStepFolder(plan, planStep, folder);
    saveCanvasPlan(toggled.plan, toggled.added ? `Added ${folder} to step ${planStep}` : `Took ${folder} out of step ${planStep}`);
  }

  /** Saves the plan changed on the plan board or from a card; the Agent panel and the Plan lens reload it. */
  function saveCanvasPlan(next: PlanProposal, done?: string) {
    const id = activeThreadId;
    if (!id) return;
    api
      .saveAgentProposal(id, next)
      .then(() => {
        setPlanNonce((n) => n + 1);
        setThreadReload({ id, nonce: Date.now() });
        if (done) notify(done);
      })
      .catch((e) => notifyError(e));
  }

  /** Forget saved and dragged positions for this view and lay everything out fresh. */
  async function resetPositions() {
    draggedRef.current = new Map();
    setSavedPositions(new Map());
    clearOverviewPins();
    if (overview) void runElkLayout();
    try {
      await api.saveLayout(graphMode, {}, true);
      notify('Positions reset; laid out fresh.');
    } catch (e) {
      notifyError(e);
    }
  }

  // The layer view keeps its own pins, so moving a card there does not move it on the plain chart.
  const pinLevel = `${graphMode}:${level.path}${pinSuffix(view.schematic, layerParts !== null)}`;
  // A new level opens with the readable fit again.
  useEffect(() => {
    fitAllRef.current = false;
  }, [pinLevel]);
  const runElkLayout = useElkLayout({
    state: layoutState,
    visibleNodes,
    visibleEdges: layoutEdges,
    edges,
    visibleIds,
    schematic,
    layoutParts,
    layoutDir,
    spacing,
    overview,
    gridColumns,
    basePath: level.path,
    card,
    paneSize,
    pinLevel,
    notifyError,
  });
  useFitEffects(fitChartRef, flowInstance, layoutVersion, [drawerOpen, dockOpen, panelCommit]);

  const { drawnEdges, depEdges, nodeDegrees, focusId, focus } = codeEdgeModel({
    visibleEdges,
    replaced: Boolean(flowView || diffView || runtimeView || view.schematic),
    overlayActive,
    overlayEdges,
    folderById,
    schematicLinks: schematic?.links,
    hoverId,
    selectedId,
    visibleIds,
    hubs,
    shared,
  });
  fitChartRef.current = (duration) =>
    fitChart(flowRef.current, paneRef.current?.getBoundingClientRect(), { ids: visibleNodes.map((n) => n.id), positions: elkPositions, card, degrees: nodeDegrees, duration, dense, all: fitAllRef.current });
  const offscreen = useMemo(() => {
    if (!viewport || !overview) return 0;
    const boxes = visibleNodes.flatMap((n) => {
      const p = elkPositions.get(n.id);
      return p ? [{ id: n.id, ...p, width: card.width, height: card.height }] : [];
    });
    return offscreenCards(boxes, viewport, paneSize);
  }, [viewport, overview, visibleNodes, elkPositions, card, paneSize]);

  // Folders of the components that have a spec block; known only after a check.
  const specFolders = useMemo(() => (checkData ? new Set(checkData.specs.map((s) => s.component)) : null), [checkData]);
  // One hue per component (cards, their threads, scope labels).
  const hues = useMemo(() => componentHues(graphMode === 'components' ? rootNodes.map((n) => n.folder) : []), [rootNodes, graphMode]);
  const specIcons = useMemo(() => new Map((checkData?.specs ?? []).flatMap((s) => (s.icon ? [[s.component, s.icon.name] as const] : []))), [checkData]);
  // Layer lanes behind the cards, when the bands on screen are the spec layers.
  const laneBands = overview ? (view.schematic ? (schematic?.source === 'layers' ? schematic.bands : null) : layerParts) : null;
  const laneNodes = laneBands ? laneBoxes(laneBands, elkPositions, card, layers.order, layoutDir).map((lane) => laneRfNode(lane, layoutDir)) : [];
  const frameNodes = frameRfNodes(visibleNodes, elkPositions, overviewLayoutData, { overview, card, base: level.path });
  const cardNodes: Node[] = visibleNodes.map((n) =>
    cardRfNode(n, {
      ...overlays,
      ui,
      positions: elkPositions,
      selectedId,
      selectedIds,
      searchHit: searchReveal.hit,
      card,
      graphMode,
      faces: schematic?.faces,
      rootChildCounts,
      focus,
      routeNodes,
      staleShade: showStale && view.shade,
      dense,
      searchDim,
      nodeDetail,
      degrees: nodeDegrees,
      hubs,
      shared,
      added: diffView?.addedNodes,
      inFlow: flowView?.nodes,
      overlayActive,
      coverage: checkData?.coverage,
      specFolders,
      icons: specIcons,
      hues,
      thread: threadView,
      plan: planView,
      direction: layoutDir,
      onDrillIn: openCard,
    }),
  );

  const hullNodes = cycleHullNodes(overlayActive ? checkData.cycles : [], cardNodes, card);
  const rfNodes: Node[] = [...laneNodes, ...frameNodes, ...hullNodes, ...cardNodes];
  const capped = overview && traceOrder.length === 0 && allLevelNodes.length > shownNodes.length;
  const canShowMore = capped && chartLimit < CHART_MAX;
  const footText = chartFootText({
    overview,
    graphMode,
    level,
    shown: visibleNodes.length,
    total: allLevelNodes.length,
    links: shown.edges?.length ?? depEdges.length,
    capped,
    canShowMore,
  });
  const levelOwner = level.kind === 'root' || graphMode !== 'components' ? null : ownerComponent(rootNodes, level.path);
  const noSubComponents = levelOwner !== null && level.kind === 'folder' && childComponents(rootNodes, level.path).length === 0;
  const openFileSelected = (node: FlowNode) => node.kind === 'file' && level.kind === 'file' && level.path === node.folder;

  const declaredPairs = level.kind === 'root' ? rootDeclared.current : [];
  const { edges: canvasEdges, uncounted, upward, marks: edgeMarkKeys, runtimeOnly } = canvasRfEdges({
    drawnEdges,
    visibleEdges,
    visibleNodes,
    routeEdges,
    focusId,
    dense,
    edgeType,
    positions: elkPositions,
    layout: overviewLayoutData,
    overlayEdges,
    flowEdges: flowView?.edges ?? [],
    flowCurrent,
    threadEdges: threadView?.edges ?? [],
    diffEdges: diffView?.edges ?? [],
    runtimeEdges: runtimeView ?? [],
    runtimeSeen: overlays.runtimeAll ?? [],
    declared: declaredPairs,
    proposals,
    diagnostics: layoutParts && checkData ? checkData.diagnostics : null,
    selectedEdge,
    shownMarks,
  });
  const headSummary =
    graphMode === 'components' && overview
      ? chartSummary({ components: visibleNodes.length, layers: layersKnown ? layers.order.length : 0, ...markedPairs(visibleIds, visibleEdges, declaredPairs, runtimeOnly) })
      : footText;
  /** Runs a zoom action on the chart, then reads the zoom back for the percent. */
  const zoomBy = (run: (flow: ReactFlowInstance) => Promise<boolean>) => {
    if (flowInstance) void run(flowInstance).then(() => setZoom(flowInstance.getZoom()));
  };

  /** Route, Trace (Lens menu), Role and Outside (View menu). */
  const chartFilters: FilterProps = {
    route: { picking: Boolean(routeFrom), shown: Boolean(routePath), canStart: Boolean(selectedId), onToggle: toggleRoute, onClear: () => setRoutePath(null) },
    role: { value: roleFilter.size === 1 ? [...roleFilter][0]! : '', roles: rolesOf(nodes), disabled: graphMode !== 'components' || rolesOf(nodes).length <= 1, onChange: (v) => setRoleFilter(v ? new Set([v]) : new Set()) },
    outside: { value: outsidePref, hidden: hideOutside, disabled: graphMode !== 'components' || level.kind === 'root', onChange: setOutsidePref },
    trace: { canRun: traceable(selected) && graphMode !== 'files', shown: traceOrder.length > 0, onRun: () => void runTrace(), onClear: clearTrace },
  };

  /** The chart's tools sit on the center tab row (one row, not three); the counts are in the footer. */
  const chartTools = center === 'chart' && !planCanvas ? (
    <>
                <ToolbarNav
                  trail={trail}
                  onHome={goHome}
                  onCrumb={(index) => void goToTrailIndex(trail, index)}
                  drill={selected && canDrill(selected) && !openFileSelected(selected) ? { label: openLabel(selected), onOpen: () => openCard(selected) } : null}
                />

                <div className={`toolbar-group toolbar-tools${overview && !agentCenterOpen ? '' : ' chart-off'}`}>
                  <ViewSwitch
                    view={graphMode === 'functions' ? 'functions' : 'components'}
                    onView={pickView}
                    deps={showDependencyEdges}
                    data={showDataFlowEdges}
                    tree={showHierarchyEdges}
                    toggleDeps={() => prefs.setShowDependencyEdges((v) => !v)}
                    toggleData={() => prefs.setShowDataFlowEdges((v) => !v)}
                    toggleTree={() => prefs.setShowHierarchyEdges((v) => !v)}
                    marks={<MarkToggles shown={shownMarks} enabled={graphMode === 'components' && overview} onToggle={(m) => setShownMarks((s) => toggleMark(s, m))} />}
                    show={<ShowFilters role={chartFilters.role} outside={chartFilters.outside} />}
                    filtered={chartFilters.role.value !== ''}
                    layout={<LayoutRows {...prefs} onArrange={() => void runElkLayout()} onReset={() => void resetPositions()} />}
                  />
                  <ChartToolbar
                    lens={lens}
                    onLens={setLens}
                    enabled={graphMode === 'components'}
                    filters={chartFilters}
                    controls={{
                      schematic: { adjacent: shown.adjacent, shown: overlays.adjacentOn, onToggle: () => overlays.setAdjacentOn((v) => !v) },
                      layer: {
                        on: byLayer,
                        disabled: graphMode !== 'components' || (checkData !== null && !layersKnown),
                        title: checkData && !layersKnown ? 'No layers: add `layers top > … > bottom` to the root .connor.md and `layer <name>` to components' : 'Lay the components out by their spec layer (top to bottom); dependencies that go up are red',
                        onToggle: toggleByLayer,
                      },
                      rules: { checking, onRecheck: () => void refreshCheck(), boundariesOn, boundariesEnabled: overlayActive, onBoundaries: () => setShowBoundaries((v) => !v) },
                      flow: {
                        value: selectedFlow,
                        options: (checkData?.specs ?? []).flatMap((spec) => spec.flows.map((flow) => ({ value: flowKey(spec, flow), label: `${spec.component}: ${flow.name}` }))),
                        loading: checking && !checkData,
                        onFocus: () => {
                          if (!checkData && !checking) void refreshCheck();
                        },
                        onChange: (v) => {
                          setSelectedFlow(v);
                          setFlowStep(null);
                        },
                      },
                      thread: { threads: agentThreads, value: activeThreadId ?? '', onChange: setActiveThreadId, onRefresh: () => void refreshAgentThreads() },
                      plan: { proposal: overlays.planProposal, step: planStep, onStep: setPlanStep },
                      change: {
                        base: compareBase,
                        onBase: change.setCompareBase,
                        compareOn: diffData !== null,
                        onCompare: change.toggleCompare,
                        trend: trendData,
                        onTrend: change.toggleTrend,
                        trendPick: change.trendPick,
                        onPick: change.pickCommit,
                        heatOn: heatData !== null,
                        onHeat: change.toggleHeat,
                        staleOn: showStale,
                        onStale: () => setShowStale((v) => !v),
                        staleList,
                        onRefreshStale: () => void refreshDescriptions(),
                        busy: Boolean(busy),
                      },
                      runtime: {
                        loaded: runtimeData !== null,
                        onLoad: change.loadTrace,
                        undeclaredOn: runtimeCompare,
                        onUndeclared: () => void change.toggleRuntimeCompare(),
                        onClear: change.clearRuntime,
                        busy: Boolean(busy),
                        checking,
                      },
                    }}
                  />
                </div>
      <span className="toolbar-sep" aria-hidden="true" />
                  <ChartSearch
                    levelNodes={visibleNodes}
                    components={searchComponents}
                    enabled={!agentCenterOpen && level.kind !== 'file'}
                    onQuery={setSearchQuery}
                    onPick={pickSearchResult}
                  />
    </>
  ) : null;

  return (
    <FixThreadContext.Provider value={fixThreads}>
    <SpecEditContext.Provider value={setSpecDraft}>
    <div className="app">
      <TopBar
        activeTab={activeTab}
        setActiveTab={setActiveTab}
        scope={activeScopeFolder === '.' ? null : displayScope(activeScopeFolder)}
        onSearch={() => setPaletteOpen(true)}
        attention={attentionCount(visibleAgentThreads)}
        onScope={() => {
          setActiveTab('workspace');
          setDrawerOpen(true);
          setDrawerTab('threads');
          void refreshAgentThreads();
        }}
        onRefreshUsage={() => void refreshUsage()}
        {...healthInfo}
        source={source}
        graphCommit={graphCommit}
        onRescan={() => void generateGraph()}
        busy={Boolean(busy)}
        models={queueModels}
        onConnect={() => setActiveTab('providers')}
        onTrust={async () => {
          await api.trustRepo();
          notify("Connor can now run this project's tests and tools.");
          void refreshHealth();
          void refreshCheck();
        }}
      />

      {paletteOpen && (
        <CommandPalette commands={paletteCommands(commandCatalog?.commands ?? [])} onRun={runPaletteCommand} onClose={() => setPaletteOpen(false)} />
      )}

      <main
          className={`workspace${drawerOpen ? ' with-drawer' : ''}`}
          style={{
            gridTemplateColumns: `${drawerOpen ? `${drawerW}px ` : ''}minmax(0, 1fr)${dockOpen ? ` ${dockW}px` : ''}`,
          }}
        >
          <Drawer
            open={drawerOpen}
            setOpen={setDrawerOpen}
            tab={drawerTab}
            setTab={setDrawerTab}
            resize={panels.drawerResize}
            openFiles={<OpenFiles files={openFiles} active={atFile ? level.path : null} onOpen={(path) => openFileAt(path, 1)} onClose={closeFile} />}
            openCount={openFiles.length}
            files={
              <FileTree
                activePath={level.path}
                onOpen={openFromTree}
                onMenu={(node, x, y) =>
                  setMenu({
                    x,
                    y,
                    title: node.folder || '.',
                    items: [
                      { label: node.kind === 'file' ? 'Open file' : 'Open', onSelect: () => openFromTree(node) },
                      { label: 'New thread here…', hint: 'Shows the context before Start', onSelect: () => newThreadAt(scopeForNode(node)) },
                      { label: 'Context for this component', hint: 'System prompt, rules and scope pack', onSelect: () => contextFor(node) },
                    ],
                  })
                }
              />
            }
            threads={visibleAgentThreads}
            activeThreadId={activeThreadId ?? undefined}
            queueCounts={queue.queueCounts}
            statusOf={statusPrefix}
            onPickThread={openThread}
            onOpenMatch={openThreadAt}
            onRefreshThreads={() => void refreshAgentThreads()}
            attention={attention.report}
            nowMs={attention.nowMs}
            onFleet={openFleet}
            onDeleteThread={deleteThreadFromRail}
            onArchiveDrafts={async (ids) => {
              try {
                await Promise.all(ids.map((id) => accountApi.archive(id, true)));
                notify(`Archived ${ids.length} empty draft${ids.length === 1 ? '' : 's'} (/archive show lists them).`);
              } catch (e) {
                notifyError(e);
              }
              await refreshAgentThreads();
            }}
            hues={hues}
          />

          <section className="canvas-col">
            {/* The tab row shows on every workspace view (the chart too), not on a top-bar page
                (its tab is in the top bar); the chart's header and toolbar show only on the chart. */}
            {activeTab === 'workspace' && (
            <CenterTabBar
              tabs={centerTabList}
              active={planTab ? 'plan' : center}
              onPick={pickCenter}
              tools={chartTools}
              left={
                <button className={`icon ghost${drawerOpen ? ' on' : ''}`} onClick={() => setDrawerOpen((open) => !open)} title={drawerOpen ? 'Hide the left panel' : 'Show the left panel'} aria-label="Toggle sidebar">
                  <Icon name="panelLeft" />
                </button>
              }
              right={
                <button className={`icon ghost${dockOpen ? ' on' : ''}`} onClick={() => setDockOpen((open) => !open)} title={dockOpen ? 'Hide the right panel' : 'Show the right panel'} aria-label="Toggle right panel">
                  <Icon name="panelRight" />
                </button>
              }
            />
            )}



            <CanvasChips
              picking={Boolean(routeFrom)}
              onCancelPick={() => setRouteFrom(null)}
              routeShown={Boolean(routePath)}
              onClearRoute={() => setRoutePath(null)}
              traceShown={traceOrder.length > 0}
              onClearTrace={() => clearTrace()}
              checking={checking && center === 'chart'}
              noSession={healthState === 'auth'}
            />

            {activeTab !== 'workspace' ? (
              <div className="center-page">
                {activeTab === 'providers' && (
                  <ProvidersTab
                    models={queueModels}
                    onChanged={() => void refreshUsage()}
                    thread={(() => {
                      const open = agentThreads.find((t) => t.id === activeThreadId);
                      if (!open) return null;
                      return {
                        title: open.title || open.goal || open.id,
                        current: { provider: open.provider, model: open.model },
                        locked: open.status === 'blocked' ? 'Answer the permission request first.' : open.status === 'working' ? 'A run is in progress.' : null,
                        onPick: (choice) =>
                          void api
                            .setAgentModel(open.id, choice)
                            .then(() => {
                              setThreadReload({ id: open.id, nonce: Date.now() });
                              notify(`${open.title || open.goal || open.id} now runs on ${choice.provider} · ${choice.model}`);
                              return refreshAgentThreads();
                            })
                            .catch((e) => notifyError(e)),
                      };
                    })()}
                  />
                )}
                {activeTab === 'usage' && <UsagePage totals={usageTotals} logs={usageLogs} threads={usageThreads} />}
                {activeTab === 'settings' && <SettingsTab threadId={activeThreadId} />}
              </div>
            ) : fleetOpen ? (
              <FleetBoard
                threads={agentThreads}
                activeId={activeThreadId}
                nowMs={attention.nowMs}
                onOpen={openThread}
                onClose={() => setFleetOpen(false)}
                onChanged={() => void refreshAgentThreads()}
              />
            ) : agentCenterOpen ? (
              <div ref={setAgentCenterSlot} className="agent-center-slot" />
            ) : machineCenter ?? (level.kind === 'file' ? (
              <Suspense fallback={<div className="empty-state">Loading editor…</div>}>
                <FileEditor
                  path={level.path}
                  symbols={level.nodes}
                  revealLine={nav.revealLine}
                  onClose={() => void goToTrailIndex(trail, Math.max(0, trail.length - 2))}
                />
              </Suspense>
            ) : center === 'home' ? (
              <StartPage
                repo={healthInfo.repo}
                areas={graphMode === 'components' ? startAreas(rootNodes) : []}
                hues={hues}
                recent={visibleAgentThreads.slice(0, 5)}
                onStart={(text, scope) => {
                  agent.ask({ scope, goal: '', message: text });
                  setDockOpen(true);
                }}
                onOpenTask={openThread}
                onOpenMap={() => pickCenter('chart')}
              />
            ) : planCanvas ? (
              <PlanCanvas
                proposal={overlays.planProposal}
                hasThread={activeThreadId !== null}
                threadName={planThread}
                onNewThread={() => newThreadAt('.', 'Plan')}
                step={planStep}
                onStep={setPlanStep}
                onShowOnChart={(step) => {
                  setPlanStep(step);
                  setPlanOnChart(true);
                }}
                onSave={saveCanvasPlan}
                locked={planLocked}
                onMenu={setMenu}
                onPreview={() => setPlanPreview(true)}
                onApprove={() => setPlanAction({ kind: 'approve', nonce: Date.now() })}
                onAsk={() => {
                  setRightTab('agent');
                  setDockOpen(true);
                  setPlanAction({ kind: 'ask', nonce: Date.now() });
                }}
              />
            ) : (
              <div className="canvas-row">
              {planTab && <PlanModeSwitch onChart onChange={setPlanOnChart} />}
              <ChartCanvas
                paneRef={paneRef}
                nodes={nodes}
                rfNodes={rfNodes}
                rfEdges={canvasEdges}
                visibleEdges={visibleEdges}
                onInit={(instance) => setFlowInstance(instance)}
                routeFrom={routeFrom}
                setRouteFrom={setRouteFrom}
                setRoutePath={setRoutePath}
                notify={notify}
                selectNode={pickCard}
                selectEdge={selectEdge}
                clearSelection={nav.clearSelection}
                selectedIds={selectedIds}
                setSelectedIds={setSelectedIds}
                openMenu={setMenu}
                menus={{
                  node: (node) => nodeMenu(node, menuContext),
                  selection: (ids) => selectionMenu(ids, menuContext),
                  edge: (from, to) => edgeMenu(from, to, menuContext),
                  canvas: () =>
                    canvasMenu({
                      graphMode,
                      lens,
                      heatOn: heatData !== null,
                      compareOn: diffData !== null,
                      compareBase,
                      staleCount: staleList.length,
                      hiddenCount: hiddenIds.size,
                      arrange: () => void runElkLayout(),
                      resetPositions: () => void resetPositions(),
                      fitView: () => void flowInstance?.fitView({ padding: 0.18, maxZoom: 1.15, duration: 250 }),
                      setLens,
                      toggleHeat: change.toggleHeat,
                      toggleCompare: change.toggleCompare,
                      refreshStale: () => void refreshDescriptions(),
                      exportArchify: () => void exportArchify(),
                      showHidden: () => setHiddenIds(new Set()),
                    }),
                }}
                positions={elkPositions}
                setPositions={setElkPositions}
                layoutDir={layoutDir}
                schematic={view.schematic}
                pinLevel={pinLevel}
                onBandDrop={
                  view.schematic && schematic?.source === 'layers'
                    ? (id, from, to) => {
                        const folder = visibleNodes.find((n) => n.id === id)?.folder;
                        const layer = droppedLayer(schematic, layers.order, { id, at: to, positions: elkPositions, direction: layoutDir });
                        if (!folder || !layer) return false;
                        // Cancel puts the card back where the drag started.
                        setSpecDraft(layerDraft(folder, layer, () => setElkPositions((prev) => new Map(prev).set(id, from))));
                        return true;
                      }
                    : undefined
                }
                setHoverId={setHoverId}
                onZoom={setZoom}
                onView={setViewport}
                openCard={openCard}
                openFileAt={openFileAt}
                corner={
                  overview && flowInstance !== null && (
                  <ZoomControls
                    value={zoom}
                    onFit={() => zoomBy((f) => f.fitView({ padding: 0.18, maxZoom: 1.15, duration: 250 }))}
                    onIn={() => zoomBy((f) => f.zoomIn({ duration: 150 }))}
                    onOut={() => zoomBy((f) => f.zoomOut({ duration: 150 }))}
                    onReset={() => zoomBy((f) => f.zoomTo(1, { duration: 150 }))}
                  />
                  )
                }
              />
              </div>
            ))}

            {legendOpen && graphMode === 'components' && overview && center === 'chart' && !planCanvas && <MarkLegend />}

            <ToastStack toasts={toasts} busy={busy} onDismiss={dismissToast} placement="canvas" />
            {planPreview && activeThreadId && (
              <PlanPreviewDialog
                threadId={activeThreadId}
                proposal={overlays.planProposal}
                locked={planLocked}
                onApprove={() => setPlanAction({ kind: 'approve', nonce: Date.now() })}
                onClose={() => setPlanPreview(false)}
              />
            )}

            {flowView && (
              <FlowPlayback
                title={flowView.title}
                steps={flowView.steps}
                current={flowCurrent}
                onStep={setFlowStep}
                onOpen={openFileAt}
              />
            )}

            {/* The chart's footer counts the chart: not under a view that covers it. */}
            {((center === 'chart' && !planCanvas) || center === 'editor') && (
              <ChartFooter
                text={headSummary}
                noSubComponents={noSubComponents}
                moreCount={canShowMore ? Math.min(CHART_PAGE, allLevelNodes.length - chartLimit) : null}
                onShowMore={() => setChartLimit((limit) => Math.min(CHART_MAX, limit + CHART_PAGE))}
                outsideHidden={hideOutside ? outsideCount : 0}
                denseHint={dense && overview}
                offscreen={offscreen}
                onFitAll={() => {
                  fitAllRef.current = true;
                  fitChartRef.current(250);
                }}
                hubs={hubs.size - shared.size}
                shared={shared.size}
                dirty={Boolean(graphSnapshot?.dirty)}
                checkStale={checkStale}
                onRecheck={() => void Promise.all([loadGraphMode(graphMode, { reload: true }), refreshCheck()])}
                checking={checking}
                threadText={threadView ? threadSummary(threadView) : planView ? planSummary(planView) : null}
                claims={overlayActive && claimCount > 0 && claimPlacements && <ClaimsFooter claims={checkData.claims} placements={claimPlacements} evidence={checkData.evidence} onPick={openClaims} />}
                coverage={overlayActive ? coverageText(checkData.coverage) || null : null}
                boundaries={overlayActive && boundariesOn && !boundaryOf ? `${boundaryCount(checkData.claims, visibleFolders)} boundaries (select a card)` : null}
                legendOpen={legendOpen}
                onLegend={toggleLegend}
                legend={legendOpen && center === 'chart' && <ChartLegend groups={lensLegend(view, { code: overview && depEdges.length > 0, proposals: proposals.size, upward: upward?.size ?? 0, uncounted, adjacent: shown.edges?.filter((e) => e.adjacent).length, marks: edgeMarkKeys })} />}
                selectedCount={selectedIds.size}
              />
            )}
          </section>

          <Dock
            open={dockOpen}
            tab={rightTab}
            setTab={setRightTab}
            resize={panels.dockResize}
            queueCount={threadQueue?.items.length ?? 0}
            claimCount={claimCount}
            blocked={threadQueue ? blockedTarget : null}
            onAllowOnce={(target) => void submitQueue([target]).catch((e) => notifyError(e))}
            onWiden={(target) => void queue.widenAndSubmit(target)}
            onDeny={() => queue.setBlockedTarget(null)}
            planOpen={planTab}
          >
              {queue.queueConfirm && threadQueue && (
                <StatementApproval
                  proposal={queue.queueConfirm.proposal}
                  rejectLabel="Submit without them"
                  onAccept={() =>
                    void submitQueue(queue.queueConfirm?.allowTargets, queue.queueConfirm?.proposal.statements).catch((e) => notifyError(e))
                  }
                  onReject={() => void submitQueue(queue.queueConfirm?.allowTargets, []).catch((e) => notifyError(e))}
                />
              )}
              <PendingStatements statements={proposedStatements} />

              {rightTab === 'queue' && (
                <ScopedQueue
                  queue={threadQueue}
                  goal={goal}
                  setGoal={setGoal}
                  config={config}
                  setConfig={setConfig}
                  busy={busy}
                  queueModels={queueModels}
                  commentInput={queue.queueCommentInput}
                  setCommentInput={queue.setQueueCommentInput}
                  splitQuestion={queue.queueSplitQuestion}
                  setSplitQuestion={queue.setQueueSplitQuestion}
                  setDrawerOpen={setDrawerOpen}
                  openRootQueue={() => void openQueueAtScope('.', 'Scope: repo root')}
                  setQueue={queue.showQueue}
                  notify={notify}
                  notifyError={notifyError}
                  askItems={queue.askQueueItems}
                  submit={submitQueue}
                  openChat={(q) => agent.ask({ scope: q.scope, goal: q.goal, threadId: q.threadId })}
                />
              )}

              {rightTab === 'plan' && planTab && (
                <PlanBoard
                  proposal={overlays.planProposal}
                  hasThread={activeThreadId !== null}
                  threadName={planThread}
                  step={planStep}
                  onStep={setPlanStep}
                  onSave={saveCanvasPlan}
                  onPreview={() => setPlanPreview(true)}
                  onApprove={() => setPlanAction({ kind: 'approve', nonce: Date.now() })}
                  onAsk={() => {
                    setRightTab('agent');
                    setDockOpen(true);
                    setPlanAction({ kind: 'ask', nonce: Date.now() });
                  }}
                  onTopLevel={planOnChart && planOffLevel(planView) ? () => void goToTrailIndex([ROOT_TRAIL], 0) : null}
                  onPickParts={planOnChart ? null : (step) => {
                    setPlanStep(step);
                    setPlanOnChart(true);
                  }}
                  locked={planLocked}
                />
              )}

              {/* Kept mounted (hidden) under the Plan tab: it carries out Approve and run. */}
              {(rightTab === 'agent' || rightTab === 'plan') && (
                <div className={rightTab === 'plan' ? 'dock-hidden' : 'dock-contents'}>
                <AgentPanel
                  request={agent.request}
                  onRequestDone={agent.done}
                  activeThreadId={activeThreadId}
                  deletedThread={deletedThread}
                  reloadThread={threadReload}
                  onActiveThread={setActiveThreadId}
                  revealEntry={revealEntry}
                  planStep={planStep}
                  onPlanStep={showPlanCanvas}
                  onPlanSaved={() => setPlanNonce((n) => n + 1)}
                  planAction={planAction}
                  planBoardOpen={planTab}
                  onOpenProviders={() => setActiveTab('providers')}
                  modelLabel={modelLabel}
                  centerSlot={agentCenterSlot}
                  onCenterChange={setAgentCenter}
                  centerRequest={centerRequest}
                  onCenterRequestDone={(nonce) => setCenterRequest((r) => (r?.nonce === nonce ? null : r))}
                  commands={commandCatalog}
                  command={agentCommand}
                  onOpenFile={openFileAt}
                  onOpenOnChart={openOnChart}
                  onShowClaims={() => openClaims({})}
                  onShowFleet={openFleet}
                  onOpenQueue={(q) => void queue.openQueueForThread(q)}
                  onModelCall={() => void refreshHealth()}
                />
                </div>
              )}

              {rightTab === 'inspector' && (
                <InspectorTab
                  selected={selected}
                  selectedEdge={selectedEdge}
                  selectedUi={selectedUi}
                  nodes={nodes}
                  edges={edges}
                  declared={level.kind === 'root' ? rootDeclared.current : []}
                  runtimeSeen={overlays.runtimeAll}
                  overlayEdges={overlayEdges}
                  diagnostics={checkData?.diagnostics ?? []}
                  rules={claimRules}
                  proposals={proposals}
                  graphCommit={graphCommit}
                  level={level}
                  levelOwner={levelOwner}
                  noSubComponents={noSubComponents}
                  preview={preview}
                  descOpenFor={descOpenFor}
                  setDescOpenFor={setDescOpenFor}
                  nodeCommentDraft={nodeCommentDraft}
                  setNodeCommentDraft={setNodeCommentDraft}
                  openFileAt={openFileAt}
                  openFileSelected={openFileSelected}
                  openCard={openCard}
                  showInCode={openFromTree}
                  onSelectEdge={selectEdge}
                  decideProposal={decideProposal}
                  openScopedThreadForNode={(node) => openQueueAtScope(scopeForNode(node), `Scope: ${node.title}`)}
                  onAgentHere={(node) => agentAt(scopeForNode(node))}
                  expandNode={expandNode}
                  reviseNode={reviseNode}
                  patchUi={patchUi}
                  extraSections={<MachineList component={selected?.folder} check={checkData} onOpen={setOpenMachine} />}
                />
              )}

              {rightTab === 'claims' && (
                <ClaimsPanel rules={claimRules} placements={claimPlacements} filter={claimsFilter} setFilter={setClaimsFilter} onShow={claimAction} />
              )}
          </Dock>
        </main>

      {menu && <ContextMenu x={menu.x} y={menu.y} title={menu.title} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
    {specDraft && <SpecEditDialog draft={specDraft} onClose={() => setSpecDraft(null)} onApplied={(file) => { notify(`Wrote ${file}`); void refreshCheck(); }} />}
    </SpecEditContext.Provider>
    </FixThreadContext.Provider>
  );
}
