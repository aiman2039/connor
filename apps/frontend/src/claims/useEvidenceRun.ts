import { useState } from 'react';
import { api } from '../api/api.js';
import type { CheckResponse } from '../api/types.js';

/** `Run evidence` on a card: runs the `holds` tests of one component on the server and
 *  replaces the check data with the reply (the same as `GET /api/check`). */
export function useEvidenceRun(setCheck: (data: CheckResponse) => void, onError: (e: unknown) => void) {
  const [running, setRunning] = useState<string | null>(null);
  async function run(folder: string) {
    setRunning(folder);
    try {
      setCheck(await api.runEvidence(folder));
    } catch (e) {
      onError(e);
    } finally {
      setRunning(null);
    }
  }
  return { run: (folder: string) => void run(folder), running };
}
