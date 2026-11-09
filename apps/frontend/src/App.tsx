import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AgentPanel, type AgentCommandRequest, type AgentScopeRequest } from './agent/AgentPanel.js';
import { CommandPalette } from './commands/CommandMenu.js';
import { ChartSearch, useSearchReveal } from './chart/ChartSearch.js';
import { levelMatches, searchTarget, type SearchResult } from './chart/searchRank.js';
import { needsArgs } from './commands/commands.js';

/** CodeMirror is large; load the editor only when a file opens. */
const FileEditor = lazy(() => import('./files/FileEditor.js'));
import { scopeForNode } from './agent/agentView.js';
import { ContextMenu, type MenuItem } from './ui/ContextMenu.js';
import {
  applySelect,
  commonFolder,
  compareOverlay,
  edgeDetails,
  selectionContext,
  edgeKey,
  evidenceFor,
  filterByRole,
  findingsByFolder,
  flowKey,
  flowOverlay,
  dimmedForStale,
  heatByFolder,
  keepTraceEdges,
  pathEdgeKeys,
  proposalsByVisiblePair,
  reachable,
  refreshSummary,
  rolesOf,
  shortestPath,
  staleFolders,
  type OverlayStatus,
  type Proposal,
  violationOverlay,
} from './chart/chartView.js';
import { runtimeEdgeLabel, runtimeEdgeStyle, runtimeEdgeTitle, runtimeOverlay, runtimeSummary } from './chart/runtimeView.js';
import {
  ReactFlow,
  Background,
  Controls,
  MarkerType,
  type Node,
  type Edge,
  type ReactFlowInstance,
  SelectionMode,
} from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import {
  HOOKS,
  RULES,
  SKILLS,
  defaultConfig,
  type CheckResponse,
  type CommandCatalog,
  type CommandSpec,
  type FilePreview,
  type GraphDiff,
  type HeatReport,
  type RuntimeReport,
  type ConnectedProvider,
  type ExploredLevel,
  type FlowEdge,
  type FlowNode,
  type GraphMode,
  type HarnessConfig,
  type ModelDescriptor,
  type NodeStatus,
  type PendingBrowserOAuth,
  type PendingDeviceOAuth,
  type ScopedThread,
  type ToggleDef,
  type UsageLogEntry,
} from './api/types.js';
import { api } from './api/api.js';
import { Icon } from './ui/Icon.js';
import { Popover } from './ui/Popover.js';
import { Resizer, clampWidth } from './ui/Resizer.js';
import type { Spacing } from './chart/layout.js';
import { queueAsk, type QueueRequest } from './commands/reviewCommands.js';
import type { NodeDetail } from './chart/BriefNode.js';
import { Select } from './ui/Select.js';
import { ToastStack } from './ui/ToastStack.js';
import { describeError, nextExpiry, pushToast, isExpired, type Toast, type ToastLevel } from './ui/toasts.js';
import { BriefNode } from './chart/BriefNode.js';
import { FileTree } from './files/FileTree.js';
import { clearOverviewPins, columnsFor, frameBoxes, gridCard, loadOverviewPins, saveOverviewPin, type OverviewLayout } from './chart/overviewLayout.js';
import { layoutChart } from './chart/layout.js';
import { StagedAnswerInput } from './ui/StagedAnswerInput.js';
import type { AgentModels } from './api/types.js';
import { RoutedEdge } from './chart/RoutedEdge.js';
import { FrameNode, cycleHullNodes } from './chart/FrameNode.js';
import { EvidenceGroups } from './chart/EvidenceGroups.js';
import { UsagePage } from './providers/UsagePage.js';
import { ProviderSetupCard } from './providers/ProviderSetupCard.js';
import { displayScope } from './chart/chartView.js';
import { modelKey, parseModelKey, sameModel, serverModelLabel } from './agent/agentModels.js';
import {
  DENSE_CARD,
  CHART_MAX,
  CHART_PAGE,
  capFunctions,
  readableZoom,
  bundleEdges,
  bundleLabel,
  degrees,
  edgeTypeFor,
  isDense,
  neighborhood,
  readableWindow,
  showOutside,
  type BundledEdge,
  type EdgeShape,
  type OutsidePref,
} from './chart/density.js';
import { META_FILE, SPEC_FILE, componentFile } from './files/componentFiles.js';
import { EXTERNAL_KIND, OWN_FILES_KIND, canDrill, childComponents, hasSymbols, componentLevel, edgesWithin, expandParts, ownerComponent, splitOwnEntries, withoutIdleRoot } from './chart/componentLevel.js';

interface NodeUi {
  status: NodeStatus;
  comments: string[];
}

type RightTab = 'queue' | 'agent' | 'inspector';
type DrawerTab = 'files' | 'threads';
type LevelKind = 'root' | 'folder' | 'file';

interface LevelState {
  path: string;
  kind: LevelKind;
  nodes: FlowNode[];
  edges: FlowEdge[];
}

interface TrailEntry {
  path: string;
  label: string;
  kind: LevelKind;
  /** Components mode: `own` lists the folder's files that are in no child component. */
  view?: 'own';
}

const ROOT_TRAIL: TrailEntry = { path: '', label: 'Components', kind: 'root' };

const freshUi = (): NodeUi => ({ status: 'draft', comments: [] });
const nodeTypes = { brief: BriefNode, frame: FrameNode };
const edgeTypes = { routed: RoutedEdge };

/** Evidence not already in the grouped list: incoming only for components. */
function isExtraEvidence(e: FlowEdge, node: FlowNode): boolean {
  if (!e.evidence) return false;
  return node.kind === 'folder' ? e.to === node.id : e.from === node.id || e.to === node.id;
}

const OVERLAY_STYLE: Record<OverlayStatus, { color: string; dash?: string; width: number }> = {
  ok: { color: 'var(--ok)', width: 1.6 },
  unused: { color: 'var(--edge-proposal)', dash: '6 4', width: 1.6 },
  undeclared: { color: 'var(--danger)', width: 2.2 },
  cycle: { color: 'var(--danger)', dash: '9 3', width: 2.4 },
  forbidden: { color: 'var(--danger)', dash: '2 3', width: 2.6 },
};

/** What opening a card does, for its button label. */
const openLabel = (node: FlowNode) => (node.kind !== 'file' ? 'Drill in' : hasSymbols(node.folder) ? 'Open symbols' : 'Open file');

