import { TOAST_TTL_MS, type Toast } from './toasts.js';

interface Props {
  toasts: Toast[];
  /** Long-running work in progress; shown until it ends. */
  busy: string;
  onDismiss: (id: number) => void;
  /** `canvas`: bottom-right of the canvas column; `page`: bottom-right of the window. */
  placement: 'canvas' | 'page';
}

/** Floating notices. Absolutely positioned, so they never move the layout. */
export function ToastStack({ toasts, busy, onDismiss, placement }: Props) {
  if (!busy && toasts.length === 0) return null;
  return (
    <div className={`toasts ${placement}`} role="region" aria-label="Notifications">
      {toasts.map((t) => (
        <div
          // A new arrival of the same notice restarts its fade.
          key={`${t.id}-${t.count}`}
          className={`toast ${t.level}`}
          role={t.level === 'error' ? 'alert' : 'status'}
          style={t.level === 'error' ? undefined : { animationDelay: `0s, ${TOAST_TTL_MS - 400}ms` }}
        >
          <span className="toast-text">{t.text}</span>
          {t.count > 1 && <span className="toast-count">×{t.count}</span>}
          <button className="icon ghost toast-close" onClick={() => onDismiss(t.id)} aria-label="Dismiss">
            ×
          </button>
        </div>
      ))}
      {busy && (
        <div className="toast busy" role="status">
          <span className="toast-spinner" aria-hidden="true" />
          <span className="toast-text">{busy}</span>
        </div>
      )}
    </div>
  );
}
