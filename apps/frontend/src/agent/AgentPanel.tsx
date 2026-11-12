import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { contextTabs, clip, requestsLabel, type AgentCenterKind, type AgentCenterRequest } from './agentView.js';
import { AgentCenterView } from './AgentCenterView.js';
import { ConnorCenterView } from './ConnorCenterView.js';
import { InspectCenterView } from './InspectCenterView.js';
import { AgentDiffView } from './AgentDiffView.js';
import { InitProposalView } from './InitProposalView.js';
import { initialModel, mainThreadStart, modelLabel } from '../api/agentModels.js';
import { api } from '../api/api.js';
import type { CommandCatalog, CommandSpec, PromptPreview } from '../api/types.js';
import { commandBlocked, completion, needsArgs, parseCommandLine } from '../commands/commands.js';
import { parseBang } from '../commands/modeCommands.js';
import type { QueueRequest } from '../commands/reviewCommands.js';
import { setupApi } from '../commands/setupCommands.js';
import { publishThread } from '../machines/livePhase.js';
import { writeStored } from '../ui/safeStorage.js';
import { describeError } from '../ui/toasts.js';
import { ApprovalBanner, InterruptedWaitBanner } from './panel/ApprovalBanner.js';
import { commandHandlers as buildCommandHandlers } from './panel/commandHandlers.js';
import { Composer } from './panel/Composer.js';
import { keyOf, MAIN_GOAL, noModelError, reusableMain, shownFromIndex, type NewDraft, type SelectionDraft } from './panel/panelLogic.js';
import { ThreadDialogs } from './panel/ThreadDialogs.js';
import { StatusStrip } from './panel/StatusStrip.js';
import { ThreadHeader, ThreadMenu } from './panel/ThreadHeader.js';
import { lessonsMessage, MAX_PINS, withPin } from './panel/contextTransfer.js';
import { Transcript } from './panel/Transcript.js';
import { MAIN_KEY, useAgentThread } from './panel/useAgentThread.js';
import { useCenterViews } from './panel/useCenterViews.js';
import { useComposer } from './panel/useComposer.js';
import { useThreadActions } from './panel/useThreadActions.js';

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
  /** Open the new-thread dialog (scope, goal, model) instead of starting one. */
  newThread?: boolean;
  /** The new-thread dialog's title ("Context for this component", #728). */
  title?: string;
}

/** A command from the ⌘K palette: run `line`, or put it in the composer for its arguments. */
export interface AgentCommandRequest {
  line: string;
  run: boolean;
  /** Changes on every request so the same command can run twice. */
  nonce: number;
}

interface Props {
  /** Set by "Agent here" on a node: start a new thread with this scope. */
  request: AgentScopeRequest | null;
  /** The panel handled `request` (by its nonce): a remount must not run it again. */
  onRequestDone?: (nonce: number) => void;
  /** The app's active thread (the Threads drawer, the Queue tab, the Thread lens); the
   * panel opens it, and reports each thread it opens with `onActiveThread`. */
  activeThreadId?: string | null;
  /** A thread changed elsewhere (its model on the Providers page); the panel reloads it if open. */
  reloadThread?: { id: string; nonce: number } | null;
  /** A thread deleted elsewhere (the rail); the panel closes it if open. */
  deletedThread?: { id: string; notice: string; nonce: number } | null;
  onActiveThread?: (id: string) => void;
  /** Server model label, shown so the user knows what runs. */
  modelLabel: string;
  /** Where the agent's context and settings views render (the center pane). */
  centerSlot: HTMLElement | null;
  /** Tells the app whether the center pane shows the agent view instead of the chart. */
  onCenterChange: (kind: AgentCenterKind | null) => void;
  /** The center tab bar: show the diff or the review, or close the agent's center views. */
  centerRequest?: AgentCenterRequest | null;
  /** The panel handled `centerRequest` (by its nonce): a remount must not run it again. */
  onCenterRequestDone?: (nonce: number) => void;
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
  /** `/fleet`: the Fleet / Needs-You board in the center pane. */
  onShowFleet?: () => void;
  /** `/bisect`: opens the Queue tab for a scope (and asks the model for items). */
  onOpenQueue?: (request: QueueRequest) => void;
  /** A model call ended, so the status in the top bar may have changed. */
  onModelCall?: () => void;
  /** The picked step of the open thread's plan (1-based, #844); `null` = none. */
  planStep?: number | null;
  /** The plan board shows beside the chart (the Plan tab), so the composer shows no plan list. */
  planBoardOpen?: boolean;
  /** From the plan board: approve the plan and start the run, or put a request to
   * improve it in the composer. `nonce` changes on every request. */
  planAction?: { kind: 'approve' | 'ask'; nonce: number } | null;
  /** A step of the plan was picked (or the whole plan, `null`): show it on the chart. */
  onPlanStep?: (step: number | null) => void;
  /** The user saved the open thread's plan: the chart's Plan lens reloads it. */
  onPlanSaved?: () => void;
  /** Opens the place to add a key or pick a provider (the Providers page). */
  onOpenProviders?: () => void;
}

