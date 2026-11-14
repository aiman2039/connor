import { useRef, useState } from 'react';

import { parseModelKey, modelLabel } from '../../api/agentModels.js';
import { api } from '../../api/api.js';
import type { QuestionAnswer } from '../../api/generated.js';
import type { AgentDecision, AgentEvent, AgentModelChoice, AgentRunResponse, AgentRunStarted, AgentThreadView, ChangeRequest, CommandCatalog, QueuedMessage, WorktreeDiff } from '../../api/types.js';
import { accountApi } from '../../commands/accountCommands.js';
import { findCommand, suggestCommand } from '../../commands/commands.js';
import type { InspectView } from '../../commands/inspectCommands.js';
import { parseModelArg } from '../../commands/modelCommands.js';
import type { ReviewState } from '../../commands/reviewCommands.js';
import { customRunPlan, initNote, setupApi, type SpecProposal } from '../../commands/setupCommands.js';
import { isPhaseEvent, publishPhase } from '../../machines/livePhase.js';
import { removeStored } from '../../ui/safeStorage.js';
import { describeError } from '../../ui/toasts.js';
import { waitForRun } from '../agentRun.js';
import { NO_LIVE_REPLY, childLineStep, clip, isStreamPiece, liveReplySaved, liveReplyStep, runNotes, threadTitle, unloggedSkips, type LiveReply } from '../agentView.js';
import { queueAfterRun, queuedLine, runOutcome, type RunOutcome } from '../composerInput.js';
import { imageBodies } from '../imageAttach.js';
import { parseMentions } from '../mentions.js';
import { approvalMessage, keyOf, messageBody, type ForkDraft } from './panelLogic.js';
import { MAIN_KEY, type AgentThreadState } from './useAgentThread.js';
import type { CenterViews } from './useCenterViews.js';
import type { ComposerState } from './useComposer.js';

export type ActionInputs = AgentThreadState &
  CenterViews &
  ComposerState & {
    /** The slash-command catalog of the open thread's scope (the root's until it loads). */
    commands: CommandCatalog | null;
    threadModel: { provider: string; model: string } | null;
    onModelCall?: () => void;
  };

/** The live reply is drawn at most this often while pieces arrive. */
const LIVE_FLUSH_MS = 60;

