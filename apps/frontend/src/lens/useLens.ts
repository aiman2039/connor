import { useEffect, useState, type RefObject } from 'react';

import { readStored, writeStored } from '../ui/safeStorage.js';
import { LENS_KEY, lensForKey, readLens, type Lens } from './lens.js';

/** True when a key press belongs to a text field, not to the canvas. */
function typing(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  return Boolean(el && (el.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName)));
}

/** The active lens, remembered in this browser. Keys `1`–`8` switch it while the canvas
 *  (or nothing) has focus and `enabled` is true. */
export function useLens(canvas: RefObject<HTMLElement | null>, enabled: boolean): [Lens, (lens: Lens) => void] {
  const [lens, setLensState] = useState<Lens>(() => readLens(readStored(LENS_KEY)));
  const setLens = (next: Lens) => {
    setLensState(next);
    writeStored(LENS_KEY, next);
  };
  useEffect(() => {
    if (!enabled) return;
    const key = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || typing(e.target)) return;
      const active = document.activeElement;
      if (active && active !== document.body && !canvas.current?.contains(active)) return;
      const next = lensForKey(e.key);
      if (!next) return;
      setLensState(next);
      writeStored(LENS_KEY, next);
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [enabled, canvas]);
  return [lens, setLens];
}
