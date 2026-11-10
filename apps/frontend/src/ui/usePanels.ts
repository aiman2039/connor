import { useState } from 'react';
import { clampWidth } from './Resizer.js';
import { readStored, writeStored } from './safeStorage.js';

const DRAWER_LIMITS = { min: 180, max: 560, minCanvas: 360 };
const DOCK_LIMITS = { min: 280, max: 760, minCanvas: 360 };

/** A stored positive number, or `fallback`. */
function stored(key: string, fallback: number): number {
  const v = Number(readStored(key));
  return Number.isFinite(v) && v > 0 ? v : fallback;
}

/** An open-state setter that also remembers the value under `key`. */
function rememberOpen(set: (update: (open: boolean) => boolean) => void, key: string) {
  return (next: boolean | ((open: boolean) => boolean)) =>
    set((open) => {
      const value = typeof next === 'function' ? next(open) : next;
      writeStored(key, value ? '1' : '2');
      return value;
    });
}

/** Side panels (left drawer, right dock): open state and widths, remembered per browser. */
export function usePanels() {
  const narrow = typeof window !== 'undefined' && window.innerWidth < 1400;
  const DRAWER_DEFAULT = narrow ? 240 : 288;
  const DOCK_DEFAULT = narrow ? 340 : 384;
  const [drawerOpen, setDrawerOpenRaw] = useState(() => stored('connor.drawerOpen', 1) === 1);
  const [dockOpen, setDockOpenRaw] = useState(() => stored('connor.dockOpen', 1) === 1);
  const [drawerW, setDrawerW] = useState(() => stored('connor.drawerW', DRAWER_DEFAULT));
  const [dockW, setDockW] = useState(() => stored('connor.dockW', DOCK_DEFAULT));
  /** Bumps when a panel resize ends, so the chart re-fits once (not on every drag frame). */
  const [panelCommit, setPanelCommit] = useState(0);
  const setDrawerOpen = rememberOpen(setDrawerOpenRaw, 'connor.drawerOpen');
  const setDockOpen = rememberOpen(setDockOpenRaw, 'connor.dockOpen');
  /** Props of the drawer's `Resizer`. */
  const drawerResize = {
    width: drawerW,
    onResize: (w: number) => setDrawerW(clampWidth(w, DRAWER_LIMITS, window.innerWidth, dockOpen ? dockW : 0)),
    onCommit: () => {
      writeStored('connor.drawerW', String(drawerW));
      setPanelCommit((n) => n + 1);
    },
    onReset: () => {
      setDrawerW(DRAWER_DEFAULT);
      writeStored('connor.drawerW', String(DRAWER_DEFAULT));
      setPanelCommit((n) => n + 1);
    },
  };
  /** Props of the dock's `Resizer`. */
  const dockResize = {
    width: dockW,
    onResize: (w: number) => setDockW(clampWidth(w, DOCK_LIMITS, window.innerWidth, drawerOpen ? drawerW : 0)),
    onCommit: () => {
      writeStored('connor.dockW', String(dockW));
      setPanelCommit((n) => n + 1);
    },
    onReset: () => {
      setDockW(DOCK_DEFAULT);
      writeStored('connor.dockW', String(DOCK_DEFAULT));
      setPanelCommit((n) => n + 1);
    },
  };
  return { drawerOpen, setDrawerOpen, dockOpen, setDockOpen, drawerW, dockW, panelCommit, setPanelCommit, drawerResize, dockResize };
}
