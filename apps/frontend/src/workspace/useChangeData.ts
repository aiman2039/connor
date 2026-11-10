import { useEffect, useState } from 'react';
import { api } from '../api/api.js';
import type { CheckResponse, FindingsTrend, GraphDiff, HeatReport, RuntimeReport } from '../api/types.js';
import { runtimeOverlay, runtimeSummary } from '../chart/runtimeView.js';
import type { ToastLevel } from '../ui/toasts.js';

interface ChangeDeps {
  setBusy: (label: string) => void;
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
  checkData: CheckResponse | null;
  refreshCheck: () => Promise<CheckResponse | null>;
  /** The folders of the visible cards, as of the latest render. */
  visibleFolders: () => string[];
}

/** Data of the Change and Runtime lenses: heat, compare, findings trend, runtime trace. */
export function useChangeData({ setBusy, notify, notifyError, checkData, refreshCheck, visibleFolders }: ChangeDeps) {
  /** Change heat (git); `null` when off. */
  const [heatData, setHeatData] = useState<HeatReport | null>(null);
  /** Graph diff against a base revision; `null` when off. */
  const [diffData, setDiffData] = useState<GraphDiff | null>(null);
  /** Imported runtime trace edges; `null` when off. */
  const [runtimeData, setRuntimeData] = useState<RuntimeReport | null>(null);
  /** Runtime compare: mark runtime edges the specs do not declare in `uses`. */
  const [runtimeCompare, setRuntimeCompare] = useState(false);
  const [compareBase, setCompareBase] = useState('HEAD~10');
  /** Findings per commit from saved check runs (History: Trend); `null` when off. */
  const [trendData, setTrendData] = useState<FindingsTrend | null>(null);
  /** The commit picked on the History slider; Compare follows it. */
  const [trendPick, setTrendPick] = useState<number | null>(null);

  function toggleHeat() {
    if (heatData) {
      setHeatData(null);
      return;
    }
    api
      .heat()
      .then((h) => {
        setHeatData(h);
        notify(`Heat: ${h.range}, ${Object.keys(h.components).length} component(s) changed`);
      })
      .catch((e) => notifyError(e));
  }

  /** Posts a `tracing` JSON-lines file and draws the runtime edges it gives. */
  function loadTrace(file: File) {
    setBusy(`Reading ${file.name}…`);
    api
      .runtime(file)
      .then((report) => {
        setRuntimeData(report);
        const compare =
          runtimeCompare && checkData ? runtimeOverlay(report.edges, visibleFolders(), checkData.intents) : null;
        notify(runtimeSummary(report, compare), report.edges.length ? 'info' : 'warn');
      })
      .catch((e) => notifyError(e))
      .finally(() => setBusy(''));
  }

  async function toggleRuntimeCompare() {
    if (runtimeCompare) {
      setRuntimeCompare(false);
      return;
    }
    const data = checkData ?? (await refreshCheck());
    if (!data) return;
    setRuntimeCompare(true);
    if (runtimeData) notify(runtimeSummary(runtimeData, runtimeOverlay(runtimeData.edges, visibleFolders(), data.intents)));
  }

  function clearRuntime() {
    setRuntimeData(null);
    setRuntimeCompare(false);
  }

  function toggleTrend() {
    if (trendData) {
      setTrendData(null);
      setTrendPick(null);
      return;
    }
    setBusy('Loading the findings trend…');
    api
      .checkHistory(20)
      .then((t) => {
        setTrendData(t);
        const checked = t.commits.filter((c) => c.entry).length;
        notify(
          `Trend: ${t.commits.length} commit(s), ${checked} with a saved check run` +
            (checked === 0 ? '; run `connor check` or Violations on a commit to save one' : ''),
          checked ? 'info' : 'warn',
        );
      })
      .catch((e) => notifyError(e))
      .finally(() => setBusy(''));
  }

  // The History slider compares the chart with the picked commit, once it rests.
  useEffect(() => {
    const sha = trendPick === null ? undefined : trendData?.commits[trendPick]?.sha;
    if (!sha) return;
    const timer = window.setTimeout(() => loadCompare(sha), 350);
    return () => window.clearTimeout(timer);
  }, [trendPick, trendData]);

  function pickCommit(index: number) {
    const sha = trendData?.commits[index]?.sha;
    if (!sha) return;
    setTrendPick(index);
    setCompareBase(sha.slice(0, 12));
  }

  function toggleCompare() {
    if (diffData) {
      setDiffData(null);
      return;
    }
    loadCompare(compareBase.trim());
  }

  function loadCompare(base: string) {
    setBusy(`Comparing with ${base}…`);
    api
      .compare(base)
      .then((d) => {
        setDiffData(d);
        notify(
          `vs ${d.base} (${d.baseCommit.slice(0, 8)}): +${d.addedNodes.length} / -${d.removedNodes.length} components` +
            (d.removedNodes.length ? ` (removed: ${d.removedNodes.join(', ')})` : '') +
            `, +${d.addedEdges.length} / -${d.removedEdges.length} dependencies`,
        );
      })
      .catch((e) => notifyError(e))
      .finally(() => setBusy(''));
  }

  return {
    heatData,
    diffData,
    runtimeData,
    runtimeCompare,
    compareBase,
    setCompareBase,
    trendData,
    trendPick,
    toggleHeat,
    loadTrace,
    toggleRuntimeCompare,
    clearRuntime,
    toggleTrend,
    pickCommit,
    toggleCompare,
  };
}
