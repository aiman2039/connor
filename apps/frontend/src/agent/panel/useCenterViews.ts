import { useCallback, useEffect, useState } from 'react';

import type { WorktreeDiff } from '../../api/types.js';
import type { ConnorView } from '../../commands/connorCommands.js';
import type { InspectView } from '../../commands/inspectCommands.js';
import type { SpecProposal } from '../../commands/setupCommands.js';
import type { AgentCenterTab } from '../AgentCenterView.js';
import { agentCenterKind, type AgentCenterKind } from '../agentView.js';

/**
 * The agent views shown in the center pane instead of the chart: a context tab, `/diff`,
 * a Connor view, an inspect view or the `/init` proposal. Opening one closes the others.
 */
export function useCenterViews(threadId: string | null, onCenterChange: (kind: AgentCenterKind | null) => void) {
  const hasThread = threadId !== null;
  /** The view shown in the center pane, or null for the chart. */
  const [center, setCenter] = useState<AgentCenterTab | null>(null);
  const previewOpen = center !== null && center !== 'settings';
  /** `/diff`: the diff shown in the center pane, for thread `id`. */
  const [diffView, setDiffView] = useState<{ id: string; diff: WorktreeDiff; path: string | null } | null>(null);
  /** `/help <command>`: shown first in the help view. */
  const [helpFocus, setHelpFocus] = useState<string | null>(null);
  /** `/requests`, `/check`, `/scope`: shown in the center pane while no other agent view is. */
  const [connorView, setConnorView] = useState<ConnorView | null>(null);
  /** `/mcp`, `/hooks`, `/components`, `/feedback`: shown in the center pane like `connorView`. */
  const [inspectView, setInspectView] = useState<InspectView | null>(null);
  /** `/init` on an existing `.connor.md`: the proposal shown in the center pane. */
  const [initView, setInitView] = useState<SpecProposal | null>(null);
  /** `/summary edit`: each increment opens the History view's summary editor. */
  const [summaryEdit, setSummaryEdit] = useState(0);
  // Leaving the History view drops a pending `/summary edit`, so a later visit shows the summary.
  useEffect(() => {
    if (center !== 'history') setSummaryEdit(0);
  }, [center]);

  const kind = agentCenterKind({ hasThread, center, diff: diffView !== null && diffView.id === threadId, connor: connorView, inspect: inspectView !== null, init: initView !== null });
  useEffect(() => {
    onCenterChange(kind);
  }, [kind, onCenterChange]);
  // Another center view replaces the `/init` proposal (it is discarded).
  useEffect(() => {
    if (center || diffView || connorView || inspectView) setInitView(null);
  }, [center, diffView, connorView, inspectView]);
  // A context tab replaces the `/diff`, Connor and inspect views; those replace each other.
  useEffect(() => {
    if (center) {
      setDiffView(null);
      setConnorView(null);
      setInspectView(null);
    }
  }, [center]);
  useEffect(() => {
    if (diffView) {
      setConnorView(null);
      setInspectView(null);
    }
  }, [diffView]);
  useEffect(() => {
    if (connorView) {
      setDiffView(null);
      setInspectView(null);
    }
  }, [connorView]);
  useEffect(() => {
    if (inspectView) {
      setDiffView(null);
      setConnorView(null);
    }
  }, [inspectView]);
  useEffect(() => () => onCenterChange(null), [onCenterChange]);

  const closeCenter = useCallback(() => setCenter(null), []);
  const closeDiffView = useCallback(() => setDiffView(null), []);
  /** Back to the chart: every agent view closes (a pending `/init` proposal is discarded). */
  const closeAll = useCallback(() => {
    setCenter(null);
    setDiffView(null);
    setConnorView(null);
    setInspectView(null);
    setInitView(null);
  }, []);

  return {
    center,
    setCenter,
    previewOpen,
    diffView,
    setDiffView,
    helpFocus,
    setHelpFocus,
    connorView,
    setConnorView,
    inspectView,
    setInspectView,
    initView,
    setInitView,
    summaryEdit,
    setSummaryEdit,
    closeCenter,
    closeDiffView,
    closeAll,
  };
}

export type CenterViews = ReturnType<typeof useCenterViews>;
