import { initialModel } from '../../api/agentModels.js';
import { api } from '../../api/api.js';
import { parseArchiveArg, parseDeleteArg, parseProviderArg, accountApi, logoutNote } from '../../commands/accountCommands.js';
import { connorApi, pickGrant, splitAction } from '../../commands/connorCommands.js';
import { parseContextArg, parseSummaryArg } from '../../commands/historyCommands.js';
import { inspectApi, parseMcpArg, parseSpecArg, specTarget } from '../../commands/inspectCommands.js';
import { planArg } from '../../commands/modeCommands.js';
import { effortLine, parseModelArg } from '../../commands/modelCommands.js';
import { bisectRequest, parseReviewArg, reviewApi, type QueueRequest } from '../../commands/reviewCommands.js';
import { parseInitArg } from '../../commands/setupCommands.js';
import { describeError } from '../../ui/toasts.js';
import { clip, mergeCommand, threadTitle } from '../agentView.js';
import { worktreeAction, worktreeLines } from '../diffView.js';
import { copyText, exportFileName, finishedReplies, replyToCopy } from '../mentions.js';
import { downloadText, selectCopy } from './browserFiles.js';
import { delegatedParent, keyOf } from './panelLogic.js';
import type { ActionInputs, ThreadActions } from './useThreadActions.js';

export type CommandInputs = ActionInputs &
  ThreadActions & {
    /** `/threads`: each increment opens the thread picker. */
    setThreadPicker: (update: (n: number) => number) => void;
    setShowArchived: (on: boolean) => void;
    setRewindOpen: (open: boolean) => void;
    onOpenFile?: (path: string, line: number) => void;
    onShowClaims?: () => void;
    onShowFleet?: () => void;
    onOpenQueue?: (request: QueueRequest) => void;
  };

/**
 * Slash commands in the web UI, by name. Each command group adds its entries under its
 * heading; the catalog (GET /api/commands) describes them, this maps them to actions.
 */
export function commandHandlers(c: CommandInputs): Record<string, (args: string[]) => void> {
  const { thread, threads, models, threadModel, busy, requests, setThread, applyThread, setNotes, setError, showError, setBusy, guarded, refreshList, refreshModels, refreshRequests } = c;
  const { setCenter, setDiffView, setConnorView, setInspectView, setSummaryEdit, setInput } = c;
  const { setClearedAt, setContextBox, setReview, setProvidersFocus, setDeleting, setThreadPicker, setShowArchived, setRewindOpen } = c;
  const { openHelp, startThread, startFromIssue, fork, pickModel, run, saveContext, removeWorktree, acceptRequest, dismissRequest, open, sendReview, queueCommand, showInspect, showProviders, archiveThread, setPlan, runInit } = c;
  const { onOpenFile, onShowClaims, onShowFleet, onOpenQueue } = c;
  return {
    // Thread group (#265)
    help: (args) => openHelp(args[0]),
    new: (args) => void startThread(thread?.scope ?? '.', args[0] ?? '', undefined, keyOf(initialModel(models, threadModel))),
    orchestrate: (args) => void startThread(thread?.scope ?? '.', args[0] ?? '', undefined, keyOf(initialModel(models, threadModel)), true),
    wake: (args) => {
      if (!thread) return;
      const row = threads.find((t) => t.id === thread.id);
      const word = args[0]?.trim() ?? '';
      if (!word) return setNotes([`Wake on child done is ${row?.wake_on_child_done ? 'on' : 'off'}${row?.orchestrate ? '' : ' (only a lead thread has it)'}. /wake on starts a lead run when one of its threads ends.`]);
      if (word !== 'on' && word !== 'off') return setError(`Unknown \`/wake ${word}\`; use /wake, /wake on or /wake off.`);
      void api
        .setAgentWake(thread.id, word === 'on')
        .then(async (h) => {
          setNotes([h.wake_on_child_done ? 'Wake on child done on: a thread of this lead that ends starts a lead run with a note.' : 'Wake on child done off.']);
          await refreshList();
        })
        .catch(showError);
    },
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
        const parent = delegatedParent(threads, thread);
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
    fleet: () => onShowFleet?.(),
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
      const parent = delegatedParent(threads, thread);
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
}