/** What the panel does with the open thread: runs, sends, forks, requests and the thread rows. */
export function useThreadActions(c: ActionInputs) {
  const { thread, threadRef, setThread, applyThread, setThreads, setNotes, dispatchRun, setBusy, setError, guarded, mainId, setMainId, refreshList, refreshModels, refreshRequests } = c;
  const { setCenter, diffView, setDiffView, setConnorView, setInspectView, setInitView, setHelpFocus } = c;
  const { images, setImages, setInput, remember } = c;
  const { commands, threadModel, onModelCall } = c;

  /** The open thread's diff while the center pane shows it (the worktree row's Diff is on). */
  const diff: WorktreeDiff | null = thread && diffView?.id === thread.id ? diffView.diff : null;
  /** `confirm`: asked once; `dirty`: the server refused because of uncommitted changes. */
  const [removing, setRemoving] = useState<'idle' | 'confirm' | 'dirty'>('idle');
  const [requestsOpen, setRequestsOpen] = useState(false);
  /** The pending-context box: closed, shown, or being edited (the draft text). */
  const [contextBox, setContextBox] = useState<{ draft: string | null } | null>(null);
  const [forkDraft, setForkDraft] = useState<ForkDraft | null>(null);
  /** `/clear`: the view hides the thread's entries before `at`; the history is kept. */
  const [clearedAt, setClearedAt] = useState<{ id: string; at: number } | null>(null);
  /** `/review`: the running or last review (shown as a Connor view). */
  const [review, setReview] = useState<{ id: string; state: ReviewState } | null>(null);
  /** `/providers`, `/login <provider>`: the Settings view's providers part to show. */
  const [providersFocus, setProvidersFocus] = useState<{ provider: string | null; n: number } | null>(null);
  /** `/delete`: the confirm row; `dirty` = the server refused because of uncommitted changes. */
  const [deleting, setDeleting] = useState<{ force: boolean; dirty: boolean } | null>(null);
  /** A run is in progress: the composer queues instead of sending. The ref is for callbacks. */
  const runningRef = useRef(false);
  const refreshTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** The reply of the model call in progress, as it streams. The ref holds every piece;
   * the state follows it at most every `LIVE_FLUSH_MS`. */
  const [live, setLive] = useState<LiveReply>(NO_LIVE_REPLY);
  const liveRef = useRef<LiveReply>(NO_LIVE_REPLY);
  const liveTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** What the child of a running `delegate` call does now, as one status line. */
  const [childLine, setChildLine] = useState<string | null>(null);
  /** The open thread's queue as the server keeps it (#781): survives a reload, shows a lead's messages. */
  const queued: QueuedMessage[] = thread?.queued ?? [];
  /** Notes for the next run's result (e.g. which `@` files were attached). */
  const runPrefixNotes = useRef<string[]>([]);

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

  /** The worktree row's Diff: the thread's diff in the center pane (the same view as `/diff`), or back to the chart. */
  async function toggleDiff() {
    if (!thread) return;
    if (diff) {
      setDiffView(null);
      return;
    }
    setError('');
    const id = thread.id;
    await guarded(async () => {
      const d = await api.agentDiff(id);
      setCenter(null);
      setDiffView({ id, diff: d, path: null });
    });
  }

  async function removeWorktree(force: boolean) {
    if (!thread) return;
    setError('');
    try {
      applyThread(await api.removeAgentWorktree(thread.id, force));
      setRemoving('idle');
      setDiffView(null);
    } catch (e) {
      const text = String(e);
      if (!force && text.includes('409')) setRemoving('dirty');
      else setError(describeError(e));
    }
  }

  /** "Apply to main checkout" is done: show the thread as it is now. */
  function appliedToMain(view: AgentThreadView) {
    applyThread(view);
    setRemoving('idle');
    setDiffView(null);
  }

  /** Creates a thread; `message` (the start page's request) is sent as its first message. */
  async function startThread(scope: string, goal: string, context?: string, model?: string, orchestrate?: boolean, message?: string) {
    setError('');
    let made: AgentThreadView | null = null;
    await guarded(async () => {
      let created = await api.createAgentThread(scope, goal, parseModelKey(model ?? '') ?? undefined, orchestrate);
      if (context?.trim()) created = await api.addAgentContext(created.id, context);
      setThread(created);
      setNotes(context?.trim() ? ['The selection is attached to your next message. Open “Context attached” to read or edit it.'] : []);
      await refreshList();
      made = created;
    }, 'Creating thread…');
    const first = message?.trim();
    const id = (made as AgentThreadView | null)?.id;
    if (first && id) {
      remember(first);
      void run('Agent working…', () => sendWithMentions(id, first));
    }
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

  /** Counts `open` calls: only the newest one shows its thread. */
  const openSeq = useRef(0);
  async function open(id: string, keepError = false) {
    if (!keepError) setError('');
    setClearedAt(null);
    const seq = ++openSeq.current;
    await guarded(async () => {
      const opened = await api.agentThread(id);
      if (seq !== openSeq.current) return;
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
      showLive(NO_LIVE_REPLY);
      setChildLine(null);
      dispatchRun({ type: 'run-end' });
      runningRef.current = false;
      // The run may have filed change requests or started delegated threads.
      void refreshRequests();
      void refreshList();
    }
    afterRun(runOutcome(response), response?.thread ?? threadRef.current);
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

  /** "Stop lead and children" (#779): the lead's run, then its working spawned threads. */
  async function stopTree() {
    const id = thread?.id;
    if (!id) return;
    dispatchRun({ type: 'run', label: 'Stopping…' });
    await guarded(async () => {
      await api.cancelAgentTree(id);
    });
    void refreshList();
  }

  /** Shows `next` as the live reply now. */
  function showLive(next: LiveReply) {
    if (liveTimer.current) clearTimeout(liveTimer.current);
    liveTimer.current = null;
    liveRef.current = next;
    setLive(next);
  }

  /** A progress event of a running run: show the pieces of a reply that streams, and
   * refresh what the server saved so far (a piece changes nothing that is saved). */
  function progressEvent(id: string, event: AgentEvent) {
    if (isPhaseEvent(event)) publishPhase(id, event);
    if (threadRef.current?.id === id) {
      liveRef.current = liveReplyStep(liveRef.current, event);
      liveTimer.current ??= setTimeout(() => {
        liveTimer.current = null;
        setLive(liveRef.current);
      }, LIVE_FLUSH_MS);
      setChildLine((line) => childLineStep(line, event));
    }
    // A piece or a child's progress changes nothing that is saved.
    if (isStreamPiece(event) || event.type === 'delegate_progress' || refreshTimer.current) return;
    refreshTimer.current = setTimeout(() => {
      refreshTimer.current = null;
      void api
        .agentThread(id)
        .then((updated) => {
          applyThread(updated);
          // The transcript now holds the reply of a model call that ended.
          if (threadRef.current?.id === id) showLive(liveReplySaved(liveRef.current));
        })
        .catch(() => undefined);
    }, 400);
  }

  /** Opened a thread with a run this page did not start (a reload): follow it. */
  function followOpenRun(id: string) {
    void run('Agent working…', async () => ({ running: true, thread: await api.agentThread(id) }));
  }

  /** Shows the server's queue on the open thread. */
  function showQueue(id: string, next: QueuedMessage[]) {
    const current = threadRef.current;
    if (current?.id === id) setThread({ ...current, queued: next });
  }

  /** After a run: the server starts the first queued message after a done run (follow it);
   * a cancel or an error keeps the queue for the user; a pause keeps it until the run ends. */
  function afterRun(outcome: RunOutcome, ended: AgentThreadView | null) {
    if (!ended || threadRef.current?.id !== ended.id) return;
    const step = queueAfterRun(ended.queued?.length ?? 0, outcome);
    if (step === 'follow') followOpenRun(ended.id);
    else if (step === 'kept') setNotes((n) => [...n, 'The queued messages are kept: Send now starts the first, × drops one.']);
  }

  /** Drops one queued message (the composer's ×, `/queue drop <n>`). */
  async function dropQueued(item: number) {
    const id = thread?.id;
    if (!id) return;
    await guarded(async () => showQueue(id, (await api.dropQueuedMessage(id, item)).queued));
  }

  /** Starts the first queued message now (a queue kept after a restart, an error or a cancel). */
  function sendQueue() {
    const id = thread?.id;
    if (!id || runningRef.current) return;
    void run('Agent working…', () => api.sendAgentQueue(id));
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
      const id = thread.id;
      void guarded(async () => {
        const reply = await api.queueAgentMessage(id, text);
        showQueue(id, reply.queued);
        // The run ended while the message went out: it started a run of its own.
        if (reply.started && !runningRef.current) followOpenRun(id);
      });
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

  /** `/queue`: list the thread's queue; `send`, `drop <n>` or `clear` act on it. */
  function queueCommand(arg?: string) {
    const [action = '', n] = (arg ?? '').trim().split(/\s+/);
    const id = thread?.id;
    if (!id) return;
    if (action === 'send' && !n) {
      if (!queued.length) setNotes(['Nothing is queued.']);
      else if (runningRef.current) setError('A run is in progress; the queue goes on when it ends.');
      else sendQueue();
      return;
    }
    if (action === 'drop' && n) {
      const item = queued[Number(n) - 1];
      if (!item) setError(`No queued message ${n}; /queue lists them.`);
      else void dropQueued(item.id);
      return;
    }
    if (action === 'clear' && !n) {
      const items = queued;
      void guarded(async () => {
        for (const item of items) showQueue(id, (await api.dropQueuedMessage(id, item.id)).queued);
        setNotes([items.length ? `Dropped ${items.length} queued message(s).` : 'Nothing is queued.']);
      });
      return;
    }
    if (action) {
      setError('Usage: /queue [send | drop <n> | clear]');
      return;
    }
    setNotes([queued.length ? `Queued (the first starts when a run ends done):\n${queued.map((q, i) => `${i + 1}. ${queuedLine(q)}`).join('\n')}` : 'Nothing is queued.']);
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

  /** Drops a deleted thread: closes it when open, forgets it as main, refreshes the list. */
  async function forgetThread(id: string, notice: string) {
    if (id === mainId) {
      // The main thread: forget it; the next visit creates a new one.
      removeStored(MAIN_KEY);
      setMainId(null);
    }
    if (threadRef.current?.id === id) {
      setDeleting(null);
      setCenter(null);
      setDiffView(null);
      setConnorView(null);
      setInspectView(null);
      setThread(null);
      setNotes([notice]);
    }
    await refreshList();
  }

  /** Deletes the open thread after the confirm row; the branch stays. */
  async function deleteThread(force: boolean) {
    if (!thread) return;
    const id = thread.id;
    setError('');
    try {
      const done = await accountApi.deleteThread(id, force);
      await forgetThread(id, done.notice);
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
      setNotes([on ? 'Plan mode on: the agent reads and proposes a plan; writes and other commands are refused. The chart shows the plan (Plan lens).' : 'Plan mode off: the agent may change files again.']);
    });
  }

  /** Approves the thread's plan: plan mode off, its steps become the todo list, and the
   * agent is told to carry it out. */
  async function approvePlan() {
    if (!thread) return;
    if (runningRef.current) return setError('A run is in progress; approve the plan when it ends.');
    let approved = false;
    await guarded(async () => {
      applyThread(await api.approveAgentProposal(thread.id));
      approved = true;
    });
    if (approved) send(approvalMessage(thread.proposal));
  }

  /** Answers the pending request; `answer` is the pick for an `ask_user` question. */
  function decide(decision: AgentDecision, answer?: QuestionAnswer) {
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
    void run('Continuing…', () => api.startAgent(thread.id, { decision: answer ? { decision, answer } : { decision } }));
  }

  return {
    diff,
    removing,
    setRemoving,
    requestsOpen,
    setRequestsOpen,
    contextBox,
    setContextBox,
    forkDraft,
    setForkDraft,
    clearedAt,
    setClearedAt,
    review,
    setReview,
    providersFocus,
    setProvidersFocus,
    deleting,
    setDeleting,
    runningRef,
    live,
    childLine,
    queued,
    dropQueued,
    sendQueue,
    pickModel,
    saveContext,
    acceptRequest,
    dismissRequest,
    toggleDiff,
    removeWorktree,
    appliedToMain,
    startThread,
    startFromIssue,
    continueWith,
    fork,
    open,
    run,
    stopRun,
    stopTree,
    send,
    queueCommand,
    openHelp,
    runCustom,
    runInit,
    applyInit,
    sendReview,
    sendDiffComments,
    showProviders,
    archiveThread,
    deleteThread,
    forgetThread,
    showInspect,
    setPlan,
    approvePlan,
    decide,
  };
}

export type ThreadActions = ReturnType<typeof useThreadActions>;