/** Native agent threads: scoped tool use with permission prompts. */
export function AgentPanel({ onModelCall, request, onRequestDone, activeThreadId = null, deletedThread = null, reloadThread = null, onActiveThread, modelLabel: serverLabel, centerSlot, onCenterChange, centerRequest = null, onCenterRequestDone, commands: rootCommands, command, onOpenFile, onOpenOnChart, onShowClaims, onShowFleet, onOpenQueue, planStep = null, onPlanStep, onPlanSaved, onOpenProviders, planAction = null, planBoardOpen = false }: Props) {
  const core = useAgentThread();
  const { threads, thread, notes, busy, running, error, setError, showError, setNotes, setThread, models, refreshModels, mainId, setMainId, listed, requests, refreshRequests, refreshList } = core;
  const views = useCenterViews(thread?.id ?? null, onCenterChange);
  const { center, setCenter, previewOpen, diffView, connorView, setConnorView, inspectView, setInspectView, initView, setInitView, helpFocus, summaryEdit, closeCenter, closeDiffView, closeAll } = views;
  const [preview, setPreview] = useState<PromptPreview | null>(null);
  const [newDraft, setNewDraft] = useState<NewDraft | null>(null);
  /** Show plan: the plan list shows also with no plan and plan mode off (its empty state). */
  const [planOpen, setPlanOpen] = useState(false);
  /** No model can run: no server default with a key and no model of a provider with a key.
   *  The main thread is not created; the empty state offers the Providers page. */
  const [noModel, setNoModel] = useState(false);
  const [selectionDraft, setSelectionDraft] = useState<SelectionDraft | null>(null);
  /** `/threads`: each increment opens the thread picker. */
  const [threadPicker, setThreadPicker] = useState(0);
  /** The catalog with the custom commands of the open thread's scope; the root's until it loads. */
  const [threadCommands, setThreadCommands] = useState<CommandCatalog | null>(null);
  const commands = threadCommands ?? rootCommands;
  /** `/archive show`: thread pickers list archived threads too. */
  const [showArchived, setShowArchived] = useState(false);
  /** `/rewind`: the reply picker is open. */
  const [rewindOpen, setRewindOpen] = useState(false);
  const composer = useComposer({ thread, commands, setError, showError });
  const { input, setInput, setPopup, composerRef, remember, images } = composer;
  // The machine diagram shows the run phase of the open thread.
  useEffect(() => publishThread(thread?.id ?? null), [thread?.id]);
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

  const threadModel = thread ? { provider: thread.provider, model: thread.model } : null;
  const inputs = { ...core, ...views, ...composer, commands, threadModel, onModelCall };
  const actions = useThreadActions(inputs);
  const { diff, removing, setRemoving, requestsOpen, setRequestsOpen, contextBox, setContextBox, forkDraft, setForkDraft, setClearedAt, clearedAt, review, providersFocus, deleting, setDeleting, runningRef, live, childLine, queued, dropQueued, sendQueue } = actions;
  const { pickModel, saveContext, acceptRequest, dismissRequest, toggleDiff, removeWorktree, appliedToMain, startThread, continueWith, fork, open, run, stopRun, stopTree, send, applyInit, sendReview, sendDiffComments, archiveThread, deleteThread, forgetThread, setPlan, approvePlan, decide } = actions;

  // A different thread: drop any pending remove or delete confirmation.
  useEffect(() => {
    setRemoving('idle');
    setDeleting(null);
    setContextBox(null);
    void refreshRequests();
  }, [thread?.id, refreshRequests]);

  // Plan mode turned on for the open thread (the Plan button, `/plan`): the chart shows
  // the plan canvas (the Plan lens). Opening a thread that is already in plan mode does not.
  const planSeen = useRef<{ id: string; plan: boolean } | null>(null);
  useEffect(() => {
    if (!thread) return;
    const before = planSeen.current;
    planSeen.current = { id: thread.id, plan: !!thread.plan };
    if (before && before.id === thread.id && !before.plan && thread.plan) onPlanStep?.(null);
    // `onPlanStep` is not a dependency: only a change of the thread's plan mode shows the canvas.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [thread?.id, thread?.plan]);

  // The plan board asked: approve the plan (and start the run), or draft a request.
  useEffect(() => {
    if (!planAction || !thread) return;
    if (planAction.kind === 'approve') void approvePlan();
    else {
      composer.setInput('Check this plan and improve it: ');
      composer.composerRef.current?.focus();
    }
    // Only a new request acts; the handlers read this render's state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [planAction?.nonce]);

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
    // A change to the thread's toggles or pins (#728) changes the preview.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [threadId, previewOpen, previewOpen ? input : '', JSON.stringify(thread?.promptParts ?? null)]);

  useEffect(() => {
    if (reloadThread && reloadThread.id === core.threadRef.current?.id) void open(reloadThread.id);
    // Only a new reload runs.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reloadThread?.nonce]);
  useEffect(() => {
    if (deletedThread) void forgetThread(deletedThread.id, deletedThread.notice);
    // Only a new deletion runs.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deletedThread?.nonce]);

  // One active thread for the whole app: open the one picked elsewhere, report the one
  // opened here (a pick, a new thread, a fork, a hand-off).
  useEffect(() => {
    if (activeThreadId && activeThreadId !== core.threadRef.current?.id) void open(activeThreadId);
    // Only a new active thread opens; `open` is stable enough for this.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeThreadId]);
  useEffect(() => {
    if (thread?.id) onActiveThread?.(thread.id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [thread?.id]);

  // This browser's main thread: open it, or create it at the repo root the first time.
  useEffect(() => {
    if (!listed || thread || request || activeThreadId) return;
    const known = mainId && threads.some((t) => t.id === mainId);
    if (known) {
      void open(mainId);
      return;
    }
    // A browser with no stored main thread (a new profile, cleared storage) takes the
    // newest main thread there is, so each one does not add an empty "Main".
    const reuse = reusableMain(threads);
    if (reuse) {
      writeStored(MAIN_KEY, reuse);
      setMainId(reuse);
      void open(reuse);
      return;
    }
    void (async () => {
      try {
        // The server default; when it has no key, the first model that has one; with no
        // key at all, a signed-in CLI (Claude, Codex); else the choose-a-model state.
        const start = mainThreadStart(await refreshModels());
        if (start.kind === 'none') {
          setNoModel(true);
          return;
        }
        const created = await api.createAgentThread('.', MAIN_GOAL, start.kind === 'default' ? undefined : start.choice);
        if (start.kind === 'cli')
          setNotes([`No model has an API key, so this thread runs on your ${start.name} login (${start.choice.provider}). Change it with the model chip below.`]);
        writeStored(MAIN_KEY, created.id);
        setMainId(created.id);
        // The user may have opened or started a thread while this was in flight.
        setThread((current) => current ?? created);
        await refreshList();
      } catch (e) {
        // A model with no key: the empty state says what to do, not the raw reply.
        if (noModelError(e)) setNoModel(true);
        else setError(`Could not create the main thread: ${describeError(e)}`);
      }
    })();
    // Runs once the list is loaded; `open` is stable enough for this one-shot.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [listed]);

  useEffect(() => {
    if (!request) return;
    onRequestDone?.(request.nonce);
    if (request.newThread) {
      // The panel may have just mounted: the model list is read first.
      void refreshModels().then((m) => setNewDraft({ scope: request.scope, goal: request.goal, model: keyOf(initialModel(m ?? models, threadModel)), title: request.title }));
      return;
    }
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

  const commandHandlers = buildCommandHandlers({ ...inputs, ...actions, setThreadPicker, setShowArchived, setRewindOpen, onOpenFile, onShowClaims, onShowFleet, onOpenQueue });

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
    const handler = custom ? (a: string[]) => void actions.runCustom(custom.name, a[0] ?? '') : commandHandlers[spec.name];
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

  // The center tab bar, once a thread is open: Diff runs `/diff`, Review shows this thread's
  // last review or runs `/review`, Chart closes every agent view.
  useEffect(() => {
    if (!centerRequest || !thread) return;
    onCenterRequestDone?.(centerRequest.nonce);
    if (centerRequest.view === 'close') return closeAll();
    if (centerRequest.view === 'diff') return commandHandlers.diff?.([]);
    if (review?.id === thread.id) {
      setCenter(null);
      setConnorView({ kind: 'review', nonce: Date.now() });
      return;
    }
    commandHandlers.review?.([]);
    // The nonce makes each request a one-shot; the handlers read this render's state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [centerRequest, thread?.id]);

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

  const shownFrom = shownFromIndex(thread, clearedAt);

  const tabs = thread
    ? contextTabs(preview, {
        messages: thread.transcript.filter((e) => e.kind === 'user' || e.kind === 'assistant').length,
        contextTokens: thread.contextTokens,
        summary: thread.summary,
      })
    : [];

  const labelContext = { nowMs: Date.now(), scope: thread?.scope ?? null, mainId };

  /** The thread header's inputs; the status row's Actions menu shows its thread actions too. */
  const headerProps = {
    thread,
    threads,
    threadPicker,
    showArchived,
    setShowArchived,
    mainId,
    labelContext,
    busy,
    models,
    threadModel,
    removing,
    setRemoving,
    open,
    setForkDraft,
    setNewDraft,
    refreshModels,
    run,
    setThread,
    setNotes,
    refreshList,
    showError,
    archiveThread,
    onDelete: () => commandHandlers.delete!([]),
    onInspectPrompt: () => setCenter(() => 'message'),
    onSaveLessons: () => {
      if (!thread) return;
      setInput(lessonsMessage(thread.scope));
      composerRef.current?.focus();
    },
  };

  return (
    <div className="agent-panel">
      <ThreadHeader {...headerProps} />

      {!thread && noModel && (
        <div className="empty-state agent-no-model">
          <h3>Choose a model to start</h3>
          <p>No default model has an API key. Add a key for a provider, or pick a model you are signed in to (for example a Claude or Codex login). You can also open an existing thread from Threads on the left.</p>
          <button className="sm primary" onClick={() => onOpenProviders?.()}>
            Choose a model
          </button>
        </div>
      )}

      {!thread && !noModel && (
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
          <StatusStrip
            thread={thread}
            mainId={mainId}
            busy={busy}
            diff={diff}
            toggleDiff={toggleDiff}
            removing={removing}
            setRemoving={setRemoving}
            removeWorktree={removeWorktree}
            deleting={deleting}
            setDeleting={setDeleting}
            deleteThread={deleteThread}
            setNotes={setNotes}
            setInput={setInput}
            onApplied={appliedToMain}
            requestsLabel={requestsLabel(requests) || null}
            requestsOpen={requestsOpen}
            toggleRequests={() => setRequestsOpen((o) => !o)}
            threadMenu={(close) => <ThreadMenu {...headerProps} thread={thread} close={close} />}
          />

          <div className="agent-scroll">
            <Transcript
              thread={thread}
              threads={threads}
              requests={requests}
              requestsOpen={requestsOpen}
              busy={busy}
              running={running}
              live={live}
              childLine={childLine}
              shownFrom={shownFrom}
              setClearedAt={setClearedAt}
              notes={notes}
              threadModel={threadModel}
              composerRef={composerRef}
              setInput={setInput}
              setForkDraft={setForkDraft}
              open={open}
              acceptRequest={acceptRequest}
              dismissRequest={dismissRequest}
            />
            <ApprovalBanner thread={thread} busy={busy} decide={decide} open={open} />
            <InterruptedWaitBanner thread={thread} busy={busy} resume={() => void run('Waiting on the threads again…', () => api.startAgent(thread.id, { resume_wait: {} }))} />
          </div>

          <Composer
            thread={thread}
            busy={busy}
            running={running}
            error={error}
            model={{
              label: threadModel!.model,
              title: `This thread: ${thread.provider} ${thread.model}. Server default: ${serverLabel || 'checking…'}. Click to change the model.`,
            }}
            onModel={() => {
              void refreshModels();
              setCenter((c) => (c === 'settings' ? null : 'settings'));
            }}
            center={center}
            setCenter={setCenter}
            preview={preview}
            contextBox={contextBox}
            setContextBox={setContextBox}
            saveContext={saveContext}
            composer={composer}
            queued={queued}
            dropQueued={dropQueued}
            sendQueue={sendQueue}
            setPlan={setPlan}
            plan={{
              step: planStep,
              onStep: (step) => onPlanStep?.(step),
              onApprove: () => void approvePlan(),
              open: planOpen,
              onBoard: planBoardOpen,
              onShow: () => {
                setPlanOpen(true);
                onPlanStep?.(null);
              },
              onSave: (next) =>
                api
                  .saveAgentProposal(thread.id, next ?? { title: '', steps: [], verify: '' })
                  .then((saved) => {
                    setThread(saved);
                    onPlanSaved?.();
                  })
                  .catch(showError),
            }}
            stopRun={stopRun}
            stopTree={threads.find((h) => h.id === thread.id)?.orchestrate ? stopTree : undefined}
            submit={submit}
            pickCommand={pickCommand}
            onPin={(path) => {
              const parts = thread.promptParts ?? { off: [], pins: [] };
              const pins = withPin(parts.pins, path);
              if (!pins) {
                setNotes([parts.pins.includes(path) ? `${path} is pinned already` : `At most ${MAX_PINS} pinned files`]);
                return;
              }
              api
                .setPromptParts(thread.id, parts.off, pins)
                .then((next) => {
                  setThread(next);
                  setNotes([`Pinned ${path} into this thread's system prompt`]);
                })
                .catch(showError);
            }}
          />
        </>
      )}

      <ThreadDialogs
        thread={thread}
        threads={threads}
        busy={busy}
        models={models}
        threadModel={threadModel}
        showArchived={showArchived}
        mainId={mainId}
        labelContext={labelContext}
        rewindOpen={rewindOpen}
        setRewindOpen={setRewindOpen}
        forkDraft={forkDraft}
        setForkDraft={setForkDraft}
        selectionDraft={selectionDraft}
        setSelectionDraft={setSelectionDraft}
        newDraft={newDraft}
        setNewDraft={setNewDraft}
        fork={fork}
        startThread={startThread}
        continueWith={continueWith}
      />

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
            onPromptParts={(off, pins) =>
              api
                .setPromptParts(thread.id, off, pins)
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
