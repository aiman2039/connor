import { useState } from 'react';
import { api } from '../api/api.js';
import type { CheckResponse, CheckSnapshot } from '../api/types.js';

/** The graph and the check were read at different states (only when the overlay shows). */
export function checkIsStale(overlayActive: boolean, graph: CheckSnapshot | null, check: CheckResponse | null): boolean {
  return overlayActive && graph !== null && check !== null && graph.id !== check.snapshot.id;
}

/** The latest `connor check` result (findings, intents, specs), loaded on demand, and the
 *  snapshot of the graph on screen to compare it with. */
export function useCheck(notifyError: (e: unknown) => void) {
  const [checkData, setCheckData] = useState<CheckResponse | null>(null);
  const [checking, setChecking] = useState(false);
  const [graphSnapshot, setGraphSnapshot] = useState<CheckSnapshot | null>(null);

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

  return { checkData, setCheckData, checking, refreshCheck, graphSnapshot, setGraphSnapshot };
}
