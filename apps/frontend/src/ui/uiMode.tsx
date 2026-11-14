import { createContext, useCallback, useContext, useMemo, useState, type ReactNode } from 'react';

import { readStored, writeStored } from './safeStorage.js';

/** How much of Connor's machinery the UI shows: `simple` speaks plain words and hides ids,
 *  codes and git terms; `expert` shows everything as named in the code and docs. */
export type UiMode = 'simple' | 'expert';

const KEY = 'connor.uiMode';

/** The stored mode; a new user starts in Simple. */
export function storedMode(raw: string | null): UiMode {
  return raw === 'expert' ? 'expert' : 'simple';
}

interface ModeState {
  mode: UiMode;
  setMode: (mode: UiMode) => void;
}

// Without a provider (component tests, isolated renders) the UI keeps the precise terms.
const ModeContext = createContext<ModeState>({ mode: 'expert', setMode: () => undefined });

/** Holds the mode for the app, remembered in this browser. */
export function UiModeProvider({ children, initial }: { children: ReactNode; initial?: UiMode }) {
  const [mode, set] = useState<UiMode>(() => initial ?? storedMode(readStored(KEY)));
  const setMode = useCallback((next: UiMode) => {
    set(next);
    writeStored(KEY, next);
  }, []);
  const value = useMemo(() => ({ mode, setMode }), [mode, setMode]);
  return <ModeContext.Provider value={value}>{children}</ModeContext.Provider>;
}

/** The current mode and its setter. */
export function useUiMode(): ModeState {
  return useContext(ModeContext);
}
