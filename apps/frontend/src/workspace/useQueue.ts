import { useCallback, useEffect, useRef, useState } from 'react';
import { followAttention } from '../agent/agentRun.js';
import { api } from '../api/api.js';
import type { AgentThreadHeader, BlockedTarget, HarnessConfig, StatementProposal, ThreadQueue } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { queueAsk, type QueueRequest } from '../commands/reviewCommands.js';

interface QueueDeps {
  goal: string;
  config: HarnessConfig;
  setBusy: (label: string) => void;
  notify: (text: string) => void;
  notifyError: (e: unknown) => void;
  refreshUsage: () => Promise<void>;
  /** Shows the Queue tab in the right dock. */
  showQueueTab: () => void;
  /** Makes `id` the app's active thread (a queue opened at a scope, `/bisect`). */
  onThread: (id: string) => void;
}

/** Agent threads and the selected thread's One-by-One review queue. */
export function useQueue({ goal, config, setBusy, notify, notifyError, refreshUsage, showQueueTab, onThread }: QueueDeps) {
  const [agentThreads, setAgentThreads] = useState<AgentThreadHeader[]>([]);
  const [queueCounts, setQueueCounts] = useState<Record<string, number>>({});
  const [threadQueue, setThreadQueue] = useState<ThreadQueue | null>(null);
  const [blockedTarget, setBlockedTarget] = useState<BlockedTarget | null>(null);
  /** A queue submit that waits for the user to accept the statements it would write. */
  const [queueConfirm, setQueueConfirm] = useState<{ proposal: StatementProposal; allowTargets?: string[] } | null>(null);
  const [queueCommentInput, setQueueCommentInput] = useState('');
  const [queueSplitQuestion, setQueueSplitQuestion] = useState('');

  const showQueue = (updated: ThreadQueue) => {
    setThreadQueue(updated);
    setQueueCounts((prev) => ({ ...prev, [updated.threadId]: updated.items.length }));
  };

  const refreshAgentThreads = useCallback(async () => {
    try {
      const [list, counts] = await Promise.all([api.agentThreads(), api.agentQueues()]);
      setAgentThreads(list);
      setQueueCounts(Object.fromEntries(counts.map((c) => [c.threadId, c.items])));
      return list;
    } catch {
      return [];
    }
  }, []);

  // Thread states change while runs go on: read the list again on each attention event.
  useEffect(() => followAttention(() => void refreshAgentThreads()), [refreshAgentThreads]);

  /** The thread asked for last; an older answer that comes in after it is dropped. */
  const wanted = useRef<string | null>(null);

  async function selectQueueThread(id: string): Promise<ThreadQueue | null> {
    wanted.current = id;
    try {
      const queue = await api.threadQueue(id);
      if (wanted.current !== id) return null;
      showQueue(queue);
      setBlockedTarget(null);
      setQueueConfirm(null);
      return queue;
    } catch (e) {
      notifyError(e);
      return null;
    }
  }

  /** `/bisect` from the agent panel: the thread's queue in the Queue tab; the model adds items when asked or empty. */
  async function openQueueForThread(request: QueueRequest) {
    onThread(request.threadId);
    const queue = await selectQueueThread(request.threadId);
    if (!queue) return;
    showQueueTab();
    const ask = queueAsk(request, queue.items.length, displayScope(request.scope));
    if (ask) await askQueueItems(ask, queue);
  }

  async function askQueueItems(request: string, target = threadQueue) {
    if (!target || !request.trim()) return;
    setBusy('Asking for review items…');
    try {
      showQueue(await api.queueAskItems(target.threadId, request.trim(), config));
      await refreshUsage();
    } catch (e) {
      notifyError(e);
    } finally {
      setBusy('');
    }
  }

  async function openQueueAtScope(scope: string, title: string) {
    try {
      const queue = await api.openScopeQueue(scope, goal, title);
      wanted.current = queue.threadId;
      onThread(queue.threadId);
      showQueue(queue);
      setBlockedTarget(null);
      setQueueConfirm(null);
      showQueueTab();
      await refreshAgentThreads();
    } catch (e) {
      notifyError(e);
    }
  }

  async function submitQueue(allowTargets?: string[], statements?: string[]) {
    if (!threadQueue) return;
    setBusy('Submitting batch…');
    try {
      const result = await api.queueSubmit(threadQueue.threadId, allowTargets, statements);
      showQueue(result.queue);
      setBlockedTarget(result.blocked ?? null);
      setQueueConfirm(result.confirm ? { proposal: result.confirm, allowTargets } : null);
      if (!result.blocked && !result.confirm) {
        const n = result.saved;
        notify(`Saved ${n} answer${n === 1 ? '' : 's'} to ${displayScope(result.queue.scope)}`);
      }
    } finally {
      setBusy('');
    }
  }

  async function widenAndSubmit(target: string) {
    if (!threadQueue) return;
    try {
      showQueue(await api.queueWiden(threadQueue.threadId, target));
      await submitQueue();
    } catch (e) {
      notifyError(e);
    }
  }

  return {
    agentThreads,
    queueCounts,
    threadQueue,
    blockedTarget,
    setBlockedTarget,
    queueConfirm,
    queueCommentInput,
    setQueueCommentInput,
    queueSplitQuestion,
    setQueueSplitQuestion,
    showQueue,
    refreshAgentThreads,
    selectQueueThread,
    openQueueForThread,
    askQueueItems,
    openQueueAtScope,
    submitQueue,
    widenAndSubmit,
  };
}