export default function App() {
  const [activeTab, setActiveTab] = useState<'workspace' | 'providers' | 'usage' | 'settings'>(
    'workspace',
  );
  const [goal, setGoal] = useState('');
  const [config, setConfig] = useState<HarnessConfig>(defaultConfig);
  const [rootNodes, setRootNodes] = useState<FlowNode[]>([]);
  const [rootEdges, setRootEdges] = useState<FlowEdge[]>([]);
  /** Components mode: declared `uses` edges (intent), drawn on drilled levels. */
  const rootDeclared = useRef<FlowEdge[]>([]);
  // Read by the drill-down loader, which must not re-create on every graph load.
  const rootGraph = useRef<{ nodes: FlowNode[]; edges: FlowEdge[] }>({ nodes: [], edges: [] });
  rootGraph.current = { nodes: rootNodes, edges: rootEdges };
  const [level, setLevel] = useState<LevelState>({
    path: '',
    kind: 'root',
    nodes: [],
    edges: [],
  });
  const [trail, setTrail] = useState<TrailEntry[]>([ROOT_TRAIL]);
  const levelCache = useRef<Record<string, ExploredLevel>>({});
  const [ui, setUi] = useState<Record<string, NodeUi>>({});
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [treeSelected, setTreeSelected] = useState<FlowNode | null>(null);
  const [drawerTab, setDrawerTab] = useState<DrawerTab>('files');
  const [layoutDir, setLayoutDir] = useState<'DOWN' | 'RIGHT'>('DOWN');
  const [nodeDetail, setNodeDetail] = useState<NodeDetail>(() => {
    try {
      const v = window.localStorage.getItem('connor.nodeDetail');
      return v === 'full' || v === 'names' ? v : 'auto';
    } catch {
      return 'auto';
    }
  });
  /** Arrow shape: auto = curves on dense levels (right angles share segments there), right angles elsewhere. */
  const [edgeShape, setEdgeShape] = useState<EdgeShape>(() => {
    try {
      const v = window.localStorage.getItem('connor.edgeShape');
      return v === 'right' || v === 'curved' ? v : 'auto';
    } catch {
      return 'auto';
    }
  });
  const [spacing, setSpacing] = useState<Spacing>(() => {
    try {
      const v = window.localStorage.getItem('connor.spacing');
      return v === 'compact' || v === 'wide' ? v : 'normal';
    } catch {
      return 'normal';
    }
  });
  const [showHierarchyEdges, setShowHierarchyEdges] = useState(false);
  const [showDependencyEdges, setShowDependencyEdges] = useState(true);
  const [showDataFlowEdges, setShowDataFlowEdges] = useState(true);
  const [overviewLayoutData, setOverviewLayoutData] = useState<OverviewLayout | null>(null);
  const [descOpenFor, setDescOpenFor] = useState<string | null>(null);
  const [chatOpen, setChatOpen] = useState(false);
  const [elkPositions, setElkPositions] = useState<Map<string, { x: number; y: number }>>(
    () => new Map(),
  );
  // Side panels: open state and widths are remembered per browser.
  const stored = (key: string, fallback: number) => {
    try {
      const v = Number(window.localStorage.getItem(key));
      return Number.isFinite(v) && v > 0 ? v : fallback;
    } catch {
      return fallback;
    }
  };
  const remember = (key: string, value: string) => {
    try {
      window.localStorage.setItem(key, value);
    } catch {
      // Not remembered in private mode.
    }
  };
  const narrow = typeof window !== 'undefined' && window.innerWidth < 1400;
  const DRAWER_DEFAULT = narrow ? 240 : 288;
  const DOCK_DEFAULT = narrow ? 340 : 384;
  const DRAWER_LIMITS = { min: 180, max: 560, minCanvas: 360 };
  const DOCK_LIMITS = { min: 280, max: 760, minCanvas: 360 };
  const [drawerOpen, setDrawerOpenRaw] = useState(() => stored('connor.drawerOpen', 1) === 1);
  const [dockOpen, setDockOpenRaw] = useState(() => stored('connor.dockOpen', 1) === 1);
  const [drawerW, setDrawerW] = useState(() => stored('connor.drawerW', DRAWER_DEFAULT));
  const [dockW, setDockW] = useState(() => stored('connor.dockW', DOCK_DEFAULT));
  /** Bumps when a panel resize ends, so the chart re-fits once (not on every drag frame). */
  const [panelCommit, setPanelCommit] = useState(0);
  const setDrawerOpen = (next: boolean | ((open: boolean) => boolean)) =>
    setDrawerOpenRaw((open) => {
      const value = typeof next === 'function' ? next(open) : next;
      remember('connor.drawerOpen', value ? '1' : '2');
      return value;
    });
  const setDockOpen = (next: boolean | ((open: boolean) => boolean)) =>
    setDockOpenRaw((open) => {
      const value = typeof next === 'function' ? next(open) : next;
      remember('connor.dockOpen', value ? '1' : '2');
      return value;
    });
  const [rightTab, setRightTab] = useState<RightTab>('queue');
  const [flowInstance, setFlowInstance] = useState<ReactFlowInstance | null>(null);
  const [layoutVersion, setLayoutVersion] = useState(0);
  const [graphMode, setGraphMode] = useState<GraphMode>('components');
  // Positions the user dragged this session. Kept out of state so a drag does not re-run
  // the layout (and re-fit the view); the next layout run still pins them.
  const draggedRef = useRef(new Map<string, { x: number; y: number }>());

  const [savedPositions, setSavedPositions] = useState<Map<string, { x: number; y: number }>>(
    () => new Map(),
  );
  const [traceOrder, setTraceOrder] = useState<string[]>([]);
  /** Edges the active trace walked; `null` when no trace is shown. */
  const [traceEdges, setTraceEdges] = useState<Set<string> | null>(null);
  /** Latest `connor check` result (findings, intents, specs), loaded on demand. */
  const [checkData, setCheckData] = useState<CheckResponse | null>(null);
  const [checking, setChecking] = useState(false);
  const [showViolations, setShowViolations] = useState(false);
  /** Stale overlay: fade the components whose code facts did not change. */
  const [showStale, setShowStale] = useState(false);
  /** `component:flow` of the declared flow drawn on the chart; '' for none. */
  const [selectedFlow, setSelectedFlow] = useState('');
  /** Component roles to show; empty = all. */
  const [roleFilter, setRoleFilter] = useState<Set<string>>(new Set());
  /** Change heat (git); `null` when off. */
  const [heatData, setHeatData] = useState<HeatReport | null>(null);
  /** Graph diff against a base revision; `null` when off. */
  const [diffData, setDiffData] = useState<GraphDiff | null>(null);
  /** Imported runtime trace edges; `null` when off. */
  const [runtimeData, setRuntimeData] = useState<RuntimeReport | null>(null);
  /** Runtime compare: mark runtime edges the specs do not declare in `uses`. */
  const [runtimeCompare, setRuntimeCompare] = useState(false);
  const traceInputRef = useRef<HTMLInputElement>(null);
  const [compareBase, setCompareBase] = useState('HEAD~10');
  const graphModeRef = useRef<GraphMode>('components');

  // Scoped Threads & One-by-One Queue state
  const [threads, setThreads] = useState<ScopedThread[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [chatInput, setChatInput] = useState('');
  const [writePathInput, setWritePathInput] = useState('');
  const [bisectCommentInput, setBisectCommentInput] = useState('');
  const [bisectExpandQuestion, setBisectExpandQuestion] = useState('');

  // Compiled prompt & Injected AGENTS.md preview
  const [compiledPrompt, setCompiledPrompt] = useState('');
  const [injectedFiles, setInjectedFiles] = useState<string[]>([]);

  // Providers, OAuth, Models, Usage
  const [providers, setProviders] = useState<ConnectedProvider[]>([]);
  const [models, setModels] = useState<ModelDescriptor[]>([]);
  const [usageTotals, setUsageTotals] = useState<Record<string, number>>({});
  const [usageLogs, setUsageLogs] = useState<UsageLogEntry[]>([]);
  const [browserOAuth, setBrowserOAuth] = useState<PendingBrowserOAuth | null>(null);
  const [browserPasteCode, setBrowserPasteCode] = useState('');
  const [deviceOAuth, setDeviceOAuth] = useState<PendingDeviceOAuth | null>(null);

  // Node inspector comment draft
  const [nodeCommentDraft, setNodeCommentDraft] = useState('');
  const [busy, setBusy] = useState('');
  const [toasts, setToasts] = useState<Toast[]>([]);
  const toastSeq = useRef(0);
  /** Floating notice; info and warnings fade, errors stay until dismissed. */
  const notify = useCallback((text: string, level: ToastLevel = 'info') => {
    if (!text) return;
    toastSeq.current += 1;
    const id = toastSeq.current;
    setToasts((prev) => pushToast(prev, text, level, id, Date.now()));
  }, []);
  const notifyError = useCallback((e: unknown) => notify(describeError(e), 'error'), [notify]);
  const dismissToast = useCallback((id: number) => setToasts((prev) => prev.filter((t) => t.id !== id)), []);
  // Drop faded notices when the next one expires.
  useEffect(() => {
    const wait = nextExpiry(toasts, Date.now());
    if (wait === null) return;
    const timer = window.setTimeout(() => {
      const now = Date.now();
      setToasts((prev) => prev.filter((t) => !isExpired(t, now)));
    }, wait + 20);
    return () => window.clearTimeout(timer);
  }, [toasts]);
  const [health, setHealth] = useState('');
  const [modelLabel, setModelLabel] = useState('');
  /** The agent's context and settings views render here, in place of the chart. */
  const [agentCenterSlot, setAgentCenterSlot] = useState<HTMLDivElement | null>(null);
  const [agentCenterOpen, setAgentCenterOpen] = useState(false);
  /** 'ok' | 'no-model' | 'down' — the dot next to the graph pill. */
  const [healthState, setHealthState] = useState<'ok' | 'no-model' | 'model-error' | 'auth' | 'down' | ''>('');
  const [modelAnswered, setModelAnswered] = useState(false);
  const [queueModels, setQueueModels] = useState<AgentModels | null>(null);
  const [paneSize, setPaneSize] = useState({ width: 842, height: 770 });
  /** Open right-click menu. */
  const [menu, setMenu] = useState<{ x: number; y: number; title: string; items: MenuItem[] } | null>(null);
  /** Nodes hidden from the canvas with "Hide". */
  const [hiddenIds, setHiddenIds] = useState<Set<string>>(new Set());
  const [chartLimit, setChartLimit] = useState(CHART_PAGE);
  const [revealedIds, setRevealedIds] = useState<Set<string>>(new Set());
  const layoutRun = useRef(0);
  const [preview, setPreview] = useState<FilePreview | null>(null);
  /** Line the center editor should reveal (evidence links). */
  const [revealLine, setRevealLine] = useState<number | null>(null);
  const [agentRequest, setAgentRequest] = useState<AgentScopeRequest | null>(null);
  /** Slash commands (GET /api/commands) for the agent composer and the ⌘K palette. */
  const [commandCatalog, setCommandCatalog] = useState<CommandCatalog | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [agentCommand, setAgentCommand] = useState<AgentCommandRequest | null>(null);
  useEffect(() => {
    api
      .commands()
      .then(setCommandCatalog)
      .catch(() => setCommandCatalog(null));
  }, []);
  // ⌘K / Ctrl+K opens the command palette from anywhere.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== 'k') return;
      e.preventDefault();
      setPaletteOpen((open) => !open);
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  /** A palette pick runs in the Agent panel; one that needs arguments goes to its composer. */
  const runPaletteCommand = (spec: CommandSpec) => {
    const args = needsArgs(spec);
    setPaletteOpen(false);
    setAgentCommand({ line: `/${spec.name}${args ? ' ' : ''}`, run: !args, nonce: Date.now() });
    setRightTab('agent');
    setDockOpen(true);
  };
  const [source, setSource] = useState('repo-static');
  /** Commit the loaded graph was built from; evidence is pinned to it. */
  const [graphCommit, setGraphCommit] = useState('');

  const activeThread = useMemo(
    () => threads.find((t) => t.id === activeThreadId) ?? threads[0] ?? null,
    [threads, activeThreadId],
  );
  const activeScopeFolder = activeThread?.scopeFolder ?? '.';

  // Root shows the component skeleton; every drilled level replaces it with real folder contents.
  const nodes = level.kind === 'root' ? rootNodes : level.nodes;
  const edges = level.kind === 'root' ? rootEdges : level.edges;

  const selected = useMemo(
    () => nodes.find((n) => n.id === selectedId) ?? treeSelected,
    [nodes, selectedId, treeSelected],
  );
  useEffect(() => {
    setPreview(null);
    if (!selected || selected.kind !== 'file') return;
    let cancelled = false;
    api
      .file(selected.folder)
      .then((p) => {
        if (!cancelled) setPreview(p);
      })
      .catch(() => {
        if (!cancelled) setPreview(null);
      });
    return () => {
      cancelled = true;
    };
  }, [selected]);
  const selectedUi = selectedId ? (ui[selectedId] ?? freshUi()) : freshUi();
  // Focus: what the selected node depends on (upstream) and what depends on it
  // (downstream), along dependency edges only (not folder containment).
  const dependencyEdges = useMemo(() => edges.filter((e) => e.kind !== 'contains'), [edges]);
  const impact = useMemo(
    () => (selectedId ? reachable(dependencyEdges, selectedId, 'down') : new Set<string>()),
    [dependencyEdges, selectedId],
  );
  const upstream = useMemo(
    () => (selectedId ? reachable(dependencyEdges, selectedId, 'up') : new Set<string>()),
    [dependencyEdges, selectedId],
  );
  /** Route mode: the start node while waiting for a target click. */
  const [routeFrom, setRouteFrom] = useState<string | null>(null);
  /** Nodes in the box / Cmd-click selection (the primary one is `selectedId`). */
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  /** Edge shown in the Inspector: source and target node ids. */
  const [selectedEdge, setSelectedEdge] = useState<{ from: string; to: string } | null>(null);
  const [helpOpen, setHelpOpen] = useState(false);
  /** Zoom ≥ 1: show every edge label; below that, labels appear on hover/selection. */
  const [labelsOn, setLabelsOn] = useState(false);
  const [routePath, setRoutePath] = useState<string[] | null>(null);
  /** Node under the pointer; on dense levels its edges are highlighted. */
  const [hoverId, setHoverId] = useState<string | null>(null);
  /** Stubs for components outside the drilled folder: `auto` hides them on dense levels. */
  const [outsidePref, setOutsidePref] = useState<OutsidePref>('auto');
  const activeOverlays = [
    (routeFrom || routePath) && 'route',
    roleFilter.size > 0 && 'role',
    selectedFlow && 'flow',
    diffData && 'compare',
    heatData && 'heat',
    runtimeData && 'runtime',
    showViolations && 'violations',
    showStale && graphMode === 'components' && 'stale',
    traceOrder.length > 0 && 'trace',
  ].filter((x): x is string => Boolean(x));
  const routeNodes = useMemo(() => new Set(routePath ?? []), [routePath]);
  const routeEdges = useMemo(() => pathEdgeKeys(routePath ?? []), [routePath]);

  const syncThread = (updated: ScopedThread) => {
    setThreads((prev) => {
      const exists = prev.some((t) => t.id === updated.id);
      return exists ? prev.map((t) => (t.id === updated.id ? updated : t)) : [...prev, updated];
    });
    setActiveThreadId(updated.id);
  };

  const refreshHealth = useCallback(async () => {
    try {
      const h = await api.health();
      setModelLabel(h.model.ok ? h.model.detail : `unavailable: ${h.model.detail}`);
      setModelAnswered(h.model.lastCall === 'ok');
      const failed = h.model.lastCall === 'failed';
      setHealthState(!h.model.ok ? 'no-model' : failed ? 'model-error' : 'ok');
      setHealth(
        !h.model.ok
          ? `Model unavailable (${h.model.detail}) · root: ${h.workspaceRoot}`
          : failed
            ? `Last model call failed: ${h.model.lastError ?? 'unknown error'}`
            : `${h.model.detail}${h.model.lastCall ? '' : ' · no call made yet'} · root: ${h.workspaceRoot}`,
      );
    } catch (e) {
      setHealthState(String(e).includes('(401)') ? 'auth' : 'down');
      setHealth(`Health check failed: ${String(e)}`);
    }
  }, []);

  const refreshUsageAndProviders = useCallback(async () => {
    try {
      const [p, m, u] = await Promise.all([api.providers(), api.models(), api.usage()]);
      setProviders(p);
      setModels(m.models);
      setUsageTotals(u.totals);
      setUsageLogs(u.logs);
    } catch {
      // Non-fatal on startup
    }
    void refreshHealth();
    api.agentModels().then(setQueueModels).catch(() => {});
  }, [refreshHealth]);

  useEffect(() => {
    void refreshHealth();
    const timer = window.setInterval(() => void refreshHealth(), 30000);
    return () => window.clearInterval(timer);
  }, [refreshHealth]);

  useEffect(() => {
    void loadGraphMode('components');

    api
      .threads()
      .then((list) => {
        setThreads(list);
        if (list[0]) setActiveThreadId(list[0].id);
      })
      .catch(() => {});

    void refreshUsageAndProviders();
  }, [refreshUsageAndProviders]);

  useEffect(() => {
    api
      .compile(goal, activeScopeFolder, config)
      .then((res) => {
        setCompiledPrompt(res.prompt);
        setInjectedFiles(res.injectedAgentsFiles);
      })
      .catch(() => {});
  }, [goal, activeScopeFolder, config]);

  const patchUi = (id: string, patch: Partial<NodeUi>) =>
    setUi((prev) => ({ ...prev, [id]: { ...(prev[id] ?? freshUi()), ...patch } }));

  async function loadGraphMode(mode: GraphMode) {
    // Already on this view: nothing to change (and no jump back to the top level).
    if (mode === graphModeRef.current && rootGraph.current.nodes.length > 0) return;
    const place = trail;
    const stay = place.length > 1;
    graphModeRef.current = mode;
    try {
      const [g, saved] = await Promise.all([api.graph(mode), api.layout(mode)]);
      if (graphModeRef.current !== mode) return;
      // Applied with the new graph, so the old nodes are never laid out under the new view.
      setGraphMode(mode);
      setChartLimit(CHART_PAGE);
      setRevealedIds(new Set());
      clearTrace();
      if (!stay) setLevel({ path: '', kind: 'root', nodes: [], edges: [] });
      levelCache.current = {};
      draggedRef.current = new Map();
      setSavedPositions(new Map(Object.entries(saved.positions)));
      rootGraph.current = { nodes: g.nodes, edges: g.edges };
      setRootNodes(g.nodes);
      setRootEdges(g.edges);
      rootDeclared.current = g.declared ?? [];
      setUi((prev) => ({
        ...prev,
        ...Object.fromEntries(g.nodes.map((n) => [n.id, prev[n.id] ?? freshUi()])),
      }));
      if (stay) void goToTrailIndex(place, place.length - 1);
      else setSelectedId(g.nodes.find((n) => n.entry)?.id ?? g.nodes[0]?.id ?? null);
      setSource(`${g.source} · ${g.mode} · ${g.commit.slice(0, 8)}`);
      setGraphCommit(g.commit);
      if (g.warning) notify(g.warning, 'warn');
    } catch (e) {
      notifyError(e);
    }
  }

  /** Runs `connor check` on the server (fast once its code index is cached). */
  async function refreshCheck(): Promise<CheckResponse | null> {
    setChecking(true);
    try {
      const data = await api.check();
      setCheckData(data);
      return data;
    } catch (e) {
      notifyError(e);
      return null;
    } finally {
      setChecking(false);
    }
  }

  function toggleHeat() {
    if (heatData) {
      setHeatData(null);
      return;
    }
    api
      .heat()
      .then((h) => {
        setHeatData(h);
        notify(`Heat: ${h.range}, ${Object.keys(h.components).length} component(s) changed`);
      })
      .catch((e) => notifyError(e));
  }

  /** Posts a `tracing` JSON-lines file and draws the runtime edges it gives. */
  function loadTrace(file: File) {
    setBusy(`Reading ${file.name}…`);
    api
      .runtime(file)
      .then((report) => {
        setRuntimeData(report);
        const compare =
          runtimeCompare && checkData ? runtimeOverlay(report.edges, visibleFolders, checkData.intents) : null;
        notify(runtimeSummary(report, compare), report.edges.length ? 'info' : 'warn');
      })
      .catch((e) => notifyError(e))
      .finally(() => setBusy(''));
  }

  async function toggleRuntimeCompare() {
    if (runtimeCompare) {
      setRuntimeCompare(false);
      return;
    }
    const data = checkData ?? (await refreshCheck());
    if (!data) return;
    setRuntimeCompare(true);
    if (runtimeData) notify(runtimeSummary(runtimeData, runtimeOverlay(runtimeData.edges, visibleFolders, data.intents)));
  }

  function toggleCompare() {
    if (diffData) {
      setDiffData(null);
      return;
    }
    setBusy(`Comparing with ${compareBase}…`);
    api
      .compare(compareBase.trim())
      .then((d) => {
        setDiffData(d);
        notify(
          `vs ${d.base} (${d.baseCommit.slice(0, 8)}): +${d.addedNodes.length} / -${d.removedNodes.length} components` +
            (d.removedNodes.length ? ` (removed: ${d.removedNodes.join(', ')})` : '') +
            `, +${d.addedEdges.length} / -${d.removedEdges.length} dependencies`,
        );
      })
      .catch((e) => notifyError(e))
      .finally(() => setBusy(''));
  }

  async function toggleViolations() {
    if (showViolations) {
      setShowViolations(false);
      return;
    }
    if (await refreshCheck()) setShowViolations(true);
  }

  function clearTrace() {
    setTraceOrder([]);
    setTraceEdges(null);
  }

  async function runTrace(from: string | null = selectedId) {
    if (!from) return;
    try {
      const res = await api.trace(from, graphMode);
      setTraceOrder(res.order);
      setTraceEdges(new Set(res.edges.map(edgeKey)));
      notify(`Trace: ${res.order.length} nodes from ${nodes.find((n) => n.id === from)?.title ?? from}`);
    } catch (e) {
      notifyError(e);
    }
  }

  async function exportArchify() {
    try {
      const data = await api.exportArchify(graphMode);
      const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = `connor-${graphMode}.archify.json`;
      a.click();
      URL.revokeObjectURL(url);
    } catch (e) {
      notifyError(e);
    }
  }

  async function generateGraph() {
    setBusy('Scanning repository & generating scoped brief…');
    setToasts((prev) => prev.filter((t) => t.level !== 'error'));
    try {
      const res = await api.generate(goal, activeScopeFolder, config);
      levelCache.current = {};
      rootGraph.current = { nodes: res.nodes, edges: res.edges };
      setRootNodes(res.nodes);
      setRootEdges(res.edges);
      setUi((prev) => ({
        ...prev,
        ...Object.fromEntries(res.nodes.map((n) => [n.id, prev[n.id] ?? freshUi()])),
      }));
      setSource(res.source);
      if (res.warning) notify(res.warning, 'warn');
      // Stay where the user is; the current level is read again from the new graph.
      if (trail.length > 1) void goToTrailIndex(trail, trail.length - 1);
      await refreshUsageAndProviders();
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function expandNode(node: FlowNode) {
    if ((ui[node.id]?.status ?? 'draft') === 'locked') return;
    setBusy(`Expanding "${node.title}"…`);
    try {
      const res = await api.expand(goal, config, node);
      const fresh = res.nodes.filter((c) => !nodes.some((n) => n.slug === c.slug));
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
    if (!selected) return;
    if (!selectedUi.comments.length) {
      notify(
        `Add a comment on this node first — revision updates only this node and its ${META_FILE}.`,
        'warn',
      );
      return;
    }
    setBusy(`Revising "${selected.title}" & saving ${META_FILE}…`);
    try {
      const res = await api.revise(goal, config, selected, selectedUi.comments);
      const patchNode = (n: FlowNode) =>
        n.id === selected.id ? { ...n, ...res.node, hasConnorFile: true } : n;
      setRootNodes((prev) => prev.map(patchNode));
      setLevel((prev) => ({ ...prev, nodes: prev.nodes.map(patchNode) }));
      patchUi(selected.id, { status: 'draft' });
      setSource(res.source);
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  /** `/bisect` from the agent panel: the scope's queue in the Queue tab; the model adds items when asked or empty. */
  async function openQueueForScope(queue: QueueRequest) {
    try {
      const scoped = await api.createThread(`Scope: ${displayScope(queue.scope)}`, queue.scope, queue.goal);
      syncThread(scoped);
      setRightTab('queue');
      const ask = queueAsk(queue, scoped.reviewQueue.length, displayScope(queue.scope));
      if (!ask) return;
      setBusy('Asking for review items…');
      syncThread(await api.chatTurn(scoped.id, ask, config));
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function openScopedThreadForNode(node: FlowNode) {
    try {
      const thread = await api.createThread(`Scope: ${node.title}`, node.folder, goal);
      syncThread(thread);
      setRightTab('queue');
    } catch (e) {
      notifyError(e);
    }
  }

  async function sendScopedChat(text = chatInput) {
    if (!activeThread || !text.trim()) return;
    setBusy('Running scoped turn…');
    try {
      const updated = await api.chatTurn(
        activeThread.id,
        text.trim(),
        config,
        writePathInput.trim() || undefined,
      );
      syncThread(updated);
      setChatInput('');
      setWritePathInput('');
      await refreshUsageAndProviders();
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function handleWriteApproval(decision: 'allow_once' | 'widen_scope' | 'deny') {
    if (!activeThread) return;
    try {
      const updated = await api.approveWrite(activeThread.id, decision);
      syncThread(updated);
    } catch (e) {
      notifyError(e);
    }
  }

  // Root nodes come from the component scan, which does not count children itself.
  const rootChildCounts = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const n of rootNodes) {
      if (n.parent) counts[n.parent] = (counts[n.parent] ?? 0) + 1;
    }
    return counts;
  }, [rootNodes]);

  // The component overview shows top-level components only; drilling shows one real folder level.
  const allLevelNodes = useMemo(() => {
    if (traceOrder.length > 0) {
      const keep = new Set(traceOrder);
      const traced = nodes.filter((n) => keep.has(n.id));
      if (traced.length > 0) return traced;
    }
    if (level.kind !== 'root') return nodes;
    if (graphMode === 'functions') {
      // Entry points (routes, main), their handlers, and the handlers' direct callees.
      let frontier = new Set(nodes.filter((n) => n.entry).map((n) => n.id));
      const keep = new Set(frontier);
      for (let hop = 0; hop < 2; hop++) {
        const next = new Set<string>();
        for (const e of edges) {
          if (frontier.has(e.from) && !keep.has(e.to)) next.add(e.to);
        }
        next.forEach((id) => keep.add(id));
        frontier = next;
      }
      const shown = nodes.filter((n) => keep.has(n.id));
      return shown.length > 0 ? shown : nodes;
    }
    const top = filterByRole(
      nodes.filter((n) => !n.parent || n.parent === 'root'),
      roleFilter,
    );
    return graphMode === 'components' && !showHierarchyEdges ? withoutIdleRoot(top, edges) : top;
  }, [level.kind, nodes, edges, graphMode, traceOrder, roleFilter, showHierarchyEdges]);
  // Large levels open in sections, so ELK never gets more than it can lay out quickly.
  const shownNodes = useMemo(() => {
    if (traceOrder.length > 0 || allLevelNodes.length <= chartLimit) return allLevelNodes;
    const first = capFunctions(allLevelNodes, edges, chartLimit);
    const shownIds = new Set(first.map((n) => n.id));
    return [...first, ...allLevelNodes.filter((n) => (revealedIds.has(n.id) || revealedIds.has(n.folder)) && !shownIds.has(n.id))];
  }, [allLevelNodes, edges, chartLimit, revealedIds, traceOrder.length]);
  // Every chart level is a grid with routed edges; only an open file has no chart.
  const overview = level.kind !== 'file';
  const card = gridCard(nodeDetail, shownNodes.length);
  const gridColumns = columnsFor(card, layoutDir === 'DOWN' ? paneSize.width : paneSize.height, layoutDir);
  // Dense level: many nodes or edges. Counted before outside stubs are hidden, so hiding
  // them does not switch the dense drawing off.
  const dense = useMemo(() => {
    const ids = new Set(shownNodes.map((n) => n.id));
    const count = edges.filter((e) => e.kind !== 'contains' && ids.has(e.from) && ids.has(e.to)).length;
    return isDense(shownNodes.length, count);
  }, [shownNodes, edges]);
  const edgeType = edgeTypeFor(edgeShape, false);
  const hideOutside = graphMode === 'components' && !showOutside(outsidePref, dense);
  const outsideCount = useMemo(() => shownNodes.filter((n) => n.kind === EXTERNAL_KIND).length, [shownNodes]);
  const visibleNodes = useMemo(
    () =>
      hiddenIds.size === 0 && !hideOutside
        ? shownNodes
        : shownNodes.filter((n) => !hiddenIds.has(n.id) && !(hideOutside && n.kind === EXTERNAL_KIND)),
    [shownNodes, hiddenIds, hideOutside],
  );
  const visibleIds = useMemo(() => new Set(visibleNodes.map((n) => n.id)), [visibleNodes]);

  // Filter visible edges by active layer toggles
  const visibleEdges = useMemo(() => {
    const onPath = traceOrder.length > 0 ? traceEdges : null;
    return keepTraceEdges(edges, onPath).filter((e) => {
      if (!visibleIds.has(e.from) || !visibleIds.has(e.to)) return false;
      if (e.kind === 'contains') return showHierarchyEdges;
      if (e.inferred || e.kind === 'data-flow') return showDataFlowEdges;
      return showDependencyEdges;
    });
  }, [
    edges,
    visibleIds,
    level.kind,
    traceOrder.length,
    traceEdges,
    showHierarchyEdges,
    showDependencyEdges,
    showDataFlowEdges,
  ]);

  // Violations overlay (components view): declared vs real dependencies, per visible node.
  const overlayActive = showViolations && checkData !== null && graphMode === 'components';
  const visibleFolders = useMemo(() => visibleNodes.map((n) => n.folder), [visibleNodes]);
  const overlayEdges = useMemo(
    () => (overlayActive ? violationOverlay(checkData.intents, checkData.diagnostics, visibleFolders, checkData.cycles) : []),
    [overlayActive, checkData, visibleFolders],
  );
  const flowView = useMemo(() => {
    if (!selectedFlow || !checkData || graphMode !== 'components') return null;
    for (const spec of checkData.specs) {
      for (const flow of spec.flows) {
        if (flowKey(spec, flow) === selectedFlow) {
          return flowOverlay(spec, flow, checkData.diagnostics, visibleFolders);
        }
      }
    }
    return null;
  }, [selectedFlow, checkData, graphMode, visibleFolders]);
  const heat = useMemo(
    () => (heatData && graphMode === 'components' ? heatByFolder(heatData.components, visibleFolders) : new Map<string, number>()),
    [heatData, graphMode, visibleFolders],
  );
  const diffView = useMemo(
    () => (diffData && graphMode === 'components' ? compareOverlay(diffData, visibleFolders) : null),
    [diffData, graphMode, visibleFolders],
  );
  const runtimeView = useMemo(
    () =>
      runtimeData && graphMode === 'components'
        ? runtimeOverlay(runtimeData.edges, visibleFolders, runtimeCompare ? (checkData?.intents ?? null) : null)
        : null,
    [runtimeData, runtimeCompare, checkData, graphMode, visibleFolders],
  );
  const folderById = useMemo(() => new Map(nodes.map((n) => [n.id, n.folder])), [nodes]);
  const proposals = useMemo(
    () =>
      graphMode === 'components'
        ? proposalsByVisiblePair(edges, (id) => folderById.get(id), visibleFolders)
        : new Map<string, { from: string; to: string; items: Proposal[] }>(),
    [graphMode, edges, folderById, visibleFolders],
  );
  const findingCounts = useMemo(
    () => (overlayActive ? findingsByFolder(checkData.diagnostics, visibleFolders) : new Map<string, number>()),
    [overlayActive, checkData, visibleFolders],
  );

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

  /** Home: back to the top-level components, nothing selected, whole graph in view. Overlays stay. */
  const flowRef = useRef<ReactFlowInstance | null>(null);
  flowRef.current = flowInstance;
  const paneRef = useRef<HTMLDivElement>(null);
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

  const drillIntoNode = useCallback(
    (node: FlowNode) => {
      if (!canDrill(node)) return;
      setTreeSelected(null);
      if (node.kind === EXTERNAL_KIND) {
        // A stub for an outside component: go to that component's own level.
        const segments = node.folder.split('/');
        const crumbs: TrailEntry[] = segments.map((segment, index) => ({
          path: segments.slice(0, index + 1).join('/'),
          label: segment,
          kind: 'folder',
        }));
        const nextTrail = [ROOT_TRAIL, ...crumbs];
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
      const segments = node.folder.split('/');
      const crumbs: TrailEntry[] = segments.map((segment, index) => {
        const path = segments.slice(0, index + 1).join('/');
        const isLeaf = index === segments.length - 1;
        return {
          path,
          label: segment,
          kind: isLeaf && node.kind === 'file' ? 'file' : 'folder',
        };
      });
      setTreeSelected(node);
      setSelectedId(null);
      setRightTab('inspector');
      const nextTrail = [ROOT_TRAIL, ...crumbs];
      void goToTrailIndex(nextTrail, nextTrail.length - 1);
    },
    [goToTrailIndex],
  );

  /** Opens `path` in the center editor and reveals `line`. */
  const openFileAt = useCallback(
    (path: string, line: number) => {
      const segments = path.split('/');
      const crumbs: TrailEntry[] = segments.map((segment, index) => ({
        path: segments.slice(0, index + 1).join('/'),
        label: segment,
        kind: index === segments.length - 1 ? 'file' : 'folder',
      }));
      const nextTrail = [ROOT_TRAIL, ...crumbs];
      setRevealLine(null);
      void goToTrailIndex(nextTrail, nextTrail.length - 1).then(() => setRevealLine(line));
    },
    [goToTrailIndex],
  );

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
    onSelect: (id) => {
      setSelectedEdge(null);
      setSelectedIds(new Set());
      setTreeSelected(null);
      setSelectedId(id);
      setRightTab('inspector');
    },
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

  async function proposeLinks(node: FlowNode) {
    setBusy(`Asking the model for hidden links from ${node.folder}…`);
    try {
      const r = await api.proposeEdges(node.folder);
      notify(
        `${r.added} new proposal(s) from ${node.folder}` +
          (r.rejected.length ? `; ${r.rejected.length} rejected by the validator` : '') +
          (r.added ? ' — review the dashed amber edges' : ''),
      );
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  /** Stale components of the components view (any drill level shows the same set). */
  const staleList = useMemo(() => (graphMode === 'components' ? staleFolders(rootNodes) : []), [graphMode, rootNodes]);

  /** Asks the model to rewrite the descriptions of `folders` (default: every stale one). */
  async function refreshDescriptions(folders?: string[]) {
    setBusy(folders ? `Refreshing ${folders.join(', ')} with the model…` : `Refreshing ${staleList.length} stale description(s)…`);
    try {
      const summary = refreshSummary(await api.refreshStale(folders));
      notify(summary.text, summary.level);
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  /** Accepts the current code facts of `node` without changing its description. */
  async function markFactsReviewed(node: FlowNode) {
    try {
      await api.approveFacts(node.folder);
      notify(`Marked facts of ${node.folder} as reviewed`);
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    }
  }

  async function decideProposal(p: Proposal, approve: boolean) {
    try {
      await api.decideInferred(p.fromFolder, p.toFolder, p.evidence, approve);
      notify(`${approve ? 'Approved' : 'Rejected'} ${p.fromFolder} → ${p.toFolder}`);
      await loadGraphMode('components');
    } catch (e) {
      notifyError(e);
    }
  }

  const copyText = (text: string) => {
    void navigator.clipboard?.writeText(text).catch(() => {});
    notify(`Copied ${text}`);
  };

  const nodeMenu = (node: FlowNode): MenuItem[] => {
    const isFolder = node.kind === 'folder';
    const isFile = node.kind === 'file';
    const connorFile = (name: string) => componentFile(node.folder, name);
    return [
      { label: isFile ? 'Open file' : 'Drill in', disabled: !canDrill(node), onSelect: () => openCard(node) },
      {
        label: 'Agent here',
        onSelect: () => {
          setAgentRequest({ scope: scopeForNode(node), goal, nonce: Date.now() });
          setRightTab('agent');
        },
      },
      { label: 'Agent with this node…', onSelect: () => askAgent([node.id]) },
      { separator: true },
      {
        label: 'Trace from here',
        disabled: graphMode === 'files' || !traceable(node),
        onSelect: () => {
          setSelectedId(node.id);
          void runTrace(node.id);
        },
      },
      {
        label: 'Route to…',
        hint: 'Then click the target node',
        onSelect: () => {
          setRoutePath(null);
          setRouteFrom(node.id);
          notify('Route: click the target node.');
        },
      },
      {
        label: 'Focus (up / downstream)',
        onSelect: () => {
          setSelectedEdge(null);
          setSelectedId(node.id);
        },
      },
      {
        label: 'Show evidence',
        disabled: !isFolder,
        onSelect: () => {
          setSelectedEdge(null);
          setSelectedId(node.id);
          setRightTab('inspector');
        },
      },
      { separator: true },
      { label: `Open ${META_FILE}`, disabled: !isFolder || !node.hasConnorFile, onSelect: () => openFileAt(connorFile(META_FILE), 1) },
      { label: `Open ${SPEC_FILE}`, disabled: !isFolder || !node.hasConnorFile, onSelect: () => openFileAt(connorFile(SPEC_FILE), 1) },
      { label: 'Copy path', onSelect: () => copyText(node.folder) },
      {
        label: 'Propose hidden links (model)',
        hint: 'Ask the model for links the code index cannot see; you review each one',
        disabled: !isFolder || graphMode !== 'components',
        onSelect: () => void proposeLinks(node),
      },
      {
        label: 'Refresh description (model)',
        hint: node.stale ? `Stale: ${node.staleReason ?? 'facts changed'}` : 'Rewrite the description from the current code; saved as draft',
        disabled: !isFolder || graphMode !== 'components',
        onSelect: () => void refreshDescriptions([node.folder]),
      },
      {
        label: 'Mark facts as reviewed',
        hint: 'The description still matches the code; clear the stale badge',
        disabled: !isFolder || graphMode !== 'components',
        onSelect: () => void markFactsReviewed(node),
      },
      { separator: true },
      { label: 'Hide', onSelect: () => setHiddenIds((prev) => new Set(prev).add(node.id)) },
    ];
  };

  /** Opens the Agent tab asking whether to start a new thread or continue one, with the
   * selection (nodes, and edges between them or `extra`) as context. */
  const askAgent = (ids: string[], extra: { from: string; to: string }[] = []) => {
    const folders = nodes.filter((n) => ids.includes(n.id)).map(scopeForNode);
    setAgentRequest({
      scope: commonFolder(folders),
      goal,
      nonce: Date.now(),
      context: selectionContext(nodes, edges, ids, extra),
      ask: true,
    });
    setRightTab('agent');
  };

  const selectionMenu = (ids: string[]): MenuItem[] => {
    const picked = nodes.filter((n) => ids.includes(n.id));
    const folders = picked.map((n) => n.folder);
    const dependencyEdges = visibleEdges.filter((e) => e.kind !== 'contains');
    return [
      { label: 'Agent with this selection…', onSelect: () => askAgent(ids) },
      {
        label: 'Route between the two',
        disabled: picked.length !== 2,
        onSelect: () => {
          const [a, b] = picked;
          const path = shortestPath(dependencyEdges, a!.id, b!.id) ?? shortestPath(dependencyEdges, b!.id, a!.id);
          setRoutePath(path);
          notify(path ? `Route: ${path.length - 1} hop(s)` : 'No route between those nodes.');
        },
      },
      {
        label: `Agent on common folder (${commonFolder(folders)})`,
        onSelect: () => {
          setAgentRequest({ scope: commonFolder(folders), goal, nonce: Date.now() });
          setRightTab('agent');
        },
      },
      { label: 'Copy paths', onSelect: () => copyText(folders.join('\n')) },
      { separator: true },
      {
        label: `Hide ${picked.length} nodes`,
        onSelect: () => {
          setHiddenIds((prev) => new Set([...prev, ...ids]));
          setSelectedIds(new Set());
        },
      },
    ];
  };

  /** Shows one edge in the inspector; clears node and tree selection so the inspector shows it. */
  const selectEdge = (from: string, to: string) => {
    setSelectedId(null);
    setSelectedIds(new Set());
    setTreeSelected(null);
    setSelectedEdge({ from, to });
    setRightTab('inspector');
  };

  const edgeMenu = (from: string, to: string): MenuItem[] => {
    const evidence = edgeDetails(edges, from, to).evidence;
    return [
      { label: 'Agent with this edge…', onSelect: () => askAgent([from, to], [{ from, to }]) },
      {
        label: 'Show edge details',
        onSelect: () => selectEdge(from, to),
      },
      {
        label: evidence[0] ? `Open ${evidence[0].file}${evidence[0].line !== null ? `:${evidence[0].line}` : ''}` : 'Open source line',
        disabled: !evidence[0],
        onSelect: () => openFileAt(evidence[0]!.file, evidence[0]!.line ?? 1),
      },
    ];
  };

  const canvasMenu = (): MenuItem[] => [
    { label: 'Arrange', onSelect: () => void runElkLayout() },
    { label: 'Reset positions', hint: 'Forget moved nodes and lay out fresh', onSelect: () => void resetPositions() },
    { label: 'Fit view', onSelect: () => void flowInstance?.fitView({ padding: 0.18, maxZoom: 1.15, duration: 250 }) },
    { separator: true },
    { label: `${showViolations ? 'Hide' : 'Show'} violations`, disabled: graphMode !== 'components', onSelect: () => void toggleViolations() },
    { label: `${heatData ? 'Hide' : 'Show'} change heat`, disabled: graphMode !== 'components', onSelect: toggleHeat },
    { label: `${diffData ? 'Hide' : 'Show'} compare with ${compareBase}`, disabled: graphMode !== 'components', onSelect: toggleCompare },
    { label: `Refresh stale (${staleList.length})`, disabled: staleList.length === 0, onSelect: () => void refreshDescriptions() },
    { separator: true },
    { label: 'Export for archify (JSON)', hint: 'Graph as archify JSON for the archify diagram tool', onSelect: () => void exportArchify() },
    { label: `Show ${hiddenIds.size} hidden node(s)`, disabled: hiddenIds.size === 0, onSelect: () => setHiddenIds(new Set()) },
  ];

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

  const pinLevel = `${graphMode}:${level.path}`;
  const runElkLayout = useCallback(async () => {
    if (visibleNodes.length === 0) return;
    const layoutEdges =
      visibleEdges.length > 0
        ? visibleEdges
        : edges.filter((e) => visibleIds.has(e.from) && visibleIds.has(e.to));
    if (!overview) return;
    // A newer layout (level change, resize) wins over one still running.
    const run = ++layoutRun.current;
    const laidOut = await layoutChart(visibleNodes, layoutEdges, {
      spacing,
      direction: layoutDir,
      card,
      columns: gridColumns,
      base: level.path,
      pane: paneSize,
      isStale: () => run !== layoutRun.current,
    });
    if (run !== layoutRun.current) return;
    const moved = loadOverviewPins(pinLevel);
    setOverviewLayoutData(laidOut);
    setElkPositions(new Map([...laidOut.positions].map(([id, p]) => [id, moved.get(id) ?? p])));
    setLayoutVersion((v) => v + 1);
  }, [visibleNodes, visibleEdges, edges, visibleIds, layoutDir, spacing, overview, gridColumns, level.path, card, paneSize, pinLevel]);

  useEffect(() => {
    runElkLayout().catch((e) => notifyError(e));
  }, [runElkLayout]);

  // The chart follows its pane: window resizes re-flow the grid and fit again.
  useEffect(() => {
    const pane = paneRef.current;
    if (!pane) return;
    let timer = 0;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        const { width, height } = entry.contentRect;
        setPaneSize((prev) => (Math.abs(prev.width - width) < 2 && Math.abs(prev.height - height) < 2 ? prev : { width, height }));
        setPanelCommit((n) => n + 1);
      }, 150);
    });
    observer.observe(pane);
    return () => {
      window.clearTimeout(timer);
      observer.disconnect();
    };
  }, [overview, flowInstance]);

  // Re-fit the viewport after each ELK pass, but not after manual node drags.
  useEffect(() => {
    if (!flowInstance || layoutVersion === 0) return;
    const timer = window.setTimeout(() => fitChartRef.current(250), 80);
    return () => window.clearTimeout(timer);
  }, [flowInstance, layoutVersion]);

  // The drawer docks beside the canvas, so re-fit the graph when its width changes.
  useEffect(() => {
    if (!flowInstance) return;
    const timer = window.setTimeout(() => fitChartRef.current(200), 220);
    return () => window.clearTimeout(timer);
  }, [flowInstance, drawerOpen, dockOpen, panelCommit]);

  const baseEdges = (
    overlayActive || flowView || diffView || runtimeView ? visibleEdges.filter((e) => e.kind === 'contains') : visibleEdges
  ).filter((e) => e.kind !== 'proposed');
  // Dense levels: one edge per connected pair, and only the hovered (else selected) node's
  // own edges drawn strong, with labels; everything else faint.
  const drawnEdges: BundledEdge[] = bundleEdges(baseEdges);
  const depEdges = drawnEdges.filter((e) => e.kind !== 'contains');
  const nodeDegrees = degrees(depEdges);
  const focusId = [hoverId, selectedId].find((id) => id !== null && visibleIds.has(id)) ?? null;
  const focus = focusId ? neighborhood(depEdges, focusId) : null;
  fitChartRef.current = (duration) => {
    const flow = flowRef.current;
    if (!flow) return;
    const pane = paneRef.current?.getBoundingClientRect();
    const ids = visibleNodes.map((n) => n.id);
    if (!pane) {
      void flow.fitView({ padding: 0.18, maxZoom: 1.15, duration });
      return;
    }
    const boxes = ids.flatMap((id) => {
      const p = elkPositions.get(id);
      return p ? [{ id, ...p, width: card.width, height: card.height }] : [];
    });
    const weights = new Map([...nodeDegrees].map(([id, d]) => [id, d.in + d.out]));
    const minZoom = readableZoom(card.titlePx);
    const view = { width: (pane.width - 72) / minZoom, height: (pane.height - 32) / minZoom };
    const part = readableWindow(boxes, weights, view);
    void flow.fitView({
      // The left inset keeps cards clear of the zoom buttons.
      padding: { top: '16px', right: '16px', bottom: '16px', left: '56px' },
      minZoom,
      maxZoom: 1.15,
      duration,
      ...(part ? { nodes: part.map((id) => ({ id })) } : {}),
    });
  };

  const frameNodes: Node[] = overview && overviewLayoutData?.grouped
    ? frameBoxes(visibleNodes.flatMap((n) => {
        const p = elkPositions.get(n.id);
        return p ? [{ folder: n.folder, ...p }] : [];
      }), { card, base: level.path }).map((f) => ({
        id: f.id,
        type: 'frame',
        position: { x: f.x, y: f.y },
        style: { width: f.width, height: f.height },
        width: f.width,
        height: f.height,
        data: { label: f.label },
        selectable: false,
        draggable: false,
        focusable: false,
        zIndex: -1,
      }))
    : [];
  const routedPoints = (e: BundledEdge) => {
    if (!overviewLayoutData || edgeType !== 'smoothstep') return undefined;
    const atLayout = (id: string) => {
      const a = elkPositions.get(id);
      const b = overviewLayoutData.positions.get(id);
      return a && b && a.x === b.x && a.y === b.y;
    };
    return atLayout(e.from) && atLayout(e.to) ? overviewLayoutData.routes.get(edgeKey(e)) : undefined;
  };
  const cardNodes: Node[] = visibleNodes.map((n) => {
    const u = ui[n.id] ?? freshUi();
    const elkPos = elkPositions.get(n.id);
    return {
      id: n.id,
      type: 'brief',
      position: elkPos ?? { x: n.x, y: n.y },
      selected: n.id === selectedId || selectedIds.has(n.id),
      className: n.id === searchReveal.hit ? 'search-hit' : undefined,
      measured: { width: card.width, height: card.height },
      data: {
        title: n.title,
        folder: n.folder,
        oneLiner: n.oneLiner,
        kind: n.kind ?? 'folder',
        line: n.line ?? null,
        language: n.language ?? null,
        status: u.status,
        hasAgentsMd: n.hasAgentsMd,
        hasConnorFile: n.hasConnorFile,
        childCount: n.childCount || rootChildCounts[n.slug] || 0,
        commentCount: u.comments.length,
        impacted: focus?.outgoing.has(n.id) ?? false,
        upstream: focus?.incoming.has(n.id) ?? false,
        onRoute: routeNodes.has(n.id),
        stale: graphMode === 'components' && n.stale,
        staleReason: n.staleReason ?? null,
        dimmed: (graphMode === 'components' && dimmedForStale(n, showStale)) || (dense && focus !== null && !focus.nodes.has(n.id)) || (searchDim !== null && !searchDim.has(n.id)),
        dense: nodeDetail !== 'full',
        cardSize: { width: card.width, height: card.height },
        fanIn: nodeDegrees.get(n.id)?.in ?? 0,
        fanOut: nodeDegrees.get(n.id)?.out ?? 0,
        findings: findingCounts.get(n.folder) ?? 0,
        heat: heat.get(n.folder) ?? 0,
        added: diffView?.addedNodes.has(n.folder) ?? false,
        inFlow: flowView?.nodes.has(n.folder) ?? false,
        direction: layoutDir,
        detail: nodeDetail,
        onDrillIn: () => openCard(n),
      },
    };
  });

  const hullNodes = cycleHullNodes(overlayActive ? checkData.cycles : [], cardNodes, card);
  const rfNodes: Node[] = [...frameNodes, ...hullNodes, ...cardNodes];
  const countWord = graphMode === 'functions' ? 'functions' : graphMode === 'files' ? 'items' : level.kind === 'root' ? 'components' : 'parts';
  const capped = overview && traceOrder.length === 0 && allLevelNodes.length > shownNodes.length;
  const canShowMore = capped && chartLimit < CHART_MAX;
  const footText = !overview
    ? level.path
    : `${visibleNodes.length}${capped ? ` of ${allLevelNodes.length}` : ''} ${countWord} · ${depEdges.length} links${level.kind === 'root' ? '' : ` · ${level.path}`}${capped && !canShowMore ? ' · search finds the rest' : ''}`;
  const levelOwner = level.kind === 'root' || graphMode !== 'components' ? null : ownerComponent(rootNodes, level.path);
  const traceable = (node: FlowNode | null | undefined) => Boolean(node && rootNodes.some((n) => n.id === node.id));
  const noSubComponents = levelOwner !== null && level.kind === 'folder' && childComponents(rootNodes, level.path).length === 0;
  const openFileSelected = (node: FlowNode) => node.kind === 'file' && level.kind === 'file' && level.path === node.folder;

  const nodeIdByFolder = new Map(visibleNodes.map((n) => [n.folder, n.id]));
  const overlayRfEdges: Edge[] = overlayEdges.flatMap((o) => {
    const source = nodeIdByFolder.get(o.from);
    const target = nodeIdByFolder.get(o.to);
    if (!source || !target) return [];
    const style = OVERLAY_STYLE[o.status];
    return [
      {
        id: `overlay-${o.from}-${o.to}`,
        source,
        target,
        label: o.pairs.length > 1 ? `${o.status} ×${o.pairs.length}` : o.status,
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: style.color },
        style: { stroke: style.color, strokeWidth: style.width, strokeDasharray: style.dash },
        className: `overlay-edge overlay-${o.status}`,
      },
    ];
  });

  const rfEdges: Edge[] = drawnEdges.map((e, i) => denseEdge(e, i));
  function denseEdge(e: BundledEdge, i: number): Edge {
    const onRoute = routeEdges.has(edgeKey(e));
    const out = focusId !== null && e.from === focusId;
    const inc = focusId !== null && e.to === focusId;
    const strong = onRoute || out || inc;
    const points = routedPoints(e);
    const color = onRoute ? 'var(--edge-route)' : out ? 'var(--accent)' : inc ? 'var(--edge-in)' : 'var(--edge-idle)';
    return {
      id: `${e.from}-${e.to}-${i}`,
      source: e.from,
      target: e.to,
      label: bundleLabel(e),
      type: points ? 'routed' : edgeType,
      data: points ? { points } : undefined,
      animated: onRoute,
      // Under the cards: routes never cross one, and a card must keep its clicks.
      zIndex: 0,
      markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12, color },
      style: {
        stroke: color,
        strokeWidth: strong ? 2 : 1,
        opacity: strong ? 1 : focusId !== null ? (dense ? 0.12 : 0.6) : dense ? 0.35 : 0.8,
        strokeDasharray: e.inferred ? '5 4' : e.kind === 'uses' ? '2 4' : undefined,
      },
      // Labels on hover only: the gaps between cards are too narrow for them.
      className: 'edge-faint',
    };
  }
  const flowRfEdges: Edge[] = (flowView?.edges ?? []).flatMap((f, i) => {
    const source = nodeIdByFolder.get(f.from);
    const target = nodeIdByFolder.get(f.to);
    if (!source || !target) return [];
    const color = f.open ? 'var(--danger)' : 'var(--accent)';
    return [
      {
        id: `flow-${i}-${f.from}-${f.to}`,
        source,
        target,
        label: f.open ? `${f.label} (no code)` : f.label,
        type: edgeType,
        animated: !f.open,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color },
        style: { stroke: color, strokeWidth: 2.2, strokeDasharray: f.open ? '6 4' : undefined },
        className: 'flow-edge',
      },
    ];
  });
  const diffRfEdges: Edge[] = (diffView?.edges ?? []).flatMap((d) => {
    const source = nodeIdByFolder.get(d.from);
    const target = nodeIdByFolder.get(d.to);
    if (!source || !target) return [];
    const color = d.change === 'added' ? 'var(--ok)' : 'var(--danger)';
    return [
      {
        id: `diff-${d.from}-${d.to}`,
        source,
        target,
        label: d.change,
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color },
        style: { stroke: color, strokeWidth: 2.2, strokeDasharray: d.change === 'removed' ? '6 4' : undefined },
        className: 'diff-edge',
      },
    ];
  });
  const runtimeRfEdges: Edge[] = (runtimeView ?? []).flatMap((r) => {
    const source = nodeIdByFolder.get(r.from);
    const target = nodeIdByFolder.get(r.to);
    if (!source || !target) return [];
    const style = runtimeEdgeStyle(r);
    return [
      {
        id: `runtime-${r.from}-${r.to}`,
        source,
        target,
        label: runtimeEdgeLabel(r),
        ariaLabel: runtimeEdgeTitle(r),
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: style.color },
        style: { stroke: style.color, strokeWidth: style.width, strokeDasharray: style.dash },
        className: `runtime-edge${r.undeclared.length ? ' runtime-undeclared' : ''}`,
      },
    ];
  });
  const proposalRfEdges: Edge[] = [...proposals.values()].flatMap((g) => {
    const source = nodeIdByFolder.get(g.from);
    const target = nodeIdByFolder.get(g.to);
    if (!source || !target) return [];
    return [
      {
        id: `proposal-${g.from}-${g.to}`,
        source,
        target,
        label: g.items.length > 1 ? `proposed ×${g.items.length}` : 'proposed',
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: 'var(--edge-proposal)' },
        style: { stroke: 'var(--edge-proposal)', strokeWidth: 1.8, strokeDasharray: '3 4' },
        className: 'proposal-edge',
      },
    ];
  });
  const canvasEdges: Edge[] = [...rfEdges, ...overlayRfEdges, ...flowRfEdges, ...diffRfEdges, ...runtimeRfEdges, ...proposalRfEdges].map(
    (e) =>
      selectedEdge && e.source === selectedEdge.from && e.target === selectedEdge.to
        ? {
            ...e,
            zIndex: 1000,
            className: `${e.className ?? ''} edge-selected`.trim(),
            style: { ...e.style, stroke: 'var(--select)', strokeWidth: 3 },
            markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: 'var(--select)' },
          }
        : e,
  );

  const currentReviewItem = useMemo(() => {
    if (!activeThread || activeThread.reviewQueue.length === 0) return null;
    const idx = Math.min(activeThread.activeItemIndex, activeThread.reviewQueue.length - 1);
    return {
      item: activeThread.reviewQueue[idx]!,
      index: idx,
      total: activeThread.reviewQueue.length,
    };
  }, [activeThread]);

  const toggle = (kind: 'rules' | 'skills' | 'hooks', id: string, on: boolean) =>
    setConfig((c) => ({ ...c, [kind]: on ? [...c[kind], id] : c[kind].filter((x) => x !== id) }));

  const toggleGroup = (
    title: string,
    sub: string,
    defs: ToggleDef[],
    kind: 'rules' | 'skills' | 'hooks',
  ) => (
    <section className="toggle-group">
      <h3>
        {title} <span>{sub}</span>
      </h3>
      {defs.map((d) => {
        const on = config[kind].includes(d.id);
        return (
          <label key={d.id} className="toggle">
            <input
              type="checkbox"
              checked={on}
              onChange={(e) => toggle(kind, d.id, e.target.checked)}
            />
            <span>
              <b>{d.label}</b>
              <small>{d.desc}</small>
            </span>
          </label>
        );
      })}
    </section>
  );



  const reviewAsk = activeThread && (
    <div className="review-ask">
      <label className="field">
        <span>Goal</span>
        <textarea
          rows={3}
          value={goal}
          placeholder="Check how connor-backend handles out-of-scope writes"
          onChange={(e) => setGoal(e.target.value)}
        />
      </label>
      <div className="field-row review-ask-row">
        <label className="field">
          <span>Source</span>
          <Select<HarnessConfig['source']>
            value={config.source}
            aria-label="Source"
            options={[
              { value: 'model', label: 'Live model' },
              { value: 'mock', label: 'Deterministic' },
            ]}
            onChange={(source) => setConfig((c) => ({ ...c, source }))}
          />
        </label>
        <label className="field">
          <span>Model</span>
          <Select
            value={config.model ? modelKey(config.model) : ''}
            aria-label="Model"
            disabled={config.source !== 'model'}
            title="The server default is set with CONNOR_PROVIDER / CONNOR_MODEL"
            options={[
              { value: '', label: serverModelLabel(modelLabel) || 'Server default' },
              ...(queueModels?.available ?? [])
                .filter((m) => !queueModels?.default || !sameModel(m, queueModels.default))
                .map((m) => ({ value: modelKey(m), label: m.label || m.model })),
            ]}
            onChange={(key) => setConfig((c) => ({ ...c, model: parseModelKey(key) ?? undefined }))}
          />
        </label>
      </div>
      <button className="primary review-generate" disabled={!goal.trim() || Boolean(busy)} onClick={() => void sendScopedChat(goal)}>
        Generate review items
      </button>
    </div>
  );

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand">
          <span className="logo">◈</span>
          <span>Connor</span>
          <span className="brand-sep" aria-hidden="true">/</span>
          <button
            className="scope-switch"
            title="Change scope: open the Threads panel"
            onClick={() => {
              setActiveTab('workspace');
              setDrawerOpen(true);
              setDrawerTab('threads');
            }}
          >
            {displayScope(activeScopeFolder)}
            <Icon name="chevronDown" size={11} />
          </button>
        </div>
        <nav className="nav-tabs">
          <button className={activeTab === 'workspace' ? 'active' : ''} onClick={() => setActiveTab('workspace')}>
            Workspace
          </button>
          <button
            className={activeTab === 'providers' ? 'active' : ''}
            onClick={() => {
              setActiveTab('providers');
              void refreshUsageAndProviders();
            }}
          >
            Providers
          </button>
          <button
            className={activeTab === 'usage' ? 'active' : ''}
            onClick={() => {
              setActiveTab('usage');
              void refreshUsageAndProviders();
            }}
          >
            Usage
          </button>
          <button className={activeTab === 'settings' ? 'active' : ''} onClick={() => setActiveTab('settings')}>
            Rules
          </button>
        </nav>
        <div className="actions">
          <span className={`status-item${healthState === 'down' || healthState === 'auth' || healthState === 'model-error' ? ' bad' : healthState === 'no-model' ? ' warn' : ''}`} title={health || 'Checking health…'}>
            <span className={`health${healthState === 'down' || healthState === 'auth' || healthState === 'model-error' ? ' bad' : healthState === 'no-model' ? ' warn' : ''}`} />
            {healthState === 'down' ? 'Server down' : healthState === 'auth' ? 'Not signed in' : healthState === 'no-model' ? 'No model' : healthState === 'model-error' ? 'Model error' : healthState === 'ok' ? (modelAnswered ? 'Model ready' : 'Model set') : 'Checking…'}
          </span>
          {healthState !== 'auth' && healthState !== 'down' && (
            <span className="badge" title={`Graph data: ${source} (repo-static = folder scan, +scip = code index)`}>
              {source.includes('scip') ? 'Code index ready' : 'Folder scan only'}
            </span>
          )}
          {graphCommit && <span className="badge mono">{graphCommit.slice(0, 8)}</span>}
        </div>
      </header>

      {activeTab !== 'workspace' && (
        <ToastStack toasts={toasts} busy={busy} onDismiss={dismissToast} placement="page" />
      )}

      {paletteOpen && (
        <CommandPalette commands={commandCatalog?.commands ?? []} onRun={runPaletteCommand} onClose={() => setPaletteOpen(false)} />
      )}

      {activeTab === 'workspace' && (
        <main
          className={`workspace${drawerOpen ? ' with-drawer' : ''}`}
          style={{
            gridTemplateColumns: `${drawerOpen ? `${drawerW}px ` : ''}minmax(0, 1fr)${dockOpen ? ` ${dockW}px` : ''}`,
          }}
        >
          <aside className={`drawer${drawerOpen ? ' open' : ''}`}>
            {drawerOpen && (
              <Resizer
                side="left"
                width={drawerW}
                label="Resize the left panel"
                onResize={(w) => setDrawerW(clampWidth(w, DRAWER_LIMITS, window.innerWidth, dockOpen ? dockW : 0))}
                onCommit={() => {
                  remember('connor.drawerW', String(drawerW));
                  setPanelCommit((n) => n + 1);
                }}
                onReset={() => {
                  setDrawerW(DRAWER_DEFAULT);
                  remember('connor.drawerW', String(DRAWER_DEFAULT));
                  setPanelCommit((n) => n + 1);
                }}
              />
            )}
            <div className="drawer-head">
              <div className="drawer-tabs">
                <button
                  className={drawerTab === 'files' ? 'active' : ''}
                  onClick={() => setDrawerTab('files')}
                >
                  Files
                </button>
                <button
                  className={drawerTab === 'threads' ? 'active' : ''}
                  onClick={() => setDrawerTab('threads')}
                >
                  Threads
                  <span className="tab-count">{threads.length}</span>
                </button>
              </div>
              <button className="icon ghost" onClick={() => setDrawerOpen(false)} aria-label="Close">
                ×
              </button>
            </div>

            <div className={`drawer-body${drawerTab === 'files' ? ' flush' : ''}`}>
              {drawerTab === 'files' && (
                <FileTree activePath={level.path} onOpen={openFromTree} />
              )}

              {drawerTab === 'threads' && (
                <>
                  <div className="stack">
                    {threads.map((t) => (
                      <button
                        key={t.id}
                        className={`thread-item${t.id === activeThread?.id ? ' active' : ''}`}
                        onClick={() => {
                          setActiveThreadId(t.id);
                          setDrawerOpen(false);
                        }}
                      >
                        <span className="thread-title">{t.title}</span>
                        <span className="thread-meta">
                          {displayScope(t.scopeFolder)} · {t.reviewQueue.length} items
                        </span>
                      </button>
                    ))}
                    {threads.length === 0 && (
                      <p className="empty">
                        No threads yet. Select a folder or file and pin a scoped thread.
                      </p>
                    )}
                  </div>

                  <section className="drawer-section">
                    <h3>Injected system prompt</h3>
                    <p className="note">Rebuilt every turn, never stored in chat history</p>
                    <div className="chips">
                      {injectedFiles.map((f) => (
                        <span key={f} className="pill on">
                          {f}
                        </span>
                      ))}
                      {injectedFiles.length === 0 && (
                        <span className="note">No AGENTS.md in chain</span>
                      )}
                    </div>
                    <details className="disclosure">
                      <summary>Preview prompt</summary>
                      <pre>{compiledPrompt}</pre>
                    </details>
                  </section>
                </>
              )}

            </div>
          </aside>

          <section className="canvas-col">
            <div className="canvas-toolbar">
              <div className="toolbar-group toolbar-nav">
                <button
                  className={`icon ghost${drawerOpen ? ' on' : ''}`}
                  onClick={() => setDrawerOpen((open) => !open)}
                  title={drawerOpen ? 'Hide the left panel (files, threads, rules)' : 'Show the left panel'}
                  aria-label="Toggle sidebar"
                >
                  <Icon name="panelLeft" />
                </button>
                <nav className="crumbs" aria-label="Breadcrumb">
                  <button
                    className={`crumb crumb-home${trail.length === 1 ? ' active' : ''}`}
                    title="Home: top-level components, clear the selection and fit the view"
                    aria-label="Home"
                    onClick={goHome}
                  >
                    <Icon name="home" />
                  </button>
                  {trail.length > 3 && <span className="crumb-sep">› …</span>}
                  {trail.map((entry, index) => {
                    if (index === 0 || (trail.length > 3 && index < trail.length - 2)) return null;
                    const isLast = index === trail.length - 1;
                    return (
                      <span key={`${entry.path}-${index}`} className="crumb-slot">
                        <span className="crumb-sep">›</span>
                        <button
                          className={`crumb${isLast ? ' active' : ' current-path'}`}
                          title={entry.path}
                          onClick={() => void goToTrailIndex(trail, index)}
                        >
                          {entry.label}
                        </button>
                      </span>
                    );
                  })}
                </nav>
                {trail.length === 1 && <span className="crumb-root wide-only">{graphMode === 'files' ? 'Files' : graphMode === 'functions' ? 'Functions' : 'Components'}</span>}
                {selected && canDrill(selected) && !openFileSelected(selected) && (
                  <button
                    className="drill"
                    title={openLabel(selected)}
                    aria-label={openLabel(selected)}
                    onClick={() => openCard(selected)}
                  >
                    <Icon name="drill" />
                    <span className="wide-only">{openLabel(selected)}</span>
                  </button>
                )}
              </div>

              <div className={`toolbar-group toolbar-tools${overview && !agentCenterOpen ? '' : ' chart-off'}`}>
                <ChartSearch
                  levelNodes={visibleNodes}
                  components={searchComponents}
                  enabled={!agentCenterOpen && level.kind !== 'file'}
                  onQuery={setSearchQuery}
                  onPick={pickSearchResult}
                />
                <Select<GraphMode>
                  className="graph-select"
                  value={graphMode}
                  aria-label="Graph view"
                  options={[
                    { value: 'files', label: 'Files' },
                    { value: 'functions', label: 'Functions' },
                    { value: 'components', label: 'Components' },
                  ]}
                  onChange={(m) => void loadGraphMode(m)}
                />
                <div className="seg graph-seg" role="group" aria-label="Graph view">
                  {(['files', 'functions', 'components'] as GraphMode[]).map((m) => (
                    <button
                      key={m}
                      className={graphMode === m ? 'on' : ''}
                      onClick={() => void loadGraphMode(m)}
                    >
                      {m === 'files' ? 'Files' : m === 'functions' ? 'Functions' : 'Components'}
                    </button>
                  ))}
                </div>
                <Popover label="Layers" title="Edge layers">
                  <div className="seg" role="group" aria-label="Edge layers">
                    <button
                      className={showDependencyEdges ? 'on' : ''}
                      aria-pressed={showDependencyEdges}
                      onClick={() => setShowDependencyEdges((v) => !v)}
                    >
                      Deps
                    </button>
                    <button
                      className={showDataFlowEdges ? 'on' : ''}
                      aria-pressed={showDataFlowEdges}
                      onClick={() => setShowDataFlowEdges((v) => !v)}
                    >
                      Data
                    </button>
                    <button
                      className={showHierarchyEdges ? 'on' : ''}
                      aria-pressed={showHierarchyEdges}
                      onClick={() => setShowHierarchyEdges((v) => !v)}
                    >
                      Tree
                    </button>
                  </div>
                </Popover>
                <Popover
                  label={activeOverlays.length ? `Overlays · ${activeOverlays.length}` : 'Overlays'}
                  title={activeOverlays.length ? `Overlays on: ${activeOverlays.join(', ')}` : 'Overlays'}
                  on={activeOverlays.length > 0}
                  className="overlays"
                >
                  <div className="overlay-grid">
                    <span className="overlay-label">Route</span>
                    <div className="overlay-row">
                      <button
                        className={routeFrom ? 'on' : ''}
                        disabled={!selectedId && !routeFrom}
                        title="Highlight the shortest dependency route from the selected node to the next node you click"
                        onClick={() => {
                          if (routeFrom) {
                            setRouteFrom(null);
                            return;
                          }
                          setRoutePath(null);
                          setRouteFrom(selectedId);
                          notify('Route: click the target node.');
                        }}
                      >
                        {routeFrom ? 'Pick target…' : 'Route'}
                      </button>
                      {routePath && <button onClick={() => setRoutePath(null)}>Clear route</button>}
                    </div>

                    <span className="overlay-label">Role</span>
                    <Select
                      value={roleFilter.size === 1 ? [...roleFilter][0]! : ''}
                      disabled={graphMode !== 'components' || rolesOf(nodes).length <= 1}
                      title="Show only components with this role"
                      aria-label="Role filter"
                      options={[{ value: '', label: 'Role: all' }, ...rolesOf(nodes).map((r) => ({ value: r, label: r }))]}
                      onChange={(v) => setRoleFilter(v ? new Set([v]) : new Set())}
                    />

                    <span className="overlay-label">Outside</span>
                    <Select
                      value={outsidePref}
                      disabled={graphMode !== 'components' || level.kind === 'root'}
                      title="Stubs for components outside this folder. Auto hides them on dense levels."
                      aria-label="Outside components"
                      options={[
                        { value: 'auto', label: `Outside: auto (${hideOutside ? 'hidden' : 'shown'})` },
                        { value: 'show', label: 'Outside: show' },
                        { value: 'hide', label: 'Outside: hide' },
                      ]}
                      onChange={(v) => setOutsidePref(v as OutsidePref)}
                    />

                    <span className="overlay-label">Flow</span>
                    <Select
                      value={selectedFlow}
                      disabled={graphMode !== 'components'}
                      title="Draw a flow declared in a .connor.md"
                      aria-label="Flow"
                      onFocus={() => {
                        if (!checkData && !checking) void refreshCheck();
                      }}
                      options={[
                        { value: '', label: checking && !checkData ? 'Loading flows…' : 'Flow: none' },
                        ...(checkData?.specs ?? []).flatMap((spec) =>
                          spec.flows.map((flow) => ({
                            value: flowKey(spec, flow),
                            label: `${spec.component}: ${flow.name}`,
                          })),
                        ),
                      ]}
                      onChange={(v) => setSelectedFlow(v)}
                    />

                    <span className="overlay-label">Compare</span>
                    <div className="input-group">
                      <input
                        className="compare-base"
                        value={compareBase}
                        disabled={graphMode !== 'components'}
                        title="Base revision for Compare (e.g. HEAD~10, a sha, a branch)"
                        aria-label="Compare base revision"
                        onChange={(e) => setCompareBase(e.target.value)}
                      />
                      <button
                        className={diffData ? 'on' : ''}
                        disabled={graphMode !== 'components' || !compareBase.trim()}
                        title="Diff the components graph at the base revision with the working tree"
                        onClick={toggleCompare}
                      >
                        Compare
                      </button>
                    </div>

                    <span className="overlay-label">Shade</span>
                    <div className="overlay-row">
                      <button
                        className={heatData ? 'on' : ''}
                        disabled={graphMode !== 'components'}
                        title="Shade components by files changed in the last 10 commits plus uncommitted work"
                        onClick={toggleHeat}
                      >
                        Heat
                      </button>
                      <button
                        className={showViolations ? 'on' : ''}
                        disabled={checking || graphMode !== 'components'}
                        onClick={() => void toggleViolations()}
                        title="Overlay `connor check`: green = declared and used, amber = declared but unused, red = undeclared, red dotted = forbidden by `never`, red dashed = cycle (C0015)"
                      >
                        {checking ? 'Checking…' : 'Violations'}
                      </button>
                    </div>

                    <span className="overlay-label">Stale</span>
                    <div className="overlay-row">
                      <button
                        className={showStale ? 'on' : ''}
                        aria-pressed={showStale}
                        disabled={graphMode !== 'components'}
                        title="Fade components whose code facts did not change since their description was reviewed"
                        onClick={() => setShowStale((v) => !v)}
                      >
                        Stale
                      </button>
                      <button
                        disabled={graphMode !== 'components' || staleList.length === 0 || Boolean(busy)}
                        title={staleList.length ? `Ask the model to rewrite: ${staleList.join(', ')}` : 'No stale components'}
                        onClick={() => void refreshDescriptions()}
                      >
                        Refresh stale ({staleList.length})
                      </button>
                    </div>

                    <span className="overlay-label">Runtime</span>
                    <div className="overlay-row">
                      <input
                        ref={traceInputRef}
                        type="file"
                        accept=".jsonl,.json,.log,.ndjson,application/x-ndjson,application/json,text/plain"
                        hidden
                        onChange={(e) => {
                          const file = e.target.files?.[0];
                          e.target.value = '';
                          if (file) loadTrace(file);
                        }}
                      />
                      <button
                        className={runtimeData ? 'on' : ''}
                        disabled={graphMode !== 'components' || Boolean(busy)}
                        title="Load a JSON-lines trace from tracing_subscriber (fmt().json().with_span_list(true).with_file(true)) and draw the calls seen between components"
                        onClick={() => traceInputRef.current?.click()}
                      >
                        Load trace…
                      </button>
                      <button
                        className={runtimeCompare ? 'on' : ''}
                        aria-pressed={runtimeCompare}
                        disabled={graphMode !== 'components' || checking}
                        title="Mark runtime edges that the caller's .connor.md does not declare in `uses` (red = undeclared at runtime)"
                        onClick={() => void toggleRuntimeCompare()}
                      >
                        Undeclared
                      </button>
                      {runtimeData && (
                        <button
                          onClick={() => {
                            setRuntimeData(null);
                            setRuntimeCompare(false);
                          }}
                        >
                          Clear
                        </button>
                      )}
                    </div>

                    <span className="overlay-label">Trace</span>
                    <div className="overlay-row">
                      <button
                        onClick={() => void runTrace()}
                        disabled={!traceable(selected) || graphMode === 'files'}
                        title="Walk calls and data flow from the selected node"
                      >
                        Trace
                      </button>
                      {traceOrder.length > 0 && <button onClick={() => clearTrace()}>Clear trace</button>}
                    </div>
                  </div>
                </Popover>
                <span className="toolbar-sep" aria-hidden="true" />
                <Popover label="Layout" title="Arrange the chart" alignRight>
                  <div className="popover-rows">
                    <div className="popover-row">
                      <span className="muted">Direction</span>
                      <div className="seg" role="group" aria-label="Direction">
                        <button className={layoutDir === 'DOWN' ? 'on' : ''} onClick={() => setLayoutDir('DOWN')}>
                          ↓ Top-down
                        </button>
                        <button className={layoutDir === 'RIGHT' ? 'on' : ''} onClick={() => setLayoutDir('RIGHT')}>
                          → Left-right
                        </button>
                      </div>
                    </div>
                    <div className="popover-row">
                      <span className="muted">Spacing</span>
                      <div className="seg" role="group" aria-label="Spacing">
                        {(['compact', 'normal', 'wide'] as const).map((v) => (
                          <button
                            key={v}
                            className={spacing === v ? 'on' : ''}
                            title={v === 'wide' ? 'More room between nodes and edges; bundles parallel edges' : undefined}
                            onClick={() => {
                              setSpacing(v);
                              try {
                                window.localStorage.setItem('connor.spacing', v);
                              } catch {
                                // Not remembered in private mode.
                              }
                            }}
                          >
                            {v[0]!.toUpperCase() + v.slice(1)}
                          </button>
                        ))}
                      </div>
                    </div>
                    <div className="popover-row">
                      <span className="muted">Arrows</span>
                      <div className="seg" role="group" aria-label="Arrows">
                        {(
                          [
                            ['auto', 'Auto', 'Right angles, routed around the cards'],
                            ['right', 'Right-angled', 'Always right angles'],
                            ['curved', 'Curved', 'Always curves'],
                          ] as const
                        ).map(([v, label, hint]) => (
                          <button
                            key={v}
                            className={edgeShape === v ? 'on' : ''}
                            title={hint}
                            onClick={() => {
                              setEdgeShape(v);
                              try {
                                window.localStorage.setItem('connor.edgeShape', v);
                              } catch {
                                // Not remembered in private mode.
                              }
                            }}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <div className="popover-row">
                      <span className="muted">Node detail</span>
                      <div className="seg" role="group" aria-label="Node detail">
                        {(
                          [
                            ['auto', 'Auto', 'Full cards; only titles when zoomed out below 60%'],
                            ['full', 'Full', 'Always show the whole card'],
                            ['names', 'Names', 'Always show only the title'],
                          ] as const
                        ).map(([v, label, hint]) => (
                          <button
                            key={v}
                            className={nodeDetail === v ? 'on' : ''}
                            title={hint}
                            onClick={() => {
                              setNodeDetail(v);
                              try {
                                window.localStorage.setItem('connor.nodeDetail', v);
                              } catch {
                                // Not remembered in private mode.
                              }
                            }}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <div className="popover-row">
                      <button onClick={() => void runElkLayout()} title="Lay out again; moved nodes stay where you put them">
                        Arrange
                      </button>
                      <button onClick={() => void resetPositions()} title="Forget moved and saved positions, then lay out fresh (removes overlaps)">
                        Reset positions
                      </button>
                    </div>
                  </div>
                </Popover>
                <button className="ghost rescan" title="Scan the repository again" onClick={generateGraph} disabled={Boolean(busy)}>
                  <Icon name="scan" />
                  <span className="wide-only">Rescan</span>
                </button>
                <button
                  className={`icon ghost keep${dockOpen ? ' on' : ''}`}
                  onClick={() => setDockOpen((open) => !open)}
                  title={dockOpen ? 'Hide the right panel (queue, agent, inspector)' : 'Show the right panel'}
                  aria-label="Toggle right panel"
                >
                  <Icon name="panelRight" />
                </button>
              </div>
            </div>

            <div className="canvas-chips">
                {routeFrom && (
                  <button className="chip on" title="Click a target node, or click here to cancel" onClick={() => setRouteFrom(null)}>
                    Pick target…
                  </button>
                )}
                {routePath && (
                  <button className="chip" onClick={() => setRoutePath(null)}>
                    Clear route
                  </button>
                )}
                {traceOrder.length > 0 && (
                  <button className="chip" onClick={() => clearTrace()}>
                    Clear trace
                  </button>
                )}
                {checking && <span className="chip-text">Checking…</span>}
            </div>
            {healthState === 'auth' && (
              <div className="empty-state chart-auth">
                <h3>This browser has no session</h3>
                <p>Open the URL that Connor printed when the server started. It carries the session token.</p>
              </div>
            )}

            {agentCenterOpen ? (
              <div ref={setAgentCenterSlot} className="agent-center-slot" />
            ) : level.kind === 'file' ? (
              <Suspense fallback={<div className="empty-state">Loading editor…</div>}>
                <FileEditor
                  path={level.path}
                  symbols={level.nodes}
                  revealLine={revealLine}
                  onClose={() => void goToTrailIndex(trail, Math.max(0, trail.length - 2))}
                />
              </Suspense>
            ) : (
              <ReactFlow
                ref={paneRef}
                nodeDragThreshold={6}
                nodes={rfNodes}
                edges={canvasEdges}
                nodeTypes={nodeTypes}
                edgeTypes={edgeTypes}
                fitView
                fitViewOptions={{ padding: 0.18, maxZoom: 1.15 }}
                minZoom={0.15}
                onInit={(instance) => setFlowInstance(instance)}
                onNodeClick={(_, n) => {
                  if (routeFrom && n.id !== routeFrom) {
                    const path = shortestPath(
                      visibleEdges.filter((e) => e.kind !== 'contains'),
                      routeFrom,
                      n.id,
                    );
                    setRoutePath(path);
                    setRouteFrom(null);
                    notify(
                      path
                        ? `Route: ${path.length - 1} hop(s)`
                        : 'No route along the visible dependency edges between those nodes.',
                    );
                    return;
                  }
                  setTreeSelected(null);
                  setSelectedEdge(null);
                  setSelectedId(n.id);
                  setRightTab('inspector');
                }}
                onNodeContextMenu={(e, n) => {
                  e.preventDefault();
                  const node = nodes.find((x) => x.id === n.id);
                  if (!node) return;
                  const multi = selectedIds.size > 1 && selectedIds.has(n.id);
                  setMenu({
                    x: e.clientX,
                    y: e.clientY,
                    title: multi ? `${selectedIds.size} selected` : node.title,
                    items: multi ? selectionMenu([...selectedIds]) : nodeMenu(node),
                  });
                }}
                onSelectionContextMenu={(e, picked) => {
                  e.preventDefault();
                  setMenu({ x: e.clientX, y: e.clientY, title: `${picked.length} selected`, items: selectionMenu(picked.map((n) => n.id)) });
                }}
                onEdgeContextMenu={(e, edge) => {
                  e.preventDefault();
                  const a = nodes.find((x) => x.id === edge.source)?.title ?? edge.source;
                  const b = nodes.find((x) => x.id === edge.target)?.title ?? edge.target;
                  setMenu({ x: e.clientX, y: e.clientY, title: `${a} → ${b}`, items: edgeMenu(edge.source, edge.target) });
                }}
                onPaneContextMenu={(e) => {
                  e.preventDefault();
                  setMenu({ x: e.clientX, y: e.clientY, title: 'Canvas', items: canvasMenu() });
                }}
                onNodesChange={(changes) => {
                  setSelectedIds((prev) => applySelect(prev, changes));
                  // Nodes are controlled: apply drag moves so the node follows the pointer.
                  const moves = changes.flatMap((c) =>
                    c.type === 'position' && c.position ? [[c.id, c.position] as const] : [],
                  );
                  if (moves.length > 0) {
                    setElkPositions((prev) => {
                      const next = new Map(prev);
                      for (const [id, p] of moves) next.set(id, { x: p.x, y: p.y });
                      return next;
                    });
                  }
                }}
                onEdgeClick={(_, e) => selectEdge(e.source, e.target)}
                onNodeMouseEnter={(_, n) => setHoverId(n.id)}
                onNodeMouseLeave={() => setHoverId(null)}
                onMove={(_, viewport) => setLabelsOn(viewport.zoom >= 1)}
                className="labels-hover"
                defaultEdgeOptions={{ interactionWidth: 16 }}
                zoomOnDoubleClick={false}
                selectionMode={SelectionMode.Partial}
                // Drag on empty canvas pans (left or middle button); Shift+drag draws a
                // selection box; ⌘/Ctrl+click adds nodes. Dragging a node moves it.
                panOnDrag={[0, 1]}
                selectionKeyCode="Shift"
                panOnScroll
                multiSelectionKeyCode={['Meta', 'Control']}
                onNodeDoubleClick={(_, n) => {
                  const found = nodes.find((x) => x.id === n.id);
                  if (!found) return;
                  if (canDrill(found)) openCard(found);
                  else openFileAt(found.folder, found.line ?? 1);
                }}
                onNodeDragStop={(_, n) => {
                  const pos = { x: Math.round(n.position.x), y: Math.round(n.position.y) };
                  setElkPositions((prev) => {
                    const next = new Map(prev);
                    next.set(n.id, pos);
                    return next;
                  });
                  saveOverviewPin(pinLevel, n.id, pos);
                }}
                onPaneClick={() => {
                  setSelectedId(null);
                  setSelectedIds(new Set());
                  setSelectedEdge(null);
                }}
              >
                <Background gap={24} size={1} color="var(--line-2)" />
                <Controls showInteractive={false} />
              </ReactFlow>
            )}

            <ToastStack toasts={toasts} busy={busy} onDismiss={dismissToast} placement="canvas" />

            <div className="canvas-foot">
              <span>
                {footText}
                {noSubComponents && ' · no sub-components, showing files'}
                {canShowMore && (
                  <>
                    {' · '}
                    <button className="linkish show-more" onClick={() => setChartLimit((limit) => Math.min(CHART_MAX, limit + CHART_PAGE))}>
                      Show {Math.min(CHART_PAGE, allLevelNodes.length - chartLimit)} more
                    </button>
                  </>
                )}
                {hideOutside && outsideCount > 0 && ` · ${outsideCount} outside hidden`}
                {dense && overview && ' · point at a card to see its links'}
              </span>
              {overview && depEdges.length > 0 && !overlayActive && !flowView && !diffView && !runtimeView && (
                <span className="chart-legend" aria-label="Edge colors for the selected card">
                  <span><i style={{ background: 'var(--accent)' }} />Depends on</span>
                  <span><i style={{ background: 'var(--edge-in)' }} />Used by</span>
                  <span><i style={{ background: 'var(--edge-idle)' }} />Other</span>
                </span>
              )}
              <span className="canvas-foot-right">
                {selectedIds.size > 1 && `${selectedIds.size} selected`}
                <button
                  className={`icon ghost${helpOpen ? ' on' : ''}`}
                  title="Canvas controls"
                  aria-label="Canvas controls"
                  aria-expanded={helpOpen}
                  onClick={() => setHelpOpen((open) => !open)}
                >
                  <Icon name="help" />
                </button>
                {helpOpen && (
                  <div className="canvas-help" role="dialog" aria-label="Canvas controls">
                    <div><kbd>Click</kbd> inspect a node or arrow</div>
                    <div><kbd>Drag</kbd> canvas to pan, a node to move it</div>
                    <div><kbd>Shift+drag</kbd> box-select</div>
                    <div><kbd>⌘/Ctrl click</kbd> add to selection</div>
                    <div><kbd>Scroll</kbd> pan · <kbd>Pinch</kbd> or <kbd>⌘/Ctrl scroll</kbd> zoom</div>
                    <div><kbd>Double-click</kbd> drill in</div>
                    <div><kbd>Right-click</kbd> actions</div>
                    <div>Hover an arrow or zoom in to see its label</div>
                    <div>Dense levels: point at a node to see its edges</div>
                  </div>
                )}
              </span>
            </div>
          </section>

          <aside className="dock" hidden={!dockOpen}>
            <Resizer
              side="right"
              width={dockW}
              label="Resize the right panel"
              onResize={(w) => setDockW(clampWidth(w, DOCK_LIMITS, window.innerWidth, drawerOpen ? drawerW : 0))}
              onCommit={() => {
                remember('connor.dockW', String(dockW));
                setPanelCommit((n) => n + 1);
              }}
              onReset={() => {
                setDockW(DOCK_DEFAULT);
                remember('connor.dockW', String(DOCK_DEFAULT));
                setPanelCommit((n) => n + 1);
              }}
            />
            <div className="dock-tabs">
              <button
                className={rightTab === 'queue' ? 'active' : ''}
                onClick={() => setRightTab('queue')}
              >
                Queue
                <span className="tab-count">{activeThread?.reviewQueue.length ?? 0}</span>
              </button>
              <button
                className={rightTab === 'agent' ? 'active' : ''}
                onClick={() => setRightTab('agent')}
              >
                Agent
              </button>
              <button
                className={rightTab === 'inspector' ? 'active' : ''}
                onClick={() => setRightTab('inspector')}
              >
                Inspector
              </button>
            </div>

            <div className={`dock-body${rightTab === 'agent' ? ' agent-body' : ''}`}>
              {activeThread?.pendingWriteApproval && (
                <div className="card approval-banner">
                  <h3>Out-of-scope write blocked</h3>
                  <p>
                    <code>{activeThread.pendingWriteApproval.targetPath}</code>
                  </p>
                  <p>
                    {activeThread.pendingWriteApproval.reason} Scope: {displayScope(activeThread.pendingWriteApproval.activeScope)}.
                  </p>
                  <div className="row">
                    <button className="primary" onClick={() => handleWriteApproval('allow_once')}>
                      Allow once
                    </button>
                    <button onClick={() => handleWriteApproval('widen_scope')}>Widen scope</button>
                    <button className="danger" onClick={() => handleWriteApproval('deny')}>
                      Deny
                    </button>
                  </div>
                </div>
              )}

              {rightTab === 'queue' && (
                <>
                  {!activeThread && (
                    <div className="empty-state">
                      <h3>No active thread</h3>
                      <p>Open the threads drawer and pick a scope, or double-click a node.</p>
                      <button onClick={() => setDrawerOpen(true)}>Open threads</button>
                    </div>
                  )}

                  {activeThread && !currentReviewItem && (
                    <div className="review-compose">
                      <h3>What should Connor review?</h3>
                      <p>Describe a goal and Connor builds a review queue for {displayScope(activeThread.scopeFolder)}. You answer one item at a time.</p>
                      {reviewAsk}
                    </div>
                  )}

                  {activeThread && currentReviewItem && (
                    <>
                      <div className="queue-head">
                        <div>
                          <h3>One-by-One review</h3>
                          <p className="note">Staged in memory until Submit Batch</p>
                        </div>
                        <span className="mono">
                          {currentReviewItem.index + 1} / {currentReviewItem.total}
                        </span>
                      </div>

                      <div className="progress">
                        <span
                          style={{
                            width: `${((currentReviewItem.index + 1) / currentReviewItem.total) * 100}%`,
                          }}
                        />
                      </div>

                      <div className="queue-item">
                        <div className="queue-item-head">
                          <span className={`status status-${currentReviewItem.item.status}`}>
                            {currentReviewItem.item.status}
                          </span>
                          <h3>{currentReviewItem.item.title}</h3>
                        </div>
                        <p className="queue-prompt">{currentReviewItem.item.prompt}</p>

                        {currentReviewItem.item.expandedDetail && (
                          <div className="callout">{currentReviewItem.item.expandedDetail}</div>
                        )}

                        {currentReviewItem.item.comments.length > 0 && (
                          <div className="comments">
                            {currentReviewItem.item.comments.map((c, idx) => (
                              <span key={idx} className="pill">
                                {c}
                              </span>
                            ))}
                          </div>
                        )}

                        <div className="options">
                          {currentReviewItem.item.options.map((opt) => (
                            <button
                              key={opt}
                              className={
                                currentReviewItem.item.draftAnswer === opt ? 'active' : ''
                              }
                              onClick={() =>
                                api
                                  .stageBisect(activeThread.id, {
                                    itemId: currentReviewItem.item.id,
                                    draftAnswer: opt,
                                  })
                                  .then(syncThread)
                              }
                            >
                              {opt}
                            </button>
                          ))}
                        </div>

                        <label className="field">
                          <span>Staged answer</span>
                          <StagedAnswerInput
                            itemId={currentReviewItem.item.id}
                            value={currentReviewItem.item.draftAnswer}
                            onSave={(draftAnswer) =>
                              void api
                                .stageBisect(activeThread.id, { itemId: currentReviewItem.item.id, draftAnswer })
                                .then(syncThread)
                                .catch((e) => notifyError(e))
                            }
                          />
                        </label>

                        <div className="inline-form">
                          <input
                            value={bisectCommentInput}
                            placeholder="Add a note to this item…"
                            onChange={(e) => setBisectCommentInput(e.target.value)}
                          />
                          <button
                            onClick={() => {
                              if (!bisectCommentInput.trim()) return;
                              void api
                                .stageBisect(activeThread.id, {
                                  itemId: currentReviewItem.item.id,
                                  comment: bisectCommentInput.trim(),
                                })
                                .then(syncThread);
                              setBisectCommentInput('');
                            }}
                          >
                            Note
                          </button>
                        </div>

                        <div className="inline-form">
                          <input
                            value={bisectExpandQuestion}
                            placeholder="Unclear? Ask and bisect just this item…"
                            onChange={(e) => setBisectExpandQuestion(e.target.value)}
                          />
                          <button
                            onClick={() => {
                              void api
                                .expandBisect(
                                  activeThread.id,
                                  currentReviewItem.item.id,
                                  config,
                                  bisectExpandQuestion.trim() || undefined,
                                )
                                .then(syncThread);
                              setBisectExpandQuestion('');
                            }}
                          >
                            Bisect
                          </button>
                        </div>
                      </div>

                      <div className="queue-actions">
                        <button
                          disabled={currentReviewItem.index === 0}
                          onClick={() =>
                            api
                              .stageBisect(activeThread.id, {
                                itemId: currentReviewItem.item.id,
                                activeItemIndex: currentReviewItem.index - 1,
                              })
                              .then(syncThread)
                          }
                        >
                          ← Prev
                        </button>
                        <button
                          disabled={currentReviewItem.index + 1 >= currentReviewItem.total}
                          onClick={() =>
                            api
                              .stageBisect(activeThread.id, {
                                itemId: currentReviewItem.item.id,
                                activeItemIndex: currentReviewItem.index + 1,
                              })
                              .then(syncThread)
                          }
                        >
                          Next →
                        </button>
                        <button
                          className="primary grow"
                          disabled={activeThread.reviewQueue.every((item) => !item.draftAnswer)}
                          title="Saves the answered items to this scope's .connor.jsonc"
                          onClick={() =>
                            void api
                              .submitBisect(activeThread.id)
                              .then((updated) => {
                                syncThread(updated);
                                const saved = updated.reviewQueue.filter((item) => item.draftAnswer).length;
                                notify(`Saved ${saved} answer${saved === 1 ? '' : 's'} to ${displayScope(updated.scopeFolder)}`);
                              })
                              .catch((e) => notifyError(e))
                          }
                        >
                          Submit batch
                        </button>
                      </div>
                    </>
                  )}
                  {activeThread && currentReviewItem && (
                    <details className="disclosure queue-ask">
                      <summary>Ask for more review items</summary>
                      {reviewAsk}
                    </details>
                  )}
                  {activeThread && (
                    <div className="queue-chat">
                      <button className="queue-chat-head" aria-expanded={chatOpen} onClick={() => setChatOpen((open) => !open)}>
                        <span>Chat in {displayScope(activeThread.scopeFolder)}</span>
                        <span>
                          {activeThread.messages.length} message{activeThread.messages.length === 1 ? '' : 's'}
                          <Icon name={chatOpen ? 'chevronDown' : 'chevronRight'} size={11} />
                        </span>
                      </button>
                      {chatOpen ? (
                        <div className="chat-log">
                          {activeThread.messages.map((m) => (
                            <div key={m.id} className={`chat-msg ${m.role}`}>
                              <span className="chat-role">{m.role}</span>
                              <span>{m.text}</span>
                            </div>
                          ))}
                        </div>
                      ) : (
                        activeThread.messages.length > 0 && (
                          <p className="queue-chat-last">{activeThread.messages[activeThread.messages.length - 1]!.text}</p>
                        )
                      )}
                      <div className="composer">
                        <input
                          value={chatInput}
                          placeholder={`Ask in ${displayScope(activeThread.scopeFolder)}…`}
                          onChange={(e) => setChatInput(e.target.value)}
                          onKeyDown={(e) => e.key === 'Enter' && void sendScopedChat()}
                        />
                        <button onClick={() => void sendScopedChat()}>Send</button>
                      </div>
                    </div>
                  )}
                </>
              )}

              {rightTab === 'agent' && (
                <AgentPanel
                  request={agentRequest}
                  modelLabel={modelLabel}
                  centerSlot={agentCenterSlot}
                  onCenterChange={setAgentCenterOpen}
                  commands={commandCatalog}
                  command={agentCommand}
                  onOpenFile={openFileAt}
                  onOpenOnChart={openOnChart}
                  onOpenQueue={(q) => void openQueueForScope(q)}
                  onModelCall={() => void refreshHealth()}
                />
              )}

              {rightTab === 'inspector' && (
                <>
                  {!selected && selectedEdge && (() => {
                    const from = nodes.find((n) => n.id === selectedEdge.from);
                    const to = nodes.find((n) => n.id === selectedEdge.to);
                    const d = edgeDetails(edges, selectedEdge.from, selectedEdge.to);
                    const spec = overlayEdges.find((o) => o.from === from?.folder && o.to === to?.folder);
                    return (
                      <div className="edge-inspector">
                        <div className="inspector-head">
                          <div>
                            <h3>
                              {from?.title ?? selectedEdge.from} → {to?.title ?? selectedEdge.to}
                            </h3>
                            <span className="mono">
                              {from?.folder} → {to?.folder}
                            </span>
                          </div>
                          {spec && <span className={`status overlay-${spec.status}`}>{spec.status}</span>}
                        </div>
                        {d.kinds.length === 0 && <p className="muted">No dependency facts on this edge (overlay or containment).</p>}
                        {d.kinds.length > 0 && (
                          <div className="inspector-section">
                            <h4>Kind</h4>
                            <p>
                              {d.kinds.join(', ')}
                              {d.inferred ? ' · inferred (not resolved from code)' : ''}
                            </p>
                          </div>
                        )}
                        {d.labels.length > 0 && (
                          <div className="inspector-section">
                            <h4>Calls / labels</h4>
                            <ul className="evidence-list">{d.labels.map((l) => <li key={l} className="mono">{l}</li>)}</ul>
                          </div>
                        )}
                        {d.types.length > 0 && (
                          <div className="inspector-section">
                            <h4>Types crossing</h4>
                            <ul className="evidence-list">{d.types.map((t) => <li key={t} className="mono">{t}</li>)}</ul>
                          </div>
                        )}
                        {d.evidence.length > 0 && (
                          <div className="inspector-section">
                            <h4>Evidence{graphCommit ? ` @ ${graphCommit.slice(0, 8)}` : ''}</h4>
                            <ul className="evidence-list">
                              {d.evidence.map((ev, i) => (
                                <li key={i}>
                                  <button className="linkish mono" onClick={() => openFileAt(ev.file, ev.line ?? 1)}>
                                    {ev.file}
                                    {ev.line !== null ? `:${ev.line}` : ''}
                                  </button>
                                </li>
                              ))}
                            </ul>
                          </div>
                        )}
                        {(() => {
                          const group = proposals.get(`${from?.folder}\u2192${to?.folder}`);
                          if (!group) return null;
                          return (
                            <div className="inspector-section">
                              <h4>Proposed by the model · review</h4>
                              <ul className="evidence-list">
                                {group.items.map((p) => (
                                  <li key={p.evidence + p.toFolder} className="proposal-item">
                                    <div>
                                      {p.fromFolder} → {p.toFolder}: {p.label}
                                      {p.dataType ? <span className="muted"> ({p.dataType})</span> : null}
                                    </div>
                                    <button className="linkish mono" onClick={() => openFileAt(p.evidence.replace(/:\d+$/, ''), Number(/:(\d+)$/.exec(p.evidence)?.[1] ?? 1))}>
                                      {p.evidence}
                                    </button>
                                    <div className="row">
                                      <button className="primary" onClick={() => void decideProposal(p, true)}>Approve</button>
                                      <button className="danger" onClick={() => void decideProposal(p, false)}>Reject</button>
                                    </div>
                                  </li>
                                ))}
                              </ul>
                            </div>
                          );
                        })()}
                        {spec && spec.pairs.length > 1 && (
                          <div className="inspector-section">
                            <h4>Spec pairs</h4>
                            <ul className="evidence-list">{spec.pairs.map((p) => <li key={p} className="mono">{p}</li>)}</ul>
                          </div>
                        )}
                      </div>
                    );
                  })()}

                  {!selected && !selectedEdge && (
                    <div className="empty-state">
                      {levelOwner ? (
                        <>
                          <h3>Inside {levelOwner.title}</h3>
                          <p>{levelOwner.oneLiner}</p>
                          {noSubComponents && <p className="muted">This component has no sub-components, so the chart shows its files.</p>}
                          <p className="note">Click a card or an edge to inspect it.</p>
                        </>
                      ) : (
                        <>
                          <h3>Nothing selected</h3>
                          <p>Click a node or an edge on the canvas to inspect it.</p>
                        </>
                      )}
                    </div>
                  )}

                  {selected && (
                    <>
                      <div className="inspector-head">
                        <div>
                          <h3>{selected.title}</h3>
                          <span className="mono">
                            {selected.kind === 'folder'
                              ? componentFile(selected.folder, META_FILE)
                              : selected.kind === 'file'
                                ? selected.folder
                                : `${selected.folder}:${selected.line ?? '?'}`}
                          </span>
                        </div>
                        <span className={`status status-${selectedUi.status}`}>
                          {selected.kind === 'folder' || selected.kind === 'file'
                            ? selectedUi.status
                            : (selected.kind ?? 'symbol')}
                        </span>
                      </div>

                      <div className="inspector-summary">
                        <p className="lead">{selected.oneLiner}</p>
                        <p className={descOpenFor === selected.id ? '' : 'clamp'}>{selected.paragraph}</p>
                        {selected.paragraph.length > 180 && (
                          <button className="linkish" onClick={() => setDescOpenFor((id) => (id === selected.id ? null : selected.id))}>
                            {descOpenFor === selected.id ? 'Show less' : 'Show more'}
                          </button>
                        )}
                      </div>

                      {canDrill(selected) && (
                        <div className="row">
                          <button
                            className="primary"
                            onClick={() => {
                              setAgentRequest({ scope: scopeForNode(selected), goal, nonce: Date.now() });
                              setRightTab('agent');
                            }}
                          >
                            Agent here
                          </button>
                          <button onClick={() => void openScopedThreadForNode(selected)}>
                            Pin thread to {selected.kind === 'file' ? 'file' : 'folder'}
                          </button>
                          {!openFileSelected(selected) && (
                            <button onClick={() => openCard(selected)}>
                              {openLabel(selected)}
                            </button>
                          )}
                        </div>
                      )}

                      {!canDrill(selected) && (
                        <div className="row">
                          <button className="primary" onClick={() => openFileAt(selected.folder, selected.line ?? 1)}>
                            Open code
                          </button>
                        </div>
                      )}

                      {preview && selected.kind === 'file' && (
                        <p className="muted">
                          {preview.size} bytes{level.kind === 'file' && level.nodes.length === 0 ? ' · no symbols' : ''} · open in the center editor
                        </p>
                      )}

                      {selected.kind === 'folder' && evidenceFor(edges, selected.id).length > 0 && (
                        <div className="inspector-section">
                          <h4>
                            Evidence{graphCommit ? ` @ ${graphCommit.slice(0, 8)}` : ''}
                          </h4>
                          <EvidenceGroups
                            evidence={evidenceFor(edges, selected.id)}
                            folder={selected.folder}
                            folderOf={(id) => nodes.find((n) => n.id === id)?.folder}
                            titleOf={(id) => nodes.find((n) => n.id === id)?.title ?? id}
                            onOpen={openFileAt}
                          />
                        </div>
                      )}

                      {selected.spec.length > 0 && (
                        <div className="inspector-section">
                          <h4>Spec</h4>
                          <ul className="spec-list">
                            {selected.spec.map((s, i) => (
                              <li key={i}>{s}</li>
                            ))}
                          </ul>
                        </div>
                      )}

                      {edges.some((e) => isExtraEvidence(e, selected)) && (
                        <div className="inspector-section">
                          <h4>{selected.kind === 'folder' ? 'Incoming evidence' : 'Code evidence'}</h4>
                          <ul className="evidence-list">
                            {edges
                              .filter((e) => isExtraEvidence(e, selected))
                              .map((e, idx) => (
                                <li key={idx}>
                                  <span>{e.label ?? e.kind}</span>
                                  <code>{e.evidence}</code>
                                </li>
                              ))}
                          </ul>
                        </div>
                      )}

                      <h4 className="inspector-subhead">Review</h4>
                      <div className="row inspector-review">
                        {level.kind === 'root' && (
                          <>
                            <button onClick={() => expandNode(selected)}>Expand sub-steps</button>
                            <button onClick={reviseNode}>Revise & save</button>
                          </>
                        )}
                        <button
                          onClick={() =>
                            patchUi(selected.id, {
                              status: selectedUi.status === 'locked' ? 'draft' : 'locked',
                            })
                          }
                        >
                          {selectedUi.status === 'locked' ? 'Unlock' : 'Lock'}
                        </button>
                      </div>

                      <div className="inline-form">
                        <input
                          value={nodeCommentDraft}
                          placeholder="Comment on this node…"
                          onChange={(e) => setNodeCommentDraft(e.target.value)}
                        />
                        <button
                          onClick={() => {
                            if (!nodeCommentDraft.trim()) return;
                            patchUi(selected.id, {
                              comments: [...selectedUi.comments, nodeCommentDraft.trim()],
                            });
                            setNodeCommentDraft('');
                          }}
                        >
                          Add
                        </button>
                      </div>

                      {selectedUi.comments.length > 0 && (
                        <div className="comments">
                          {selectedUi.comments.map((c, idx) => (
                            <span key={idx} className="pill">
                              {c}
                            </span>
                          ))}
                        </div>
                      )}
                    </>
                  )}
                </>
              )}
            </div>
          </aside>
        </main>
      )}

      {activeTab === 'providers' && (
        <div className="page">
          <div className="page-head">
            <h1>Providers</h1>
            <p>Connect a provider with a browser sign-in or an API key.</p>
          </div>

          <div className="grid-2">
            <ProviderSetupCard
              name="OpenAI"
              placeholder="OpenAI API key"
              actions={[
                { label: 'Sign in with browser', onClick: () => void api.startBrowserOAuth('openai').then(setBrowserOAuth).catch((e) => notifyError(e)) },
                { label: 'Use a device code', onClick: () => void api.startDeviceOAuth('openai').then(setDeviceOAuth).catch((e) => notifyError(e)) },
              ]}
              onSaveKey={(key) => void api.connectApiKey('openai', key).then(() => refreshUsageAndProviders()).catch((e) => notifyError(e))}
            />
            <ProviderSetupCard
              name="Anthropic"
              placeholder="Anthropic API key"
              actions={[
                { label: 'Sign in with browser', onClick: () => void api.startBrowserOAuth('anthropic').then(setBrowserOAuth).catch((e) => notifyError(e)) },
              ]}
              onSaveKey={(key) => void api.connectApiKey('anthropic', key).then(() => refreshUsageAndProviders()).catch((e) => notifyError(e))}
            />
          </div>

          {(browserOAuth || deviceOAuth) && (
            <div className="card">
              {browserOAuth && (
                <div className="callout">
                  <button className="icon ghost callout-close" aria-label="Dismiss sign-in" onClick={() => setBrowserOAuth(null)}>×</button>
                  <p className="note">Open the authorization URL:</p>
                  <a href={browserOAuth.authorizeUrl} target="_blank" rel="noreferrer">
                    {browserOAuth.authorizeUrl.slice(0, 64)}…
                  </a>
                  <div className="inline-form">
                    <input
                      value={browserPasteCode}
                      placeholder="Paste code (or code#state for Claude)…"
                      onChange={(e) => setBrowserPasteCode(e.target.value)}
                    />
                    <button
                      className="primary"
                      onClick={() => {
                        void api
                          .completeBrowserOAuth(browserOAuth.sessionId, browserPasteCode)
                          .then(() => {
                            setBrowserOAuth(null);
                            setBrowserPasteCode('');
                            void refreshUsageAndProviders();
                          })
                          .catch((e) => notifyError(e));
                      }}
                    >
                      Exchange
                    </button>
                  </div>
                </div>
              )}

              {deviceOAuth && (
                <div className="callout">
                  <button className="icon ghost callout-close" aria-label="Dismiss sign-in" onClick={() => setDeviceOAuth(null)}>×</button>
                  <p className="note">
                    Visit{' '}
                    <a href={deviceOAuth.verificationUri} target="_blank" rel="noreferrer">
                      {deviceOAuth.verificationUri}
                    </a>{' '}
                    and enter code <b>{deviceOAuth.userCode}</b>
                  </p>
                  <button
                    onClick={() =>
                      api
                        .pollDeviceOAuth(deviceOAuth.sessionId)
                        .then((r) => {
                          if (r.status === 'authorized') {
                            setDeviceOAuth(null);
                            void refreshUsageAndProviders();
                          }
                        })
                        .catch((e) => notifyError(e))
                    }
                  >
                    Poll approval
                  </button>
                </div>
              )}
            </div>
          )}

          <div className="card">
            <h3>Connected providers</h3>
            <p className="note">
              Server model: <code>{serverModelLabel(modelLabel) || 'checking…'}</code>, set with CONNOR_PROVIDER and CONNOR_MODEL at startup
              {modelLabel && !models.some((m) => m.id === serverModelLabel(modelLabel)) ? '. It is not in the catalog below.' : '.'}
            </p>
            {providers.length === 0 ? (
              <p className="note">No custom credentials connected yet.</p>
            ) : (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Provider</th>
                    <th>Endpoint</th>
                    <th>Auth</th>
                    <th>Account</th>
                    <th>Status</th>
                  </tr>
                </thead>
                <tbody>
                  {providers.map((p) => (
                    <tr key={p.id}>
                      <td>{p.provider}</td>
                      <td>{p.endpoint}</td>
                      <td>{p.authKind}</td>
                      <td>{p.accountId ?? '—'}</td>
                      <td>{p.status}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>

          <div className="card">
            <h3>Catalog models</h3>
            <table className="data-table">
              <thead>
                <tr>
                  <th>Model</th>
                  <th>Provider</th>
                  <th>Name</th>
                  <th>Context</th>
                </tr>
              </thead>
              <tbody>
                {models.map((m) => (
                  <tr key={m.id}>
                    <td>
                      <code>{m.id}</code>
                    </td>
                    <td>{m.provider}</td>
                    <td>{m.name}</td>
                    <td>{m.contextWindow.toLocaleString()} tokens</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {activeTab === 'usage' && (
        <UsagePage totals={usageTotals} logs={usageLogs} />
      )}

      {activeTab === 'settings' && (
        <div className="page">
          <div className="page-head">
            <h1>Rules and hooks</h1>
            <p>Toggles apply to the compiled system prompt for the next turn.</p>
          </div>
          <div className="grid-2">
            <div className="card">
              {toggleGroup('Rules', 'Always-on instructions', RULES, 'rules')}
            </div>
            <div className="card">
              {toggleGroup('Skills', 'Loaded into the system slot', SKILLS, 'skills')}
              {toggleGroup('Hooks', 'Enforced around turns and writes', HOOKS, 'hooks')}
              <label className="field">
                <span>Test the write gate</span>
                <input
                  value={writePathInput}
                  placeholder="Path outside the scope"
                  onChange={(e) => setWritePathInput(e.target.value)}
                />
                <small className="note">Your next message in the Queue chat tries this write. A path outside the scope pauses for approval.</small>
              </label>
            </div>
          </div>
        </div>
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} title={menu.title} items={menu.items} onClose={() => setMenu(null)} />}
    </div>
  );
}
