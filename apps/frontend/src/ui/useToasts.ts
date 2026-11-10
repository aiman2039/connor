import { useCallback, useEffect, useRef, useState } from 'react';
import { describeError, isExpired, nextExpiry, pushToast, type Toast, type ToastLevel } from './toasts.js';

/** Floating notices: info and warnings fade, errors stay until dismissed. */
export function useToasts() {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const toastSeq = useRef(0);
  const notify = useCallback((text: string, level: ToastLevel = 'info') => {
    if (!text) return;
    toastSeq.current += 1;
    const id = toastSeq.current;
    setToasts((prev) => pushToast(prev, text, level, id, Date.now()));
  }, []);
  const notifyError = useCallback((e: unknown) => notify(describeError(e), 'error'), [notify]);
  const dismissToast = useCallback((id: number) => setToasts((prev) => prev.filter((t) => t.id !== id)), []);
  // Drop faded notices when the next one expires.
  useEffect(() => {
    const wait = nextExpiry(toasts, Date.now());
    if (wait === null) return;
    const timer = window.setTimeout(() => {
      const now = Date.now();
      setToasts((prev) => prev.filter((t) => !isExpired(t, now)));
    }, wait + 20);
    return () => window.clearTimeout(timer);
  }, [toasts]);
  return { toasts, setToasts, notify, notifyError, dismissToast };
}
