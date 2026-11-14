import { Bot, Cpu, FileCode, GitCompare, House, ListChecks, MessageSquareText, Radar, Workflow, type LucideIcon } from 'lucide-react';
import { useEffect, type ReactNode } from 'react';

import { useUiMode } from '../ui/uiMode.js';
import { word, type WordKey } from '../ui/words.js';
import type { CenterTab, CenterView } from './centerTabs.js';

interface Props {
  tabs: CenterTab[];
  active: CenterView;
  onPick: (view: CenterView) => void;
  /** The chart's tools (nav, view, lens, layout, search), on this row so the chart keeps its height. */
  tools?: ReactNode;
  /** The left and right panel toggles at the ends. */
  left?: ReactNode;
  right?: ReactNode;
}

/** Each center view's icon; a view without one shows its label only. */
const TAB_ICONS: Partial<Record<CenterView, LucideIcon>> = {
  home: House,
  chart: Workflow,
  plan: ListChecks,
  fleet: Radar,
  agent: Bot,
  editor: FileCode,
  diff: GitCompare,
  review: MessageSquareText,
  machine: Cpu,
};

function ViewIcon({ view }: { view: CenterView }) {
  const Glyph = TAB_ICONS[view];
  return Glyph ? <Glyph size={14} aria-hidden="true" /> : null;
}

/** True when Escape belongs to something else: a menu or dialog is open, or the user types. */
function escapeTaken(e: KeyboardEvent): boolean {
  if (e.defaultPrevented) return true;
  if (document.querySelector('.context-menu, .select-list, .popover-panel, .agent-dialog, .palette, .plan-preview, .plan-modal')) return true;
  const el = e.target as HTMLElement | null;
  return !!el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT' || el.isContentEditable);
}

/** The center pane's tab bar, on the chart and on every view that covers it: which view is open; Chart (or Esc) goes back. */
/** Center views whose name Simple mode says in plain words. */
const TAB_WORDS: Partial<Record<CenterView, WordKey>> = { chart: 'chart', fleet: 'fleet', diff: 'diff' };

export function CenterTabBar({ tabs, active, onPick, tools, left, right }: Props) {
  const { mode } = useUiMode();
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !escapeTaken(e)) onPick('chart');
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onPick]);

  return (
    <div className={`center-tabs${tools ? ' with-tools' : ''}`} role="tablist" aria-label="Center views">
      {left}
      {tabs.map((t) => (
        <button
          key={t.id}
          role="tab"
          aria-selected={t.id === active}
          className={`center-tab${t.id === active ? ' on' : ''}`}
          title={t.off ?? t.title}
          disabled={t.off !== null}
          onClick={() => t.id !== active && onPick(t.id)}
        >
          <ViewIcon view={t.id} />
          {TAB_WORDS[t.id] ? word(TAB_WORDS[t.id]!, mode) : t.label}
        </button>
      ))}
      {tools && <div className="center-tabs-tools">{tools}</div>}
      {right && <span className={`center-tabs-end${tools ? ' after-tools' : ''}`}>{right}</span>}
    </div>
  );
}
