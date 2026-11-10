import { useEffect, useState } from 'react';

import { followAttention } from '../agent/agentRun.js';
import { api } from '../api/api.js';
import type { AttentionReport } from '../api/types.js';

/** `GET /api/agent/attention`, read again on each `thread.attention_changed` (and on a
 * reconnect), and the time the ages are counted from (it moves every 30 s). */
export function useAttention(): { report: AttentionReport | null; nowMs: number } {
  const [report, setReport] = useState<AttentionReport | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    const read = () => {
      api
        .agentAttention()
        .then((r) => {
          setReport(r);
          setNowMs(Date.now());
        })
        .catch(() => undefined);
    };
    // Read once now: a proxy (the Vite dev server) may hold the stream's open event
    // until the first change.
    read();
    return followAttention(read);
  }, []);
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  return { report, nowMs };
}
