import { useEffect, type ReactNode } from 'react';

import type { CenterTab, CenterView } from './centerTabs.js';

interface Props {
  tabs: CenterTab[];
  active: CenterView;
  onPick: (view: CenterView) => void;
  /** The panel toggles at the ends (the chart toolbar is hidden while a view covers it). */
  left?: ReactNode;
  right?: ReactNode;
}

/** True when Escape belongs to something else: a menu or dialog is open, or the user types. */
function escapeTaken(e: KeyboardEvent): boolean {
  if (e.defaultPrevented) return true;
  if (document.querySelector('.context-menu, .select-list, .popover-panel, .agent-dialog, .palette')) return true;
  const el = e.target as HTMLElement | null;
  return !!el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT' || el.isContentEditable);
}

/** The center pane's tab bar, shown while a view covers the chart: which view is open; Chart (or Esc) goes back. */
export function CenterTabBar({ tabs, active, onPick, left, right }: Props) {
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !escapeTaken(e)) onPick('chart');
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onPick]);

  return (
    <div className="center-tabs" role="tablist" aria-label="Center views">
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
          {t.label}
        </button>
      ))}
      {right && <span className="center-tabs-end">{right}</span>}
    </div>
  );
}
