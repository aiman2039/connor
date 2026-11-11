import { useEffect, useState } from 'react';

import { followAttention } from '../agent/agentRun.js';
import { api } from '../api/api.js';
import type { AttentionReport } from '../api/types.js';

/** Reads `GET /api/agent/attention` when the shared attention stream opens (or at once when
 * it is already open) and again on each `thread.attention_changed`. The stream only sends
 * changes; its `open` is the first read. The server sends `: open` at once (#721), so the
 * open event is prompt also through the Vite dev proxy and no read before it is needed. */
export function followAttentionReport(onReport: (report: AttentionReport) => void): () => void {
  return followAttention(() => {
    api
      .agentAttention()
      .then(onReport)
      .catch(() => undefined);
  });
}

/** The attention report, read again on each `thread.attention_changed` (and on a
 * reconnect), and the time the ages are counted from (it moves every 30 s). */
export function useAttention(): { report: AttentionReport | null; nowMs: number } {
  const [report, setReport] = useState<AttentionReport | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(
    () =>
      followAttentionReport((r) => {
        setReport(r);
        setNowMs(Date.now());
      }),
    [],
  );
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  return { report, nowMs };
}
