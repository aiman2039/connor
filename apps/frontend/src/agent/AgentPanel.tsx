import { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, type SetStateAction } from 'react';
import { readStored, removeStored, writeStored } from '../ui/safeStorage.js';
import { createPortal } from 'react-dom';

import { IDLE_RUN, runStateReducer, STARTER_PROMPTS, alwaysLabel, clip, contextTabs, describeApproval, delegationLine, delegationOf, describeToolCall, diffLineClass, eventNote, mergeCommand, unloggedSkips, requestOrigin, requestsLabel, ruleTokens, runNotes, threadLabel, threadTitle, threadTree, wrapChip } from './agentView.js';
import { AgentCenterView, type AgentCenterTab } from './AgentCenterView.js';
import { ConnorCenterView } from './ConnorCenterView.js';
import { connorApi, pickGrant, splitAction, type ConnorView } from '../commands/connorCommands.js';
import { InspectCenterView } from './InspectCenterView.js';
import { bisectRequest, parseReviewArg, reviewApi, type QueueRequest, type ReviewState } from '../commands/reviewCommands.js';
import { inspectApi, parseMcpArg, parseSpecArg, specTarget, type InspectView } from '../commands/inspectCommands.js';
import { AgentDiffView } from './AgentDiffView.js';
import { accountApi, deleteConfirmText, logoutNote, parseArchiveArg, parseDeleteArg, parseProviderArg, visibleThreads } from '../commands/accountCommands.js';
import { contextChip, initialModel, modelKey, modelLabel, modelOptions, parseModelKey } from '../api/agentModels.js';
import { api } from '../api/api.js';
import { CommandList } from '../commands/CommandMenu.js';
import { canRecall, loadHistory, pushHistory, queueAfterRun, queuePush, recallNewer, recallOlder, runOutcome, saveHistory, threadHistory, type HistoryEntry, type QueuedMessage, type Recall, type RunOutcome } from './composerInput.js';
import { HistorySearch } from './HistorySearch.js';
import { addImages, attachmentUrl, imageBodies, imageCaption, imageError, imageFiles, imageName, removeImage, type PendingImage } from './imageAttach.js';
import { commandBlocked, completeCommands, completion, findCommand, moveSelection, needsArgs, parseCommandLine, popupQuery, suggestCommand } from '../commands/commands.js';
import { parseContextArg, parseSummaryArg } from '../commands/historyCommands.js';
import { activeMention, copyText, exportFileName, finishedReplies, firstLine, insertMention, parseMentions, rankFiles, replyToCopy } from './mentions.js';
import { worktreeAction, worktreeLines } from './diffView.js';
import { RunActionsBar } from './RunActionsBar.js';
import { PrPanel } from '../forge/PrPanel.js';
import { effortLine, parseModelArg } from '../commands/modelCommands.js';
import { parseBang, planArg, todoMark, todoSummary } from '../commands/modeCommands.js';
import { describeError } from '../ui/toasts.js';
import { attentionBody, attentionCount, attentionTitle, newlyNeedingUser, toNotify } from './threadAttention.js';
import { InitProposalView } from './InitProposalView.js';
import { customRunPlan, initNote, parseInitArg, setupApi, type SpecProposal } from '../commands/setupCommands.js';
import { Icon } from '../ui/Icon.js';
import { Select } from '../ui/Select.js';
import { followAttention, waitForRun } from './agentRun.js';
import { isPhaseEvent, publishPhase, publishThread } from '../machines/livePhase.js';
import type { AgentDecision, AgentEvent, AgentModelChoice, AgentModels, AgentRunResponse, AgentRunStarted, AgentThreadHeader, AgentThreadView, ChangeRequest, ImageBody, CommandCatalog, NotifySettings, CommandSpec, PromptPreview, WorktreeDiff } from '../api/types.js';

export interface AgentScopeRequest {
  scope: string;
  goal: string;
  /** Changes on every request so the same scope can be opened twice. */
  nonce: number;
  /** Text added to the thread as context (e.g. what is selected on the chart). */
  context?: string;
  /** Open this saved thread instead of starting one. */
  threadId?: string;
  /** Ask whether to start a new thread or continue an existing one. */
  ask?: boolean;
}

/** A command from the ⌘K palette: run `line`, or put it in the composer for its arguments. */
export interface AgentCommandRequest {
  line: string;
  run: boolean;
  /** Changes on every request so the same command can run twice. */
  nonce: number;
}

/** localStorage key: this browser's main thread (one per person/browser). */
const MAIN_KEY = 'connor.mainThread';

const readMain = () => readStored(MAIN_KEY);
const writeMain = (id: string) => writeStored(MAIN_KEY, id);
/** `/delete` of the main thread: forget it; the next visit creates a new one. */
const clearMain = () => removeStored(MAIN_KEY);

/** `/copy` fallback: selects `text` in a hidden textarea and runs the copy command. */
function selectCopy(text: string): boolean {
  const area = document.createElement('textarea');
  area.value = text;
  area.setAttribute('readonly', '');
  area.style.position = 'fixed';
  area.style.opacity = '0';
  document.body.appendChild(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand('copy');
  } catch {
    ok = false;
  }
  area.remove();
  return ok;
}

