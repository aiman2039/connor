import { useCallback, useEffect, useState } from 'react';
import { api } from '../api/api.js';
import type { AgentModels, UsageLogEntry, UsageReport } from '../api/types.js';
import { repoLabel } from './health.js';

/** The dot next to the graph pill: '' while the first answer is pending. */
export type HealthState = 'ok' | 'no-model' | 'model-error' | 'auth' | 'down' | '';

/** Server and model health, read now and every 30 s. */
export function useHealth() {
  const [health, setHealth] = useState('');
  const [modelLabel, setModelLabel] = useState('');
  const [healthState, setHealthState] = useState<HealthState>('');
  const [modelAnswered, setModelAnswered] = useState(false);
  /** Why the turn-end gate is off; null when it is on or not known yet. */
  const [gateOff, setGateOff] = useState<string | null>(null);
  /** `repo / branch` of the workspace root; '' before the first answer. */
  const [repo, setRepo] = useState('');

  const refreshHealth = useCallback(async () => {
    try {
      const h = await api.health();
      setRepo(repoLabel(h.workspaceRoot, h.branch));
      setModelLabel(h.model.ok ? h.model.detail : `unavailable: ${h.model.detail}`);
      setModelAnswered(h.model.lastCall === 'ok');
      setGateOff(h.turnGate && !h.turnGate.on ? (h.turnGate.reason ?? 'unknown') : null);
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

  useEffect(() => {
    void refreshHealth();
    const timer = window.setInterval(() => void refreshHealth(), 30000);
    return () => window.clearInterval(timer);
  }, [refreshHealth]);

  return { health, modelLabel, healthState, modelAnswered, gateOff, repo, refreshHealth };
}

/** Token usage per scoped turn and per provider instance, and the models the queue can pick from. */
export function useUsage(refreshHealth: () => Promise<void>) {
  const [usageTotals, setUsageTotals] = useState<Record<string, number>>({});
  const [usageLogs, setUsageLogs] = useState<UsageLogEntry[]>([]);
  const [usageThreads, setUsageThreads] = useState<UsageReport | null>(null);
  const [queueModels, setQueueModels] = useState<AgentModels | null>(null);
  const refreshUsage = useCallback(async () => {
    try {
      const u = await api.usage();
      setUsageTotals(u.totals);
      setUsageLogs(u.logs);
      setUsageThreads(u.threads ?? null);
    } catch {
      // Non-fatal on startup
    }
    void refreshHealth();
    api.agentModels().then(setQueueModels).catch(() => {});
  }, [refreshHealth]);
  return { usageTotals, usageLogs, usageThreads, queueModels, refreshUsage };
}
