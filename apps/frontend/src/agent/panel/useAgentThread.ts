import { useCallback, useEffect, useReducer, useRef, useState, type SetStateAction } from 'react';

import { api } from '../../api/api.js';
import type { AgentModels, AgentThreadHeader, AgentThreadView, ChangeRequest, NotifySettings } from '../../api/types.js';
import { readStored } from '../../ui/safeStorage.js';
import { describeError } from '../../ui/toasts.js';
import { followAttention } from '../agentRun.js';
import { IDLE_RUN, runStateReducer } from '../agentView.js';
import { attentionBody, attentionCount, attentionTitle, newlyNeedingUser, toNotify } from '../threadAttention.js';

/** localStorage key: this browser's main thread (one per person/browser). */
export const MAIN_KEY = 'connor.mainThread';

/** The agent panel's shared state: the thread list, the open thread, its run, notes and errors. */
export function useAgentThread() {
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
  const [models, setModels] = useState<AgentModels | null>(null);
  const [mainId, setMainId] = useState<string | null>(() => readStored(MAIN_KEY));
  const [listed, setListed] = useState(false);
  /** Open change requests agents filed for other components. */
  const [requests, setRequests] = useState<ChangeRequest[]>([]);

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

  const refreshRequests = useCallback(async () => {
    try {
      setRequests(await api.requests('open'));
    } catch {
      // The count is a hint; a failed refresh keeps the last one.
    }
  }, []);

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

  return {
    threads,
    setThreads,
    thread,
    threadRef,
    setThread,
    applyThread,
    notes,
    setNotes,
    dispatchRun,
    busy,
    running,
    setBusy,
    error,
    setError,
    showError,
    guarded,
    models,
    refreshModels,
    mainId,
    setMainId,
    listed,
    requests,
    refreshRequests,
    refreshList,
  };
}

export type AgentThreadState = ReturnType<typeof useAgentThread>;