/** `/export`: saves `text` as a file through a Blob link. */
function downloadText(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/markdown;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

interface ForkDraft {
  /** Transcript `fork_at`; undefined = after the last finished turn. */
  keep?: number;
  goal: string;
  scope: string;
  mode: 'full' | 'summary';
  /** `provider|model` (see `modelKey`). */
  model: string;
}

interface NewDraft {
  scope: string;
  goal: string;
  /** `provider|model`. */
  model: string;
}

interface SelectionDraft {
  scope: string;
  goal: string;
  context: string;
  where: 'new' | 'continue';
  target: string;
  /** `provider|model` for a new thread. */
  model: string;
}

interface Props {
  /** Set by "Agent here" on a node: start a new thread with this scope. */
  request: AgentScopeRequest | null;
  /** Server model label, shown so the user knows what runs. */
  modelLabel: string;
  /** Where the agent's context and settings views render (the center pane). */
  centerSlot: HTMLElement | null;
  /** Tells the app whether the center pane shows the agent view instead of the chart. */
  onCenterChange: (open: boolean) => void;
  /** The slash-command catalog (GET /api/commands); null while it loads or if it failed. */
  commands: CommandCatalog | null;
  /** Set by the ⌘K palette. */
  command: AgentCommandRequest | null;
  /** Opens a file in the center editor at a line (`/check` findings). */
  onOpenFile?: (path: string, line: number) => void;
  /** Shows a component folder on the chart (`/components`). */
  onOpenOnChart?: (folder: string) => void;
  /** Opens the Claims tab beside the inspector (`/claims`). */
  onShowClaims?: () => void;
  /** `/bisect`: opens the Queue tab for a scope (and asks the model for items). */
  onOpenQueue?: (request: QueueRequest) => void;
  /** A model call ended, so the status in the top bar may have changed. */
  onModelCall?: () => void;
}

/** The `message` body of `POST …/start` (no empty image list). */
function messageBody(text: string, images: ImageBody[]) {
  return images.length ? { text, images } : { text };
}

/** Native agent threads: scoped tool use with permission prompts. */
export function AgentPanel({ onModelCall, request, modelLabel: serverLabel, centerSlot, onCenterChange, commands: rootCommands, command, onOpenFile, onOpenOnChart, onShowClaims, onOpenQueue }: Props) {
  const [threads, setThreads] = useState<AgentThreadHeader[]>([]);
  const [thread, setThreadState] = useState<AgentThreadView | null>(null);
  const threadRef = useRef<AgentThreadView | null>(null);
  const setThread = useCallback((next: SetStateAction<AgentThreadView | null>) => {
    const value = typeof next === 'function' ? next(threadRef.current) : next;
    threadRef.current = value;
    setThreadState(value);
  }, []);
  /** A server answer for a thread that is no longer open is dropped. */
  const applyThread = useCallback(
    (updated: AgentThreadView) => {
      if (threadRef.current?.id === updated.id) setThread(updated);
    },
    [setThread],
  );
  const [notes, setNotes] = useState<string[]>([]);
  const [input, setInput] = useState('');
  const [runState, dispatchRun] = useReducer(runStateReducer, IDLE_RUN);
  const busy = runState.kind === 'idle' ? '' : runState.label;
  const running = runState.kind === 'running';
  const setBusy = useCallback((label: string) => dispatchRun(label ? { type: 'op', label } : { type: 'op-end' }), []);
  const [error, setError] = useState('');
  const showError = useCallback((e: unknown) => setError(describeError(e)), []);
  /** Runs `fn` and shows a thrown error; with `label`, the busy line shows it during the call. */
  const guarded = useCallback(
    async (fn: () => Promise<void>, label?: string) => {
      if (label !== undefined) setBusy(label);
      try {
        await fn();
      } catch (e) {
        showError(e);
      } finally {
        if (label !== undefined) setBusy('');
      }
    },
    [showError],
  );
  const [preview, setPreview] = useState<PromptPreview | null>(null);
  /** The view shown in the center pane, or null for the chart. */
  const [center, setCenter] = useState<AgentCenterTab | null>(null);
  const previewOpen = center !== null && center !== 'settings';
  const [models, setModels] = useState<AgentModels | null>(null);
  const [newDraft, setNewDraft] = useState<NewDraft | null>(null);
  /** The pending-context box: closed, shown, or being edited (the draft text). */
  const [contextBox, setContextBox] = useState<{ draft: string | null } | null>(null);
  const [mainId, setMainId] = useState<string | null>(() => readMain());
  const [forkDraft, setForkDraft] = useState<ForkDraft | null>(null);
  const [selectionDraft, setSelectionDraft] = useState<SelectionDraft | null>(null);
  const [listed, setListed] = useState(false);
  const [diff, setDiff] = useState<WorktreeDiff | null>(null);
  /** `/diff`: the diff shown in the center pane, for thread `id`. */
  const [diffView, setDiffView] = useState<{ id: string; diff: WorktreeDiff; path: string | null } | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [hintsOpen, setHintsOpen] = useState(false);
  /** `confirm`: asked once; `dirty`: the server refused because of uncommitted changes. */
  const [removing, setRemoving] = useState<'idle' | 'confirm' | 'dirty'>('idle');
  /** Open change requests agents filed for other components. */
  const [requests, setRequests] = useState<ChangeRequest[]>([]);
  const [requestsOpen, setRequestsOpen] = useState(false);
  /** The `/` popup: its selected row, and whether Esc closed it (typing opens it again). */
  const [popup, setPopup] = useState({ active: 0, closed: false });
  /** `/help <command>`: shown first in the help view. */
  const [helpFocus, setHelpFocus] = useState<string | null>(null);
  /** `/clear`: the view hides the thread's entries before `at`; the history is kept. */
  const [clearedAt, setClearedAt] = useState<{ id: string; at: number } | null>(null);
  /** `/threads`: each increment opens the thread picker. */
  const [threadPicker, setThreadPicker] = useState(0);
  /** `/requests`, `/check`, `/scope`: shown in the center pane while no other agent view is. */
  const [connorView, setConnorView] = useState<ConnorView | null>(null);
  /** `/mcp`, `/hooks`, `/components`, `/feedback`: shown in the center pane like `connorView`. */
  const [inspectView, setInspectView] = useState<InspectView | null>(null);
  /** The catalog with the custom commands of the open thread's scope; the root's until it loads. */
  const [threadCommands, setThreadCommands] = useState<CommandCatalog | null>(null);
  const commands = threadCommands ?? rootCommands;
  /** `/init` on an existing `.connor.md`: the proposal shown in the center pane. */
  const [initView, setInitView] = useState<SpecProposal | null>(null);
  /** `/review`: the running or last review (shown as a Connor view). */
  const [review, setReview] = useState<{ id: string; state: ReviewState } | null>(null);
  /** `/summary edit`: each increment opens the History view's summary editor. */
  const [summaryEdit, setSummaryEdit] = useState(0);
  /** `/archive show`: thread pickers list archived threads too. */
  const [showArchived, setShowArchived] = useState(false);
  /** `/providers`, `/login <provider>`: the Settings view's providers part to show. */
  const [providersFocus, setProvidersFocus] = useState<{ provider: string | null; n: number } | null>(null);
  /** `/delete`: the confirm row; `dirty` = the server refused because of uncommitted changes. */
  const [deleting, setDeleting] = useState<{ force: boolean; dirty: boolean } | null>(null);
  // Leaving the History view drops a pending `/summary edit`, so a later visit shows the summary.
  useEffect(() => {
    if (center !== 'history') setSummaryEdit(0);
  }, [center]);
  const composerRef = useRef<HTMLTextAreaElement>(null);
  /** Sent messages and commands in this browser (↑ ↓, Ctrl+R). */
  const [history, setHistory] = useState<HistoryEntry[]>(() => loadHistory());
  /** ↑ ↓ browsing state. */
  const [recall, setRecall] = useState<Recall | null>(null);
  /** Ctrl+R search popup. */
  const [historySearch, setHistorySearch] = useState(false);
  /** A run is in progress: the composer queues instead of sending. The ref is for callbacks. */
  const runningRef = useRef(false);
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** The message sent during a run; sent when the run ends. */
  const [queued, setQueued] = useState<QueuedMessage | null>(null);
  const queuedRef = useRef<QueuedMessage | null>(null);
  /** The caret in the composer; the `@` picker reads the word at it. */
  const [caret, setCaret] = useState(0);
  /** The `@` picker: the server's files for the query, the active row, and the `@` Esc closed. */
  const [mentionFiles, setMentionFiles] = useState<string[]>([]);
  const [mentionPick, setMentionPick] = useState<{ active: number; closedAt: number | null }>({ active: 0, closedAt: null });
  /** `/rewind`: the reply picker is open. */
  const [rewindOpen, setRewindOpen] = useState(false);
  /** Images pasted or dropped on the composer, sent with the next message. */
  const [images, setImages] = useState<PendingImage[]>([]);
  const [dragging, setDragging] = useState(false);
  /** Notes for the next run's result (e.g. which `@` files were attached). */
  const runPrefixNotes = useRef<string[]>([]);
  /** Where the caret goes once the composer shows a picked `@path` (before the next key). */
  const pendingCaret = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (pendingCaret.current === null) return;
    composerRef.current?.setSelectionRange(pendingCaret.current, pendingCaret.current);
    pendingCaret.current = null;
  }, [input]);

  const refreshModels = useCallback(async () => {
    try {
      const m = await api.agentModels();
      setModels(m);
      return m;
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    void refreshModels();
  }, [refreshModels]);
  // Composer images belong to the open thread.
  useEffect(() => setImages([]), [thread?.id]);
  // The machine diagram shows the run phase of the open thread.
  useEffect(() => publishThread(thread?.id ?? null), [thread?.id]);

  useEffect(() => {
    onCenterChange((center !== null || diffView !== null || connorView !== null || inspectView !== null || initView !== null) && thread !== null);
  }, [center, diffView === null, connorView === null, inspectView === null, initView === null, thread === null, onCenterChange]);
  // Another center view replaces the `/init` proposal (it is discarded).
  useEffect(() => {
    if (center || diffView || connorView || inspectView) setInitView(null);
  }, [center, diffView, connorView, inspectView]);
  // Custom commands (`.connor/commands`) follow the thread's scope; typing `/` reads them again.
  const slashTyped = input.startsWith('/') && !input.startsWith('//');
  useEffect(() => {
    if (!thread?.id) return setThreadCommands(null);
    let live = true;
    setupApi
      .catalog(thread.id)
      .then((c) => live && setThreadCommands(c))
      .catch(() => live && setThreadCommands(null));
    return () => {
      live = false;
    };
  }, [thread?.id, slashTyped]);
  // A context tab replaces the `/diff`, Connor and inspect views; those replace each other.
  useEffect(() => {
    if (center) {
      setDiffView(null);
      setConnorView(null);
      setInspectView(null);
    }
  }, [center]);
  useEffect(() => {
    if (diffView) {
      setConnorView(null);
      setInspectView(null);
    }
  }, [diffView]);
  useEffect(() => {
    if (connorView) {
      setDiffView(null);
      setInspectView(null);
    }
  }, [connorView]);
  useEffect(() => {
    if (inspectView) {
      setDiffView(null);
      setConnorView(null);
    }
  }, [inspectView]);
  useEffect(() => () => onCenterChange(false), [onCenterChange]);

  /** The model Select's value for a choice, or '' when there is none. */
  const keyOf = (choice: AgentModelChoice | null) => (choice ? modelKey(choice) : '');
  const threadModel = thread ? { provider: thread.provider, model: thread.model } : null;

  async function pickModel(choice: AgentModelChoice) {
    if (!thread) return;
    setError('');
    await guarded(async () => {
      applyThread(await api.setAgentModel(thread.id, choice));
      setNotes([`Now on ${modelLabel(choice)}. The history goes to it as it is.`]);
      await refreshList();
    });
  }

  async function saveContext(text: string) {
    if (!thread) return;
    setError('');
    await guarded(async () => {
      applyThread(await api.replaceAgentContext(thread.id, text));
      setContextBox(text.trim() ? { draft: null } : null);
    });
  }

  const refreshRequests = useCallback(async () => {
    try {
      setRequests(await api.requests('open'));
    } catch {
      // The count is a hint; a failed refresh keeps the last one.
    }
  }, []);

  // A different thread: close its diff and any pending remove confirmation.
  useEffect(() => {
    setDiff(null);
    setRemoving('idle');
    setDeleting(null);
    setContextBox(null);
    void refreshRequests();
  }, [thread?.id, refreshRequests]);

  async function acceptRequest(r: ChangeRequest) {
    setError('');
    await guarded(async () => {
      const { thread: opened } = await api.acceptRequest(r.id);
      setThread(opened);
      setNotes([`Opened change request “${clip(r.title, 80)}” as a thread scoped to ${r.component}. Its details go with your first message.`]);
      setRequestsOpen(false);
      await Promise.all([refreshList(), refreshRequests()]);
    }, 'Opening request…');
  }

  async function dismissRequest(r: ChangeRequest) {
    setError('');
    await guarded(async () => {
      await api.dismissRequest(r.id);
      await refreshRequests();
    });
  }

  async function toggleDiff() {
    if (!thread) return;
    if (diff) {
      setDiff(null);
      return;
    }
    setError('');
    await guarded(async () => {
      setDiff(await api.agentDiff(thread.id));
    });
  }

  async function removeWorktree(force: boolean) {
    if (!thread) return;
    setError('');
    try {
      applyThread(await api.removeAgentWorktree(thread.id, force));
      setRemoving('idle');
      setDiff(null);
    } catch (e) {
      const text = String(e);
      if (!force && text.includes('409')) setRemoving('dirty');
      else setError(describeError(e));
    }
  }

  // The preview drives the composer chips; refresh it (debounced) while the panel shows it.
  const threadId = thread?.id;
  useEffect(() => {
    if (!threadId) {
      setPreview(null);
      return;
    }
    const timer = window.setTimeout(
      () => {
        api
          .previewAgent(threadId, previewOpen ? input : '')
          .then(setPreview)
          .catch(() => setPreview(null));
      },
      previewOpen ? 300 : 0,
    );
    return () => window.clearTimeout(timer);
  }, [threadId, previewOpen, previewOpen ? input : '']);

  const refreshList = useCallback(async () => {
    await guarded(async () => {
      setThreads(await api.agentThreads());
      setListed(true);
    });
  }, [guarded]);

  useEffect(() => {
    void refreshList();
  }, [refreshList]);

  // Thread status (working, blocked, done, error) changes while other runs go on: the
  // server sends `thread.attention_changed`; (re)connecting reads the list once too.
  useEffect(() => followAttention(() => {
    api
      .agentThreads()
      .then(setThreads)
      .catch(() => undefined);
  }), []);

  // A hidden tab shows how many threads wait for the user. A browser notification goes
  // out for each thread that newly does, except the open one while the tab shows it;
  // `CONNOR_NOTIFY` turns kinds off.
  const prevThreads = useRef<AgentThreadHeader[]>([]);
  const baseTitle = useRef(document.title);
  const notifySettings = useRef<NotifySettings | null>(null);
  useEffect(() => {
    api
      .notifySettings()
      .then((s) => (notifySettings.current = s))
      .catch(() => undefined);
  }, []);
  useEffect(() => {
    const fresh = newlyNeedingUser(prevThreads.current, threads);
    prevThreads.current = threads;
    document.title = attentionTitle(baseTitle.current, attentionCount(threads), document.hidden);
    if (!('Notification' in window) || Notification.permission !== 'granted') return;
    const context = { openId: thread?.id ?? null, hidden: document.hidden, settings: notifySettings.current };
    for (const t of toNotify(fresh, context)) new Notification('Connor', { body: attentionBody(t) });
    // Only a new list is a reason to notify; the open thread is read as of that moment.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [threads]);
  useEffect(() => {
    const restore = () => {
      document.title = attentionTitle(baseTitle.current, 0, document.hidden);
    };
    document.addEventListener('visibilitychange', restore);
    return () => document.removeEventListener('visibilitychange', restore);
  }, []);

  // This browser's main thread: open it, or create it at the repo root the first time.
  useEffect(() => {
    if (!listed || thread || request) return;
    const known = mainId && threads.some((t) => t.id === mainId);
    if (known) {
      void open(mainId);
      return;
    }
    void (async () => {
      try {
        // The server default; when it has no key, the first model that has one.
        const m = await refreshModels();
        const created = await api.createAgentThread('.', 'Main', m?.default ? undefined : m?.available[0]);
        writeMain(created.id);
        setMainId(created.id);
        // The user may have opened or started a thread while this was in flight.
        setThread((current) => current ?? created);
        await refreshList();
      } catch (e) {
        setError(`Could not create the main thread: ${describeError(e)}`);
      }
    })();
    // Runs once the list is loaded; `open` is stable enough for this one-shot.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [listed]);

  useEffect(() => {
    if (!request) return;
    if (request.threadId) {
      void open(request.threadId);
      return;
    }
    if (request.ask) {
      setSelectionDraft({
        scope: request.scope,
        goal: request.goal,
        context: request.context ?? '',
        where: 'new',
        target: thread?.id ?? mainId ?? '',
        model: keyOf(initialModel(models, threadModel)),
      });
      return;
    }
    void startThread(request.scope, request.goal, request.context);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request]);

  async function startThread(scope: string, goal: string, context?: string, model?: string) {
    setError('');
    await guarded(async () => {
      let created = await api.createAgentThread(scope, goal, parseModelKey(model ?? '') ?? undefined);
      if (context?.trim()) created = await api.addAgentContext(created.id, context);
      setThread(created);
      setNotes(context?.trim() ? ['The selection is attached to your next message. Open “Context attached” to read or edit it.'] : []);
      await refreshList();
    }, 'Creating thread…');
  }

  /** `/issue <ref>`: a new thread from a GitHub issue or pull request. */
  async function startFromIssue(scope: string, issue: string, model?: string) {
    if (!issue.trim()) return setError('Usage: /issue <number, owner/repo#number or URL>');
    setError('');
    await guarded(async () => {
      const created = await api.createAgentThreadFromIssue(scope, issue.trim(), parseModelKey(model ?? '') ?? undefined);
      setThread(created);
      setNotes(['The issue text is attached to your next message. Open “Context attached” to read or edit it.']);
      await refreshList();
    }, 'Reading the issue…');
  }

  async function continueWith(id: string, context: string) {
    setError('');
    await guarded(async () => {
      setThread(await api.addAgentContext(id, context));
      setNotes(['The selection is attached to your next message. Open “Context attached” to read or edit it.']);
    });
  }

  async function fork(draft: ForkDraft) {
    if (!thread) return;
    setError('');
    await guarded(async () => {
      const forked = await api.forkAgent(thread.id, {
        keep: draft.keep,
        goal: draft.goal.trim() || undefined,
        scope: draft.scope.trim() || undefined,
        mode: draft.mode,
        ...(parseModelKey(draft.model) ?? {}),
      });
      setThread(forked);
      setNotes([`Forked from ${threadTitle(thread)}`]);
      setForkDraft(null);
      await refreshList();
    }, draft.mode === 'summary' ? 'Forking and summarizing…' : 'Forking…');
  }

  async function open(id: string, keepError = false) {
    if (!keepError) setError('');
    setClearedAt(null);
    await guarded(async () => {
      const opened = await api.agentThread(id);
      setThread(opened);
      setNotes([]);
      await api.markAgentThreadSeen(id);
      setThreads(await api.agentThreads());
      if (opened.running && !runningRef.current) followOpenRun(id);
    });
  }

  /** Starts a run on the server and follows it until it ends. */
  async function run(label: string, start: () => Promise<AgentRunStarted>) {
    dispatchRun({ type: 'run', label });
    if ('Notification' in window && Notification.permission === 'default') void Notification.requestPermission();
    setError('');
    runningRef.current = true;
    const startedOn = thread?.id;
    let response: AgentRunResponse | null = null;
    try {
      const started = await start();
      applyThread(started.thread);
      response = await waitForRun(started.thread.id, (event) => progressEvent(started.thread.id, event));
      onModelCall?.();
      const stillOpen = threadRef.current?.id === response.thread.id;
      applyThread(response.thread);
      if (stillOpen) {
        setNotes([...runPrefixNotes.current.splice(0), ...runNotes(response)]);
        await api.markAgentThreadSeen(response.thread.id);
      } else runPrefixNotes.current.splice(0);
    } catch (e) {
      setError(describeError(e));
      onModelCall?.();
      if (startedOn && threadRef.current?.id === startedOn) {
        // The server saves the thread even when the model call fails; show what it kept.
        void open(startedOn, true);
      }
    } finally {
      dispatchRun({ type: 'run-end' });
      runningRef.current = false;
      // The run may have filed change requests or started delegated threads.
      void refreshRequests();
      void refreshList();
    }
    afterRun(runOutcome(response));
  }

  /** Asks the server to stop the run; the run's own answer ends it in the UI. */
  async function stopRun() {
    const id = thread?.id;
    if (!id) return;
    dispatchRun({ type: 'run', label: 'Stopping…' });
    await guarded(async () => {
      await api.cancelAgent(id);
    });
  }

  /** A progress event of a running run: refresh what the server saved so far. */
  function progressEvent(id: string, event: AgentEvent) {
    if (isPhaseEvent(event)) publishPhase(id, event);
    if (refreshTimer.current) return;
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = null;
      void api
        .agentThread(id)
        .then(applyThread)
        .catch(() => undefined);
    }, 400);
  }

  /** Opened a thread with a run this page did not start (a reload): follow it. */
  function followOpenRun(id: string) {
    void run('Agent working…', async () => ({ running: true, thread: await api.agentThread(id) }));
  }

  function setQueue(next: QueuedMessage | null) {
    queuedRef.current = next;
    setQueued(next);
  }

  /** After a run: send the queued message, keep it (paused), or put it back in the input. */
  function afterRun(outcome: RunOutcome) {
    const step = queueAfterRun(queuedRef.current, outcome);
    if (step.kind === 'wait') return;
    setQueue(null);
    if (step.kind === 'send') {
      void run('Agent working…', () => sendWithMentions(step.thread, step.text));
      return;
    }
    setInput((current) => (current ? `${step.text}\n${current}` : step.text));
    setNotes((n) => [...n, 'The queued message was not sent; it is back in the input.']);
  }

  /** Adds a sent message or command to this browser's history. */
  function remember(text: string) {
    setRecall(null);
    setHistory((list) => {
      const next = pushHistory(list, thread?.id ?? null, text);
      if (next !== list) saveHistory(next);
      return next;
    });
  }

  /** Sends `message` with the composer's images, or queues it while a run is in progress. */
  function send(message: string) {
    const text = message.trim();
    if (!thread || (!text && !images.length)) return;
    if (runningRef.current && images.length) {
      setError('Images are sent when the run ends; send the message again then.');
      return;
    }
    setInput('');
    if (text) remember(text);
    if (runningRef.current) {
      setQueue(queuePush(queuedRef.current, thread.id, text));
      return;
    }
    const attached = imageBodies(images);
    setImages([]);
    void run('Agent working…', () => sendWithMentions(thread.id, text, attached));
  }

  /** Attaches the files the message mentions (`@path`), then sends it (`@@` → `@`). */
  async function sendWithMentions(id: string, text: string, attached: ReturnType<typeof imageBodies> = []): Promise<AgentRunStarted> {
    const parsed = parseMentions(text);
    if (!parsed.paths.length) return api.startAgent(id, { message: messageBody(parsed.message, attached) });
    const mentioned = await api.attachMentions(id, text);
    // The transcript shows the attached files (a `notice` entry); only a skip the thread
    // keeps no note of (a folder, a path outside the repo) is said here.
    const unlogged = unloggedSkips(mentioned.skipped);
    if (unlogged) runPrefixNotes.current.push(unlogged);
    return api.startAgent(id, { message: messageBody(mentioned.message, attached) });
  }

  /** Reads pasted or dropped image files into thumbnails; says why a file was left out. */
  function attachFiles(files: File[]) {
    const picked = imageFiles(files);
    if (!picked.length) return;
    const bad = picked.map(imageError).filter((e): e is string => !!e);
    const ok = picked.filter((f) => !imageError(f));
    void Promise.all(
      ok.map(
        (file) =>
          new Promise<PendingImage>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () =>
              resolve({
                id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
                name: imageName(file.name, file.type),
                mediaType: file.type,
                size: file.size,
                dataUrl: String(reader.result),
              });
            reader.onerror = () => reject(new Error(`${file.name}: cannot read the file`));
            reader.readAsDataURL(file);
          }),
      ),
    )
      .then((read) => {
        setImages((current) => {
          const next = addImages(current, read);
          const errors = [...bad, ...next.errors];
          setError(errors.join('\n'));
          return next.images;
        });
      })
      .catch(showError);
  }

  /** `/queue`: show the queued message; `/queue clear`: drop it. */
  function queueCommand(arg?: string) {
    const action = arg?.trim() ?? '';
    const current = queuedRef.current;
    if (action === 'clear') {
      setQueue(null);
      setNotes([current ? 'Dropped the queued message.' : 'Nothing is queued.']);
      return;
    }
    if (action) {
      setError('Usage: /queue [clear]');
      return;
    }
    setNotes([current ? `Queued (${current.count} message(s), sent when the run ends): ${current.text}` : 'Nothing is queued.']);
  }

  /** ↑ / ↓ in a one-line composer: older / newer sent messages of this thread. */
  function recallKey(up: boolean): boolean {
    if (!thread || !canRecall(input, recall)) return false;
    const texts = threadHistory(history, thread.id);
    let next: { recall: Recall | null; text: string } | null;
    if (up) {
      const older = recallOlder(texts, recall, input);
      next = older && { recall: older, text: older.shown };
    } else {
      next = recallNewer(texts, recall, input);
    }
    if (!next) return false;
    setRecall(next.recall);
    setInput(next.text);
    setPopup({ active: 0, closed: true });
    return true;
  }

  function openHelp(name?: string) {
    if (name && commands && !findCommand(commands.commands, name)) {
      const hint = suggestCommand(commands.commands, name);
      setError(`Unknown command \`/${name.replace(/^\/+/, '')}\`${hint ? `; did you mean \`/${hint}\`?` : ''}`);
      return;
    }
    setHelpFocus(name ?? null);
    setCenter('help');
  }

  /**
   * Slash commands in the web UI, by name. Each command group adds its entries under its
   * heading; the catalog (GET /api/commands) describes them, this maps them to actions.
   */
  const commandHandlers: Record<string, (args: string[]) => void> = {
    // Thread group (#265)
    help: (args) => openHelp(args[0]),
    new: (args) => void startThread(thread?.scope ?? '.', args[0] ?? '', undefined, keyOf(initialModel(models, threadModel))),
    issue: (args) => void startFromIssue(thread?.scope ?? '.', args[0] ?? '', keyOf(initialModel(models, threadModel))),
    fork: () => thread && void fork({ goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) }),
    clear: () => thread && setClearedAt({ id: thread.id, at: thread.transcript.length }),
    threads: () => setThreadPicker((n) => n + 1),
    // Model group (#266): no argument shows (read-only, also during a run); an argument changes the thread.
    model: (args) => {
      if (!thread) return;
      if (!args[0]) return setCenter('settings');
      if (busy) return setError('A run is in progress; `/model <provider/model>` waits for it.');
      const choice = parseModelArg(args[0], thread.provider);
      if ('error' in choice) return setError(choice.error);
      void pickModel(choice);
    },
    effort: (args) => {
      if (!thread) return;
      if (!args[0]) {
        void api
          .agentStatus(thread.id)
          .then((s) => setNotes([effortLine(s)]))
          .catch(showError);
        return;
      }
      if (busy) return setError('A run is in progress; `/effort <level>` waits for it.');
      void api
        .setAgentEffort(thread.id, args[0])
        .then((t) => {
          applyThread(t);
          setNotes([`Effort ${t.effort} for this thread.`]);
        })
        .catch(showError);
    },
    status: () => setCenter('status'),
    // History group (#267)
    compact: (args) => {
      if (!thread) return;
      void run(args[0] ? `Compacting (focus: ${clip(args[0], 40)})…` : 'Compacting…', () => api.startAgent(thread.id, { compact: args[0] ? { focus: args[0] } : {} })).then(() => setCenter('history'));
    },
    summary: (args) => {
      const action = parseSummaryArg(args[0]);
      if (action.kind === 'error') {
        // Keep the typed line so it can be fixed.
        setInput(`/summary ${args[0] ?? ''}`);
        return setError(action.error);
      }
      setCenter('history');
      if (action.kind === 'edit') {
        if (busy) return setError('`/summary edit` waits for the run to end.');
        setSummaryEdit((n) => n + 1);
      }
    },
    handoff: () => {
      if (!thread) return;
      const from = thread;
      void (async () => {
        setError('');
        try {
          // Compact first when there is history but no summary.
          if (!from.summary && from.transcript.length > 0) {
            setBusy('Compacting before the handoff…');
            await api.compactAgent(from.id);
          }
          setBusy('Handing off…');
          const fresh = await api.handoffAgent(from.id);
          setThread(fresh);
          setNotes([`Handed off from ${threadTitle(from)}${fresh.summary ? ' with its summary' : ''}.`]);
          await refreshList();
        } catch (e) {
          setError(describeError(e));
        } finally {
          setBusy('');
        }
      })();
    },
    context: (args) => {
      const action = parseContextArg(args[0]);
      if (action.kind === 'error') {
        // Keep the typed line so it can be fixed.
        setInput(`/context ${args[0] ?? ''}`);
        return setError(action.error);
      }
      if (action.kind === 'view') return setCenter('system');
      if (!thread) return;
      if (busy) return setError(`\`/context ${action.kind}\` waits for the run to end.`);
      if (action.kind === 'clear') return void saveContext('');
      void api
        .addAgentContext(thread.id, action.text)
        .then((updated) => {
          applyThread(updated);
          setContextBox({ draft: null });
        })
        .catch(showError);
    },
    // Worktree group (#268)
    diff: (args) => {
      if (!thread) return;
      const wt = thread.worktree;
      if (!wt) return setNotes(['This thread works in place (no worktree): its changes are in the main tree (git diff).']);
      if (!wt.exists) return setError('The worktree folder was removed; the next run restores it from the branch.');
      const id = thread.id;
      api
        .agentDiff(id)
        .then((d) => {
          setCenter(null);
          setDiffView({ id, diff: d, path: args[0] ?? null });
        })
        .catch(showError);
    },
    worktree: (args) => {
      if (!thread) return;
      const wt = thread.worktree;
      if (!wt) return setNotes(['This thread works in place (no worktree): its changes are in the main tree.']);
      const parsed = worktreeAction(args);
      if ('error' in parsed) return setError(parsed.error);
      if (parsed.action === 'merge-command') {
        const cmd = mergeCommand(wt.branch);
        void navigator.clipboard?.writeText(cmd).catch(() => {});
        return setNotes([`Copied: ${cmd}`]);
      }
      if (parsed.action === 'remove') {
        if (busy) return setError('The agent is working; `/worktree remove` waits for it to finish.');
        const parent = threads.find((t) => t.id === thread.id)?.delegated_by_call ? thread.parent : null;
        if (parent) return setError(`This thread was delegated by ${parent} and shares its worktree; remove it from the parent thread.`);
        setDiffView(null);
        // Uncommitted changes without --force: the server refuses and the worktree row asks again.
        return void removeWorktree(parsed.force);
      }
      if (!wt.exists) return setNotes(worktreeLines(wt, null));
      api
        .agentDiff(thread.id)
        .then((d) => setNotes(worktreeLines(wt, d.uncommitted)))
        .catch(showError);
    },
    // Connor group (#269)
    requests: (args) => {
      const { action, rest } = splitAction(args[0]);
      if (!action) {
        void refreshRequests();
        setCenter(null);
        setConnorView({ kind: 'requests' });
        return;
      }
      if ((action !== 'accept' && action !== 'dismiss') || !rest) {
        setError('Use /requests, /requests accept <id> or /requests dismiss <id>.');
        return;
      }
      if (action === 'accept' && busy) {
        setError('A run is in progress; /requests accept waits for it.');
        return;
      }
      void (async () => {
        const found = requests.find((r) => r.id === rest) ?? (await api.requests('open').catch(() => [])).find((r) => r.id === rest);
        if (!found) {
          setError(`No open change request \`${rest}\`; /requests lists them.`);
        } else if (action === 'accept') {
          setConnorView(null);
          await acceptRequest(found);
        } else {
          await dismissRequest(found);
        }
      })();
    },
    check: (args) => {
      setCenter(null);
      setConnorView({ kind: 'check', component: args[0], nonce: Date.now() });
    },
    scope: (args) => {
      const { action, rest } = splitAction(args[0]);
      if (!action) {
        setCenter(null);
        setConnorView({ kind: 'scope', nonce: Date.now() });
        return;
      }
      if (action !== 'revoke' || !rest) {
        setError('Use /scope or /scope revoke <item>. The scope widens only through “allow always” on a write.');
        return;
      }
      if (busy || !thread) {
        setError('A run is in progress; /scope revoke waits for it.');
        return;
      }
      const id = thread.id;
      void (async () => {
        try {
          const grant = pickGrant((await connorApi.grants(id)).grants, rest);
          if (!grant) {
            setError(`No remembered approval \`${rest}\`; /scope lists them.`);
            return;
          }
          await connorApi.revokeGrant(id, grant);
          setNotes([`Revoked ${grant.kind} “${grant.label}”.`]);
          await open(id);
          setCenter(null);
          setConnorView({ kind: 'scope', nonce: Date.now() });
        } catch (e) {
          setError(describeError(e));
        }
      })();
    },
    // Review group (#263 P2)
    review: (args) => {
      if (!thread) return;
      const parsed = parseReviewArg(args[0]);
      if (parsed.kind === 'send') return void sendReview();
      const id = thread.id;
      setReview({ id, state: { status: 'running', label: parsed.base ? `the changes vs ${parsed.base}` : thread.worktree ? `branch ${thread.worktree.branch}` : 'the changes' } });
      setCenter(null);
      setConnorView({ kind: 'review', nonce: Date.now() });
      void reviewApi
        .review(id, parsed.base)
        .then((report) => setReview((r) => (r?.id === id ? { id, state: { status: 'done', report } } : r)))
        .catch((e) => setReview((r) => (r?.id === id ? { id, state: { status: 'error', error: describeError(e) } } : r)));
    },
    bisect: (args) => {
      if (!thread) return;
      const { queue, note } = bisectRequest(args[0], thread.id, thread.scope, thread.goal);
      if (!onOpenQueue) return setError('The review queue is not available here.');
      if (note) setNotes([note]);
      onOpenQueue(queue);
    },
    // Input group (#270)
    queue: (args) => queueCommand(args[0]),
    // Rewind, copy and export (#263 P1)
    rewind: () => {
      if (!thread) return;
      if (!finishedReplies(thread.transcript).length) return setError('Nothing to rewind to: the thread has no finished reply yet.');
      setRewindOpen(true);
    },
    copy: (args) => {
      if (!thread) return;
      const pick = replyToCopy(thread.transcript, args[0]);
      if ('error' in pick) return setError(pick.error);
      const which = pick.n === 1 ? 'the last reply' : `reply ${pick.n} from the end`;
      void copyText(pick.text, { clipboard: navigator.clipboard ?? null, selectCopy })
        .then((how) => setNotes([`Copied ${which} (${pick.text.length} chars)${how === 'selection' ? ' with the selection fallback' : ''}.`]))
        .catch(showError);
    },
    export: (args) => {
      if (!thread) return;
      const id = thread.id;
      const name = args.map((a) => a.trim()).find((a) => a && a !== '--force') ?? exportFileName(id);
      void api
        .exportAgent(id)
        .then((markdown) => {
          downloadText(name, markdown);
          setNotes([`Downloaded ${name}.`]);
        })
        .catch(showError);
    },
    // Inspect group (#263 P1)
    mcp: (args) => {
      if (!thread) return;
      const parsed = parseMcpArg(args[0]);
      if (parsed.kind === 'error') return setError(parsed.error);
      if (parsed.kind === 'list') return showInspect('mcp');
      if (busy) return setError('A run is in progress; /mcp restart waits for it.');
      setBusy(`Restarting MCP server ${parsed.name}…`);
      void inspectApi
        .restartMcp(thread.id, parsed.name)
        .then((s) => {
          setNotes([s.state === 'running' ? `MCP server ${s.name} is running (${s.tools.length} tool(s)).` : `MCP server ${s.name} did not start: ${s.state === 'failed' ? s.error : s.state}`]);
          showInspect('mcp');
        })
        .catch(showError)
        .finally(() => setBusy(''));
    },
    hooks: () => showInspect('hooks'),
    spec: (args) => {
      const { component } = parseSpecArg(args[0]);
      const scope = thread?.scope ?? '.';
      void inspectApi
        .components()
        .then((list) => {
          const target = specTarget(list, scope, component);
          if ('error' in target) return setError(target.error);
          // The file editor shows in the center pane once no agent view covers it.
          setCenter(null);
          setDiffView(null);
          setConnorView(null);
          setInspectView(null);
          onOpenFile?.(target.file, 1);
        })
        .catch(showError);
    },
    components: () => showInspect('components'),
    claims: () => onShowClaims?.(),
    feedback: () => showInspect('feedback'),
    goal: (args) => {
      if (!thread) return;
      if (args[0] === undefined) return setNotes([`Goal: ${thread.goal.trim() || '(none)'}. /goal <text> changes it.`]);
      void inspectApi
        .setGoal(thread.id, args[0])
        .then((t) => {
          applyThread(t);
          setNotes([`Goal changed to “${clip(t.goal, 80)}”; the model sees it from the next call.`]);
          return refreshList();
        })
        .catch(showError);
    },
    rename: (args) => {
      if (!thread) return;
      void inspectApi
        .setTitle(thread.id, args[0] ?? '')
        .then((t) => {
          applyThread(t);
          setNotes([t.title ? `Thread title: “${t.title}”.` : 'Title removed; lists show the goal.']);
          return refreshList();
        })
        .catch(showError);
    },
    // Account group (#263 P2): provider keys for this server process, archive, delete.
    providers: () => showProviders(null),
    login: (args) => {
      const parsed = parseProviderArg(args[0]);
      if ('error' in parsed) return setError(parsed.error);
      showProviders(parsed.provider);
      setNotes([`Paste the ${parsed.provider} key in Settings → Providers. The server keeps it in memory for this process only: it is never written to disk, logged or shown again.`]);
    },
    logout: (args) => {
      const parsed = parseProviderArg(args[0]);
      if ('error' in parsed) return setError(parsed.error);
      void (async () => {
        await guarded(async () => {
          const before = await accountApi.providers();
          const had = before.providers.find((p) => p.provider === parsed.provider)?.sessionKey ?? false;
          const after = await accountApi.clearKey(parsed.provider);
          setNotes([logoutNote(parsed.provider, had, after)]);
          setProvidersFocus((f) => ({ provider: null, n: (f?.n ?? 0) + 1 }));
          await refreshModels();
        });
      })();
    },
    archive: (args) => {
      const parsed = parseArchiveArg(args[0]);
      if ('error' in parsed) return setError(parsed.error);
      if (parsed.action === 'show' || parsed.action === 'hide') {
        setShowArchived(parsed.action === 'show');
        return setNotes([parsed.action === 'show' ? 'Thread lists show archived threads too (marked archived). /archive hide hides them.' : 'Archived threads are hidden from thread lists.']);
      }
      if (!thread) return setError('Open a thread first; /archive acts on the open thread.');
      void archiveThread(thread.id, parsed.action === 'on');
    },
    delete: (args) => {
      const parsed = parseDeleteArg(args[0]);
      if ('error' in parsed) return setError(parsed.error);
      if (!thread) return;
      const parent = threads.find((t) => t.id === thread.id)?.delegated_by_call ? thread.parent : null;
      if (parent) return setError(`This thread was delegated by ${parent} and shares its worktree; delete the parent thread (it deletes its delegated threads too), or /archive this one.`);
      setDeleting({ force: parsed.force, dirty: false });
    },
    // Mode group (#263 P1): plan mode; `!cmd` lines are handled in `submit`.
    plan: (args) => {
      if (!thread) return;
      const on = planArg(args[0], !!thread.plan);
      if (typeof on !== 'boolean') return setError(on.error);
      void setPlan(on);
    },
    // Setup group (#263 P2): custom commands run in `submit` (`runCustom`).
    init: (args) => {
      const parsed = parseInitArg(args[0]);
      if ('error' in parsed) return setError(parsed.error);
      void runInit(parsed.component);
    },
  };

  /** A custom command: the server expands it; a different `scope` starts a new thread
   *  there, a `model` switches the thread; then the prompt is sent as the user message. */
  async function runCustom(name: string, args: string) {
    if (!thread) return;
    setError('');
    try {
      const expanded = await setupApi.expand(thread.id, name, args);
      const plan = customRunPlan(expanded, thread.scope);
      let target = thread;
      if (plan.newScope) {
        setBusy(`Starting a thread in ${plan.newScope}…`);
        target = await api.createAgentThread(plan.newScope, `/${expanded.name} ${args}`.trim(), parseModelKey(keyOf(threadModel)) ?? undefined);
        setThread(target);
      }
      if (plan.model) {
        const choice = parseModelArg(plan.model, target.provider);
        if ('error' in choice) throw new Error(`/${expanded.name}: ${choice.error}`);
        target = await api.setAgentModel(target.id, choice);
        setThread(target);
      }
      runPrefixNotes.current.push(...plan.notes, `/${expanded.name}: custom command from ${expanded.source}.`);
      const id = target.id;
      await run('Agent working…', () => sendWithMentions(id, expanded.prompt));
    } catch (e) {
      setError(describeError(e));
    } finally {
      setBusy('');
      void refreshList();
    }
  }

  /** `/init [component]`: writes a missing `.connor.md`, or shows the model's proposal. */
  async function runInit(component: string | undefined) {
    setError('');
    await guarded(async () => {
      const result = await setupApi.init(thread?.id, component);
      const note = initNote(result);
      if (note) setNotes([note]);
      if (result.kind === 'proposal' && result.diff) {
        setCenter(null);
        setDiffView(null);
        setConnorView(null);
        setInspectView(null);
        setInitView(result);
      }
    }, 'Reading the code for /init…');
  }

  async function applyInit(proposal: SpecProposal) {
    await guarded(async () => {
      const { file } = await setupApi.applyInit(proposal);
      setInitView(null);
      setNotes([`/init wrote ${file}.`]);
    }, 'Writing…');
  }

  /** `/review` "Send to agent": the findings go with the next message as a `[context]` note. */
  async function sendReview() {
    if (!thread) return;
    const done = review?.id === thread.id && review.state.status === 'done' ? review.state.report : null;
    if (!done) return setError('No review for this thread yet; run /review first.');
    if (runningRef.current) return setError('A run is in progress; the review is sent when it ends.');
    await guarded(async () => {
      applyThread(await api.addAgentContext(thread.id, done.contextNote));
      setConnorView(null);
      setNotes([`Review findings added as context to your next message (${done.findings.length} finding(s)); say “fix these”.`]);
    });
  }

  /** The `/diff` view's Send: its line comments go to the thread as one user message. */
  function sendDiffComments(message: string): boolean {
    if (!thread) return false;
    if (runningRef.current) {
      setError('A run is in progress; send the comments when it ends.');
      return false;
    }
    const id = thread.id;
    setDiffView(null);
    void run('Agent working…', () => api.startAgent(id, { message: { text: message } }));
    return true;
  }

  /** `/providers`, `/login`: the Settings view, scrolled to the providers. */
  function showProviders(provider: string | null) {
    void refreshModels();
    setProvidersFocus((f) => ({ provider, n: (f?.n ?? 0) + 1 }));
    setCenter('settings');
  }

  async function archiveThread(id: string, archived: boolean) {
    setError('');
    await guarded(async () => {
      await accountApi.archive(id, archived);
      setNotes([archived ? 'Archived: thread lists hide this thread once another one is open (/archive show lists archived threads). /archive off shows it again.' : 'The thread is in thread lists again.']);
      await refreshList();
    });
  }

  /** Deletes the open thread after the confirm row; the branch stays. */
  async function deleteThread(force: boolean) {
    if (!thread) return;
    const id = thread.id;
    setError('');
    try {
      const done = await accountApi.deleteThread(id, force);
      setDeleting(null);
      if (id === mainId) {
        clearMain();
        setMainId(null);
      }
      setCenter(null);
      setDiffView(null);
      setConnorView(null);
      setInspectView(null);
      setThread(null);
      setNotes([done.notice]);
      await refreshList();
    } catch (e) {
      if (!force && String(e).includes('409')) setDeleting({ force: false, dirty: true });
      else setError(describeError(e));
    }
  }

  /** Shows an inspect view in the center pane (it needs an open thread). */
  function showInspect(kind: InspectView['kind']) {
    if (!thread) return setError(`Open or start a thread first; /${kind} shows in the center pane.`);
    setCenter(null);
    setInspectView({ kind, nonce: Date.now() });
  }

  /** Plan mode on or off for the open thread. */
  async function setPlan(on: boolean) {
    if (!thread) return;
    if (runningRef.current) return setError('A run is in progress; plan mode changes when it ends.');
    await guarded(async () => {
      applyThread(await api.setAgentPlan(thread.id, on));
      setNotes([on ? 'Plan mode on: the agent reads and proposes; writes and other commands are refused.' : 'Plan mode off: the agent may change files again.']);
    });
  }

  /** A `!` line: run the command through the agent's gate, or send `!!text` as `!text`. */
  function submitBang(text: string, line: NonNullable<ReturnType<typeof parseBang>>) {
    if (line.kind === 'error') return setError(line.error);
    if (line.kind === 'message') return send(line.text);
    if (!thread) return;
    if (runningRef.current) return setError('A run is in progress; `!` commands wait for it.');
    setInput('');
    setError('');
    remember(text.trim());
    void run(`Running ${clip(line.argv.join(' '), 40)}…`, () => api.startAgent(thread.id, { command: { argv: line.argv } }));
  }

  /** Runs a `/command` line, or sends the text (`//x` sends `/x`). Errors keep the input. */
  function submit(text: string) {
    if (!text.trim() && images.length) return send('');
    const bang = parseBang(text);
    if (bang) return submitBang(text, bang);
    if (!commands && /^\s*\/(?!\/)/.test(text)) {
      setError('Commands are still loading; try again, or start with // to send a /.');
      return;
    }
    const line = commands ? parseCommandLine(text, commands.commands) : ({ kind: 'message', text } as const);
    if (line.kind === 'error') {
      setError(line.error);
      return;
    }
    if (line.kind === 'message') {
      send(line.text);
      return;
    }
    const { spec, args } = line.command;
    const blocked = commandBlocked(spec, { busy: !!busy, hasThread: !!thread });
    const custom = spec.custom;
    const handler = custom ? (a: string[]) => void runCustom(custom.name, a[0] ?? '') : commandHandlers[spec.name];
    if (blocked || !handler) {
      setError(blocked ?? `\`/${spec.name}\` is not available in the web UI yet.`);
      return;
    }
    setInput('');
    setError('');
    setPopup({ active: 0, closed: false });
    remember(text.trim());
    handler(args);
  }

  /** A pick in the `/` popup: run it, or complete it when it needs arguments. */
  function pickCommand(spec: CommandSpec) {
    if (needsArgs(spec)) {
      setInput(completion(spec));
      composerRef.current?.focus();
    } else {
      submit(`/${spec.name}`);
    }
  }

  // A command from the ⌘K palette, once a thread is open.
  const handledCommand = useRef(0);
  useEffect(() => {
    if (!command || handledCommand.current === command.nonce || !thread) return;
    handledCommand.current = command.nonce;
    if (command.run) {
      submit(command.line);
    } else {
      setInput(command.line);
      setPopup({ active: 0, closed: true });
      composerRef.current?.focus();
    }
    // `submit` reads this render's state; the nonce makes this a one-shot per request.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [command, thread?.id]);

  const mention = historySearch ? null : activeMention(input, caret);
  const mentionOpen = mention !== null && mention.start !== mentionPick.closedAt;
  const mentionQuery = mentionOpen ? mention.query : null;
  const mentionItems = mentionOpen && thread ? rankFiles(mentionFiles, mention.query, thread.scope) : [];
  const mentionActive = Math.min(mentionPick.active, Math.max(mentionItems.length - 1, 0));
  // The `@` picker asks the server (debounced); the last list filters at once meanwhile.
  useEffect(() => {
    if (mentionQuery === null || !threadId) return;
    const scope = thread?.scope ?? '.';
    const timer = window.setTimeout(() => {
      api
        .files(mentionQuery, scope, threadId)
        .then((r) => setMentionFiles(r.files))
        .catch(() => setMentionFiles([]));
    }, 120);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mentionQuery, threadId]);

  /** A pick in the `@` picker: `@path ` replaces the typed mention. */
  function pickMention(path: string) {
    if (!mention) return;
    const next = insertMention(input, mention.start, caret, path);
    setInput(next.text);
    setCaret(next.caret);
    setMentionPick({ active: 0, closedAt: null });
    pendingCaret.current = next.caret;
  }

  const query = popupQuery(input);
  const popupCommands = commands && query !== null && !popup.closed && !historySearch ? completeCommands(commands.commands, query) : [];
  const popupActive = Math.min(popup.active, Math.max(popupCommands.length - 1, 0));
  const shownFrom = thread && clearedAt?.id === thread.id ? Math.min(clearedAt.at, thread.transcript.length) : 0;

  const closeCenter = useCallback(() => setCenter(null), []);
  const closeDiffView = useCallback(() => setDiffView(null), []);

  function decide(decision: AgentDecision) {
    if (!thread) return;
    if (thread.running) {
      // A CLI agent asks inside its run: the answer goes to that run, which this page
      // already follows.
      void api
        .startAgent(thread.id, { decision: { decision } })
        .then((started) => applyThread({ ...started.thread, pending: null }))
        .catch((e) => setError(describeError(e)));
      return;
    }
    void run('Continuing…', () => api.startAgent(thread.id, { decision: { decision } }));
  }

  const tabs = thread
    ? contextTabs(preview, {
        messages: thread.transcript.filter((e) => e.kind === 'user' || e.kind === 'assistant').length,
        contextTokens: thread.contextTokens,
        summary: thread.summary,
      })
    : [];

  const labelContext = { nowMs: Date.now(), scope: thread?.scope ?? null, mainId };

  return (
    <div className="agent-panel">
      <div className="agent-head">
        <Select
          value={thread?.id ?? ''}
          openSignal={threadPicker}
          aria-label="Agent thread"
          placeholder={threads.length ? 'Open a thread…' : 'No agent threads yet'}
          options={threadTree(visibleThreads(threads, showArchived, thread?.id ?? null), mainId).map(({ thread: t, depth }) => {
            // The open thread has its transcript and its newest title and goal.
            const row = threadLabel(t.id === thread?.id ? { ...t, title: thread.title ?? undefined, goal: thread.goal, transcript: thread.transcript } : t, labelContext);
            return {
              value: t.id,
              label: `${'\u2003'.repeat(depth)}${depth ? '└ ' : ''}${row.label}`,
              detail: row.detail,
              hint: `${t.id} · ${t.model}`,
            };
          })}
          onChange={(id) => void open(id)}
        />
        <button
          className="icon ghost"
          disabled={!thread || !!busy || !!thread.pending}
          title="Fork this thread after its last finished reply"
          aria-label="Fork thread"
          onClick={() => thread && setForkDraft({ goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) })}
        >
          <Icon name="fork" />
        </button>
        <button
          className="icon ghost"
          disabled={!!busy}
          title="New thread"
          aria-label="New thread"
          onClick={() => {
            void refreshModels();
            setNewDraft({ scope: '.', goal: '', model: keyOf(initialModel(models, threadModel)) });
          }}
        >
          <Icon name="plus" />
        </button>
        <div className="agent-menu-wrap">
          <button
            className="icon ghost"
            disabled={!thread}
            aria-label="Thread actions"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen((o) => !o)}
          >
            <Icon name="more" />
          </button>
          {menuOpen && thread && (
            <div className="agent-menu" role="menu" onMouseLeave={() => setMenuOpen(false)}>
              <button
                role="menuitem"
                disabled={!!busy || !!thread.pending || thread.transcript.length === 0}
                title="Summarize older turns now (also happens automatically above 150k tokens)"
                onClick={() => {
                  setMenuOpen(false);
                  void run('Compacting…', () => api.startAgent(thread.id, { compact: {} }));
                }}
              >
                Compact history
              </button>
              <button
                role="menuitem"
                disabled={!!busy}
                title="Start a fresh thread with the same scope, goal and summary"
                onClick={() => {
                  setMenuOpen(false);
                  void api
                    .handoffAgent(thread.id)
                    .then(async (fresh) => {
                      setThread(fresh);
                      setNotes([`Handed off from ${thread.id}`]);
                      await refreshList();
                    })
                    .catch(showError);
                }}
              >
                Hand off to a fresh thread
              </button>
              <button
                role="menuitem"
                disabled={!!busy}
                title="Hide this thread from thread lists; /archive off shows it again"
                onClick={() => {
                  setMenuOpen(false);
                  void archiveThread(thread.id, !threads.find((t) => t.id === thread.id)?.archived);
                }}
              >
                {threads.find((t) => t.id === thread.id)?.archived ? 'Unarchive thread' : 'Archive thread'}
              </button>
              <button
                role="menuitem"
                onClick={() => {
                  setMenuOpen(false);
                  setShowArchived((on) => !on);
                }}
              >
                {showArchived ? 'Hide archived threads' : `Show archived threads (${threads.filter((t) => t.archived).length})`}
              </button>
              {thread.worktree?.exists && removing === 'idle' && !threads.find((t) => t.id === thread.id)?.delegated_by_call && (
                <button
                  role="menuitem"
                  disabled={!!busy}
                  title="Delete the worktree folder; the branch is kept"
                  onClick={() => {
                    setMenuOpen(false);
                    setRemoving('confirm');
                  }}
                >
                  Remove worktree…
                </button>
              )}
              <button
                role="menuitem"
                disabled={!!busy || !!thread.pending}
                title="Delete this thread and its worktree folder; the branch is kept"
                onClick={() => {
                  setMenuOpen(false);
                  commandHandlers.delete!([]);
                }}
              >
                Delete thread…
              </button>
            </div>
          )}
        </div>
      </div>

      {!thread && (
        <div className="empty-state">
          <h3>No agent thread</h3>
          <p>Select a node and click “Agent here” in the Inspector to start one scoped to it.</p>
          {notes.map((note, i) => (
            <div key={i} className="agent-note">
              {note}
            </div>
          ))}
        </div>
      )}

      {thread && (
        <>
          <div className="agent-meta">
            <button
              className={`agent-model-chip${center === 'settings' ? ' on' : ''}`}
              title={`This thread: ${thread.provider} ${thread.model}. Server default: ${serverLabel || 'checking…'}. Click to change the model.`}
              aria-label={`Model ${modelLabel(threadModel!)}; open agent settings`}
              onClick={() => {
                void refreshModels();
                setCenter((c) => (c === 'settings' ? null : 'settings'));
              }}
            >
              {modelLabel(threadModel!)} ▾
            </button>
            <span className="agent-meta-sep" />
            <span className="mono">{thread.scope === '.' ? 'repo root' : thread.scope}</span>
            <span>·</span>
            <span>{Math.round(thread.contextTokens / 1000)}k tokens</span>
            {requestsLabel(requests) && (
              <button
                className={`sm${requestsOpen ? ' on' : ''}`}
                title="Changes agents asked for in other components"
                aria-expanded={requestsOpen}
                onClick={() => setRequestsOpen((o) => !o)}
              >
                {requestsLabel(requests)}
              </button>
            )}
          </div>

          {thread.worktree && (
            <div className="agent-worktree">
              <span className="agent-branch mono" title={`Worktree ${thread.worktree.path}, from ${thread.worktree.base.slice(0, 10)}`}>
                {thread.worktree.branch}
              </span>
              {thread.worktree.exists ? (
                <>
                  <button className={`sm ghost${diff ? ' on' : ''}`} onClick={() => void toggleDiff()}>
                    Diff
                  </button>
                  <button
                    className="sm ghost"
                    title="Copy `git merge <branch>`. Connor never merges; run it in your main checkout"
                    onClick={() => {
                      const cmd = mergeCommand(thread.worktree!.branch);
                      void navigator.clipboard?.writeText(cmd).catch(() => {});
                      setNotes([`Copied: ${cmd}`]);
                    }}
                  >
                    Copy merge
                  </button>
                  {removing === 'confirm' && (
                    <>
                      <span className="muted">Delete the folder? The branch is kept.</span>
                      <button className="sm danger" onClick={() => void removeWorktree(false)}>
                        Remove
                      </button>
                      <button className="sm" onClick={() => setRemoving('idle')}>Cancel</button>
                    </>
                  )}
                  {removing === 'dirty' && (
                    <>
                      <span className="muted">It has uncommitted changes.</span>
                      <button className="sm danger" onClick={() => void removeWorktree(true)}>
                        Discard and remove
                      </button>
                      <button className="sm" onClick={() => setRemoving('idle')}>Keep</button>
                    </>
                  )}
                </>
              ) : (
                <span className="muted">folder removed · the next run restores it from the branch</span>
              )}
              {thread.worktree.setupFailed && (
                <span className="chip danger-text" title="scripts.setup failed; its output is in the thread. It does not run again for this worktree">
                  setup failed
                </span>
              )}
            </div>
          )}
          {thread.worktree?.exists && <RunActionsBar threadId={thread.id} />}
          {thread.worktree?.exists && <PrPanel threadId={thread.id} busy={!!busy} onPrompt={(text) => setInput(text)} />}

          {deleting && (
            <div className="agent-worktree agent-delete" role="alertdialog" aria-label="Delete thread">
              <span className="muted">
                {deleting.dirty
                  ? 'The worktree has uncommitted changes. Discard them and delete the thread? The branch is kept.'
                  : deleteConfirmText({ title: threadTitle(thread), isMain: thread.id === mainId, worktree: thread.worktree ?? null, force: deleting.force })}
              </span>
              <button className="sm danger" disabled={!!busy} onClick={() => void deleteThread(deleting.force || deleting.dirty)}>
                {deleting.dirty ? 'Discard and delete' : thread.id === mainId ? 'Delete main thread' : 'Delete'}
              </button>
              <button className="sm" onClick={() => setDeleting(null)}>
                Cancel
              </button>
            </div>
          )}

          <div className="agent-scroll">
          {requestsOpen && requests.length > 0 && (
            <div className="agent-requests" aria-label="Change requests">
              {requests.map((r) => (
                <div key={r.id} className="agent-request">
                  <div className="agent-request-head">
                    <span className="chip mono">{r.component}</span>
                    <strong>{r.title}</strong>
                  </div>
                  {r.details && <div className="agent-request-details">{clip(r.details, 280)}</div>}
                  <div className="row">
                    <span className="muted">{requestOrigin(r)}</span>
                    <button className="sm primary" disabled={!!busy} onClick={() => void acceptRequest(r)}>
                      Open as thread
                    </button>
                    <button className="sm" disabled={!!busy} onClick={() => void dismissRequest(r)}>
                      Dismiss
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}

          {diff && (
            <div className="agent-diff">
              <div className="agent-preview-label">
                {diff.files.length} file(s) changed since {diff.base.slice(0, 10)}
                {diff.truncated ? ' · diff truncated' : ''}
              </div>
              <ul>
                {diff.files.map((f) => (
                  <li key={f} className="mono">
                    {f}
                  </li>
                ))}
              </ul>
              {diff.diff ? (
                <pre>
                  {diff.diff.split('\n').map((line, i) => (
                    <span key={i} className={`diff-${diffLineClass(line) || 'ctx'}`}>
                      {line}
                      {'\n'}
                    </span>
                  ))}
                </pre>
              ) : (
                <div className="muted">No changes yet.</div>
              )}
            </div>
          )}

          {(thread.notices ?? []).map((note, i) => (
            <div key={`n${i}`} className="agent-note">
              {note}
            </div>
          ))}



          {shownFrom > 0 && (
            <div className="agent-note">
              View cleared; {shownFrom} earlier entries are hidden (the history is kept).{' '}
              <button className="linkish" onClick={() => setClearedAt(null)}>
                Show all
              </button>
            </div>
          )}

          <div className="chat-log agent-log">
            {thread.transcript.length === 0 && !running && (
              <div className="agent-empty">
                <h3>Working in {thread.scope === '.' ? 'repo root' : thread.scope}</h3>
                <p>The agent can read anywhere. Writes outside this folder pause for your approval.</p>
                {STARTER_PROMPTS.map((prompt) => (
                  <button
                    key={prompt}
                    className="agent-starter"
                    onClick={() => {
                      setInput(prompt);
                      composerRef.current?.focus();
                    }}
                  >
                    {prompt}
                  </button>
                ))}
              </div>
            )}
            {thread.transcript.slice(shownFrom).map((entry, j) => {
              const i = j + shownFrom;
              switch (entry.kind) {
                case 'user':
                case 'assistant':
                  return (
                    <div key={i} className={`chat-msg ${entry.kind}`}>
                      <span className="chat-role">
                        {entry.kind}
                        {entry.kind === 'assistant' && entry.fork_at !== undefined && (
                          <button
                            className="linkish fork-here"
                            disabled={!!busy || !!thread.pending}
                            onClick={() => setForkDraft({ keep: entry.fork_at, goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) })}
                          >
                            ⑂ Fork from here
                          </button>
                        )}
                      </span>
                      <span className="agent-text">{entry.text}</span>
                    </div>
                  );
                case 'tool_call': {
                  const delegation = delegationOf(entry, thread.transcript, threads, thread.id);
                  if (delegation) {
                    const child = delegation.child;
                    return (
                      <button
                        key={i}
                        className={`linkish agent-tool delegation mono${delegation.outcome === 'failed' ? ' bad' : ''}`}
                        disabled={!child}
                        title={child ? 'Open the delegated thread' : 'The delegated thread is not in the list yet'}
                        onClick={() => child && void open(child.id)}
                      >
                        {delegationLine(delegation)}
                      </button>
                    );
                  }
                  return (
                    <div key={i} className="agent-tool mono">
                      → {describeToolCall(entry)}
                    </div>
                  );
                }
                case 'image':
                  return (
                    <div key={i} className="chat-msg user agent-image-msg">
                      <span className="chat-role">user</span>
                      <a href={attachmentUrl(thread.id, entry.sha256)} target="_blank" rel="noreferrer" title={imageCaption(entry)}>
                        <img className="agent-image" src={attachmentUrl(thread.id, entry.sha256)} alt={entry.name || 'attached image'} loading="lazy" />
                      </a>
                      <span className="muted agent-image-caption">{imageCaption(entry)}</span>
                    </div>
                  );
                case 'notice':
                  return (
                    <div key={i} className="agent-note">
                      {entry.text}
                    </div>
                  );
                case 'event': {
                  const note = eventNote(entry.event);
                  return note ? (
                    <div key={i} className="agent-note">
                      {note}
                    </div>
                  ) : null;
                }
                case 'tool_result':
                  return (
                    <details key={i} className={`agent-result${entry.is_error ? ' bad' : ''}`}>
                      <summary className="mono">
                        {entry.is_error ? '✗' : '✓'} {entry.content.split('\n')[0]?.slice(0, 120)}
                      </summary>
                      <pre>{entry.content}</pre>
                    </details>
                  );
              }
            })}
          </div>

          {notes.map((note, i) => (
            <div key={i} className="agent-note">
              {note}
            </div>
          ))}

          {thread.pending && (
            <div className="card approval-banner">
              <h3>Permission needed</h3>
              <p>{describeApproval(thread.pending)}</p>
              {thread.pendingChild && (
                <p className="muted">
                  Asked by the delegated thread{' '}
                  <button className="linkish" onClick={() => thread.pendingChild && void open(thread.pendingChild)}>
                    {thread.pendingChild}
                  </button>
                  ; your decision continues it.
                </p>
              )}
              <div className="row">
                <button className="primary" disabled={!!busy && !thread.running} onClick={() => decide('allow_once')}>
                  Allow once
                </button>
                <button disabled={!!busy && !thread.running} onClick={() => decide('allow_always')}>
                  {alwaysLabel(thread.pending)}
                </button>
                <button className="danger" disabled={!!busy && !thread.running} onClick={() => decide('deny')}>
                  Deny
                </button>
              </div>
            </div>
          )}

          </div>

          {thread.todos && thread.todos.length > 0 && (
            <details className="agent-todos" open>
              <summary>{todoSummary(thread.todos)}</summary>
              <ul>
                {thread.todos.map((item, i) => (
                  <li key={i} className={`todo-${item.status}`}>
                    <span className="todo-mark" aria-hidden>
                      {todoMark(item.status)}
                    </span>
                    <span>{item.text}</span>
                  </li>
                ))}
              </ul>
            </details>
          )}

          <div className="agent-composer">
          <div className="agent-ctx-tabs" role="tablist" aria-label="Context">
            {tabs.map((t) => (
              <button
                key={t.id}
                role="tab"
                aria-selected={center === t.id}
                className={`pill${center === t.id ? ' on' : ''}${t.id === 'wraps' && preview && wrapChip(preview) ? ' warn' : ''}`}
                title={`${t.title} (opens in the center)`}
                onClick={() => setCenter((cur) => (cur === t.id ? null : t.id))}
              >
                {t.label}
              </button>
            ))}
          </div>
          {contextChip(thread.pendingContext) && (
            <div className="agent-context-attached">
              <button
                className={`pill context${contextBox ? ' on' : ''}`}
                aria-expanded={!!contextBox}
                title="Context that goes with your next message"
                onClick={() => setContextBox((b) => (b ? null : { draft: null }))}
              >
                {contextChip(thread.pendingContext)}
              </button>
              {contextBox && (
                <div className="agent-context-box">
                  {contextBox.draft === null ? (
                    <>
                      <pre>{thread.pendingContext}</pre>
                      <div className="row">
                        <button className="sm" disabled={!!busy || !!thread.pending} onClick={() => setContextBox({ draft: thread.pendingContext ?? '' })}>
                          Edit
                        </button>
                        <button className="sm danger" disabled={!!busy || !!thread.pending} onClick={() => void saveContext('')}>
                          Remove
                        </button>
                      </div>
                    </>
                  ) : (
                    <>
                      <textarea
                        value={contextBox.draft}
                        aria-label="Attached context"
                        rows={6}
                        onChange={(e) => setContextBox({ draft: e.target.value })}
                      />
                      <div className="row">
                        <button className="sm primary" disabled={!!busy} onClick={() => void saveContext(contextBox.draft ?? '')}>
                          Save
                        </button>
                        <button className="sm" onClick={() => setContextBox({ draft: null })}>
                          Cancel
                        </button>
                      </div>
                    </>
                  )}
                </div>
              )}
            </div>
          )}
          <div
            className={`agent-input${dragging ? ' dropping' : ''}`}
            onDragOver={(e) => {
              if (!Array.from(e.dataTransfer.types).includes('Files')) return;
              e.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => {
              if (!e.dataTransfer.files.length) return;
              e.preventDefault();
              setDragging(false);
              attachFiles(Array.from(e.dataTransfer.files));
            }}
          >
            {images.length > 0 && (
              <ul className="agent-thumbs" aria-label="Attached images">
                {images.map((image) => (
                  <li key={image.id} className="agent-thumb" title={`${image.name} (${imageCaption({ name: image.name, bytes: image.size })})`}>
                    <img src={image.dataUrl} alt={image.name} />
                    <button className="agent-thumb-remove" aria-label={`Remove ${image.name}`} onClick={() => setImages((list) => removeImage(list, image.id))}>
                      ×
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {historySearch && (
              <HistorySearch
                history={history}
                onPick={(text) => {
                  setInput(text);
                  setRecall(null);
                  setHistorySearch(false);
                  setPopup({ active: 0, closed: true });
                  composerRef.current?.focus();
                }}
                onClose={() => {
                  setHistorySearch(false);
                  composerRef.current?.focus();
                }}
              />
            )}
            {mentionItems.length > 0 && (
              <div className="command-popup">
                <ul id="composer-files" className="command-list" role="listbox" aria-label="Files" onMouseDown={(e) => e.preventDefault()}>
                  {mentionItems.map((path, i) => (
                    <li
                      key={path}
                      id={`composer-files-${i}`}
                      role="option"
                      aria-selected={i === mentionActive}
                      className={`command-item${i === mentionActive ? ' active' : ''}`}
                      onMouseEnter={() => setMentionPick({ active: i, closedAt: null })}
                      onClick={() => pickMention(path)}
                    >
                      <span className="command-usage mono">@{path}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {popupCommands.length > 0 && (
              <div className="command-popup">
                <CommandList
                  id="composer-commands"
                  label="Commands"
                  commands={popupCommands}
                  active={popupActive}
                  onPick={pickCommand}
                  onHover={(active) => setPopup({ active, closed: false })}
                />
              </div>
            )}
            <textarea
              ref={composerRef}
              value={input}
              rows={2}
              placeholder={
                thread.pending ? 'Answer the permission request first' : running ? 'The agent is working… (⌘↵ queues a message)' : 'Ask the agent… (/ for commands, ! to run a command)'
              }
              disabled={(!!busy && !running) || !!thread.pending}
              aria-label="Message"
              aria-autocomplete="list"
              aria-controls={popupCommands.length ? 'composer-commands' : undefined}
              onChange={(e) => {
                setInput(e.target.value);
                setCaret(e.target.selectionStart);
                setPopup({ active: 0, closed: false });
                setMentionPick((m) => ({ ...m, active: 0 }));
              }}
              onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
              onPaste={(e) => {
                const files = imageFiles(Array.from(e.clipboardData.files));
                if (!files.length) return;
                e.preventDefault();
                attachFiles(files);
              }}
              onKeyDown={(e) => {
                if (mentionItems.length > 0 && mention) {
                  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                    e.preventDefault();
                    setMentionPick({ active: moveSelection(mentionActive, e.key === 'ArrowDown' ? 1 : -1, mentionItems.length), closedAt: null });
                    return;
                  }
                  if (e.key === 'Tab' || (e.key === 'Enter' && !e.shiftKey)) {
                    e.preventDefault();
                    pickMention(mentionItems[mentionActive]!);
                    return;
                  }
                  if (e.key === 'Escape') {
                    e.preventDefault();
                    e.stopPropagation();
                    setMentionPick({ active: 0, closedAt: mention.start });
                    return;
                  }
                }
                if (popupCommands.length > 0) {
                  const spec = popupCommands[popupActive];
                  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                    e.preventDefault();
                    setPopup({ active: moveSelection(popupActive, e.key === 'ArrowDown' ? 1 : -1, popupCommands.length), closed: false });
                    return;
                  }
                  if (e.key === 'Tab' && spec) {
                    e.preventDefault();
                    setInput(completion(spec));
                    return;
                  }
                  if (e.key === 'Escape') {
                    // Handled here, so the center view does not close too.
                    e.preventDefault();
                    e.stopPropagation();
                    setPopup({ active: 0, closed: true });
                    return;
                  }
                  if (e.key === 'Enter' && !e.shiftKey && spec) {
                    e.preventDefault();
                    pickCommand(spec);
                    return;
                  }
                }
                if (e.key === 'r' && e.ctrlKey && !e.metaKey && !e.altKey) {
                  e.preventDefault();
                  setHistorySearch(true);
                  return;
                }
                const plainArrow = (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey;
                if (plainArrow && recallKey(e.key === 'ArrowUp')) {
                  e.preventDefault();
                  return;
                }
                const commandLine = /^\s*(\/(?!\/)|!(?!!))/.test(input) && !input.includes('\n');
                if (e.key === 'Enter' && (e.metaKey || e.ctrlKey || (commandLine && !e.shiftKey))) {
                  e.preventDefault();
                  submit(input);
                }
              }}
            />
            {queued && queued.thread === thread.id && (
              <div className="agent-queued" aria-label="Queued message">
                <span className="agent-queued-label">{queued.count > 1 ? `queued (${queued.count})` : 'queued'}</span>
                <span className="agent-queued-text" title={queued.text}>
                  {queued.text}
                </span>
                <button className="sm agent-queued-drop" aria-label="Drop the queued message" title="Drop the queued message" onClick={() => setQueue(null)}>
                  ×
                </button>
              </div>
            )}
            {hintsOpen && !running && <div className="agent-hints">Paste or drop images · ↑ history · Ctrl+R search · ⌘K palette · ! run a command</div>}
            <div className="agent-input-bar">
              {thread.plan && (
                <span className="plan-badge" title="Plan mode: the agent reads and proposes; writes and other commands are refused">
                  PLAN
                </span>
              )}
              <span className="muted">{running ? `${busy} · ⌘↵ queues` : '⌘↵ send · / commands · @ files'}</span>
              {!running && (
                <button className={`sm ghost agent-hints-toggle${hintsOpen ? ' on' : ''}`} aria-expanded={hintsOpen} aria-label="More shortcuts" title="More shortcuts" onClick={() => setHintsOpen((o) => !o)}>
                  ?
                </button>
              )}
              <button
                className={`sm plan-toggle${thread.plan ? ' on' : ''}`}
                aria-pressed={!!thread.plan}
                disabled={!!busy}
                title={thread.plan ? 'Plan mode is on: click to let the agent change files (/plan off)' : 'Plan mode: the agent reads and proposes only (/plan)'}
                onClick={() => void setPlan(!thread.plan)}
              >
                Plan
              </button>
              {running && (
                <button className="sm danger" title="Stop the run: a running command or model call ends now" onClick={() => void stopRun()}>
                  Stop
                </button>
              )}
              <button className="sm primary" disabled={(!!busy && !running) || !!thread.pending || (!input.trim() && !images.length)} onClick={() => submit(input)}>
                {running ? 'Queue' : busy || 'Send'}
              </button>
            </div>
          </div>
          {error && <div className="agent-error">{error}</div>}
          </div>
        </>
      )}

      {rewindOpen && thread && (
        <div className="agent-dialog-bg" onClick={() => setRewindOpen(false)}>
          <div
            className="agent-dialog"
            role="dialog"
            aria-label="Rewind"
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === 'Escape') setRewindOpen(false);
            }}
          >
            <h3>Rewind to an earlier reply</h3>
            <p className="muted">The pick continues in a new thread with the history up to that reply. This thread stays as it is.</p>
            <div className="rewind-list" role="list" aria-label="Finished replies">
              {finishedReplies(thread.transcript)
                .reverse()
                .map((r, i) => (
                  <button
                    key={r.keep}
                    role="listitem"
                    className="command-item rewind-item"
                    autoFocus={i === 0}
                    disabled={!!busy}
                    onClick={() => {
                      setRewindOpen(false);
                      void fork({ keep: r.keep, goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) });
                    }}
                  >
                    <span className="command-usage mono">{i + 1}.</span>
                    <span className="command-summary">{firstLine(r.text)}</span>
                  </button>
                ))}
            </div>
            <div className="row">
              <button onClick={() => setRewindOpen(false)}>Cancel</button>
            </div>
          </div>
        </div>
      )}

      {forkDraft && thread && (
        <div className="agent-dialog-bg" onClick={() => setForkDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Fork thread" onClick={(e) => e.stopPropagation()}>
            <h3>{forkDraft.keep === undefined ? 'Fork this thread' : 'Fork from this reply'}</h3>
            <label className="field">
              <span>Goal</span>
              <input
                value={forkDraft.goal}
                placeholder={thread.goal || 'Same goal'}
                onChange={(e) => setForkDraft({ ...forkDraft, goal: e.target.value })}
              />
            </label>
            <label className="field">
              <span>Scope</span>
              <input value={forkDraft.scope} onChange={(e) => setForkDraft({ ...forkDraft, scope: e.target.value })} />
            </label>
            <div className="field">
              <span>Model</span>
              <Select
                value={forkDraft.model}
                aria-label="Model for the fork"
                placeholder="Pick a model…"
                options={modelOptions(models, threadModel)}
                onChange={(model) => setForkDraft({ ...forkDraft, model })}
              />
            </div>
            <div className="field" role="radiogroup" aria-label="Start from">
              <span>Start from</span>
              {(
                [
                  ['full', 'Full history', 'Every message up to this point. Exact, costs more per turn.'],
                  ['summary', 'Summary', 'The copy is compacted into a summary you can edit. Cheaper; uses the model once.'],
                ] as const
              ).map(([mode, label, hint]) => (
                <button
                  key={mode}
                  role="radio"
                  aria-checked={forkDraft.mode === mode}
                  className={`choice${forkDraft.mode === mode ? ' on' : ''}`}
                  onClick={() => setForkDraft({ ...forkDraft, mode })}
                >
                  <strong>{label}</strong>
                  <small>{hint}</small>
                </button>
              ))}
            </div>
            <div className="row">
              <button onClick={() => setForkDraft(null)}>Cancel</button>
              <button className="primary" disabled={!!busy} onClick={() => void fork(forkDraft)}>
                {busy || 'Fork'}
              </button>
            </div>
          </div>
        </div>
      )}

      {selectionDraft && (
        <div className="agent-dialog-bg" onClick={() => setSelectionDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Agent with this selection" onClick={(e) => e.stopPropagation()}>
            <h3>Agent with this selection</h3>
            <label className="field">
              <span>Context sent with the first message (edit before Start)</span>
              <textarea
                className="agent-selection"
                aria-label="Selection context"
                rows={8}
                value={selectionDraft.context}
                onChange={(e) => setSelectionDraft({ ...selectionDraft, context: e.target.value })}
              />
            </label>
            <div className="field" role="radiogroup" aria-label="Where">
              <span>Where</span>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'new'}
                className={`choice${selectionDraft.where === 'new' ? ' on' : ''}`}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'new' })}
              >
                <strong>New thread</strong>
                <small>Scope {selectionDraft.scope}. The selection goes with your first message.</small>
              </button>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'continue'}
                className={`choice${selectionDraft.where === 'continue' ? ' on' : ''}`}
                disabled={threads.length === 0}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'continue' })}
              >
                <strong>Continue a thread</strong>
                <small>Adds the selection to that thread's next message.</small>
              </button>
            </div>
            {selectionDraft.where === 'new' && (
              <div className="field">
                <span>Model</span>
                <Select
                  value={selectionDraft.model}
                  aria-label="Model for the new thread"
                  placeholder="Pick a model…"
                  options={modelOptions(models, threadModel)}
                  onChange={(model) => setSelectionDraft({ ...selectionDraft, model })}
                />
              </div>
            )}
            {selectionDraft.where === 'continue' && (
              <div className="field">
                <span>Thread</span>
                <Select
                  value={selectionDraft.target}
                  aria-label="Thread to continue"
                  placeholder="Pick a thread…"
                  options={threadTree(visibleThreads(threads, showArchived, thread?.id ?? null), mainId).map(({ thread: t, depth }) => {
                    const row = threadLabel(t, labelContext);
                    return { value: t.id, label: `${'\u2003'.repeat(depth)}${row.label}`, detail: row.detail, hint: `${t.id} · ${t.model}` };
                  })}
                  onChange={(target) => setSelectionDraft({ ...selectionDraft, target })}
                />
              </div>
            )}
            <div className="row">
              <button onClick={() => setSelectionDraft(null)}>Cancel</button>
              <button
                className="primary"
                disabled={!!busy || (selectionDraft.where === 'continue' && !selectionDraft.target)}
                onClick={() => {
                  const d = selectionDraft;
                  setSelectionDraft(null);
                  if (d.where === 'new') void startThread(d.scope, d.goal, d.context, d.model);
                  else void continueWith(d.target, d.context);
                }}
              >
                Start
              </button>
            </div>
          </div>
        </div>
      )}

      {newDraft && (
        <div className="agent-dialog-bg" onClick={() => setNewDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="New thread" onClick={(e) => e.stopPropagation()}>
            <h3>New thread</h3>
            <label className="field">
              <span>Goal</span>
              <input value={newDraft.goal} placeholder="Optional; re-sent every turn" onChange={(e) => setNewDraft({ ...newDraft, goal: e.target.value })} />
            </label>
            <label className="field">
              <span>Scope</span>
              <input value={newDraft.scope} onChange={(e) => setNewDraft({ ...newDraft, scope: e.target.value })} />
            </label>
            <div className="field">
              <span>Model</span>
              <Select
                value={newDraft.model}
                aria-label="Model for the new thread"
                placeholder={models ? 'Pick a model…' : 'Loading models…'}
                options={modelOptions(models, threadModel)}
                onChange={(model) => setNewDraft({ ...newDraft, model })}
              />
            </div>
            <div className="row">
              <button onClick={() => setNewDraft(null)}>Cancel</button>
              <button
                className="primary"
                disabled={!!busy}
                onClick={() => {
                  const d = newDraft;
                  setNewDraft(null);
                  void startThread(d.scope.trim() || '.', d.goal, undefined, d.model);
                }}
              >
                Start
              </button>
            </div>
          </div>
        </div>
      )}

      {center && thread && centerSlot &&
        createPortal(
          <AgentCenterView
            tab={center}
            tabs={tabs}
            thread={thread}
            preview={preview}
            models={models}
            busy={busy}
            onTab={setCenter}
            onClose={closeCenter}
            onPickModel={pickModel}
            onCompact={() => void run('Compacting…', () => api.startAgent(thread.id, { compact: {} }))}
            onSaveSummary={(summary) =>
              api
                .setAgentSummary(thread.id, summary)
                .then(setThread)
                .catch(showError)
            }
            commands={commands}
            helpFocus={helpFocus}
            summaryEdit={summaryEdit}
            providersFocus={providersFocus}
            onProvidersChanged={() => void refreshModels()}
          />,
          centerSlot,
        )}

      {connorView && !center && thread && centerSlot &&
        createPortal(
          <ConnorCenterView
            view={connorView}
            thread={thread}
            requests={requests}
            busy={busy}
            onAccept={(r) => {
              setConnorView(null);
              void acceptRequest(r);
            }}
            onDismiss={(r) => void dismissRequest(r)}
            onOpenFile={(path, line) => {
              setConnorView(null);
              onOpenFile?.(path, line);
            }}
            onScopeChanged={() => void open(thread.id)}
            onClose={() => setConnorView(null)}
            review={review?.id === thread.id ? review.state : null}
            onSendReview={() => void sendReview()}
          />,
          centerSlot,
        )}

      {inspectView && !center && thread && centerSlot &&
        createPortal(
          <InspectCenterView
            view={inspectView}
            thread={thread}
            busy={busy}
            onNewThread={(folder) => {
              setInspectView(null);
              void startThread(folder, '', undefined, keyOf(initialModel(models, threadModel)));
            }}
            onOpenOnChart={
              onOpenOnChart &&
              ((folder) => {
                setInspectView(null);
                onOpenOnChart(folder);
              })
            }
            onOpenFile={(path, line) => {
              setInspectView(null);
              onOpenFile?.(path, line);
            }}
            onClose={() => setInspectView(null)}
          />,
          centerSlot,
        )}

      {initView && !center && centerSlot &&
        createPortal(<InitProposalView proposal={initView} busy={!!busy} onApply={() => void applyInit(initView)} onClose={() => setInitView(null)} />, centerSlot)}

      {diffView && !center && thread?.id === diffView.id && centerSlot &&
        createPortal(
          <AgentDiffView
            threadId={thread.id}
            diff={diffView.diff}
            path={diffView.path}
            label={thread.goal || thread.id}
            running={!!busy}
            onSend={sendDiffComments}
            onClose={closeDiffView}
          />,
          centerSlot,
        )}

      {error && !thread && <div className="agent-error">{error}</div>}
    </div>
  );
}
