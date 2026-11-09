import { useRef } from 'react';

/** Width limits for a side panel. */
export interface PanelLimits {
  min: number;
  max: number;
  /** The canvas never gets narrower than this. */
  minCanvas: number;
}

/** `next` clamped to the panel limits and to what leaves the canvas `minCanvas` wide
 * (`others` = width already taken by the other panel). */
export function clampWidth(next: number, limits: PanelLimits, viewport: number, others: number): number {
  const room = viewport - others - limits.minCanvas;
  return Math.round(Math.max(limits.min, Math.min(next, limits.max, Math.max(limits.min, room))));
}

interface Props {
  /** `left`: handle on the right edge of a left panel; `right`: on the left edge of a right panel. */
  side: 'left' | 'right';
  width: number;
  label: string;
  /** Called while dragging with the proposed width (caller clamps). */
  onResize: (width: number) => void;
  /** Called once when the drag ends. */
  onCommit?: () => void;
  /** Double-click: back to the default width. */
  onReset: () => void;
}

/** A drag handle on a panel edge. Keyboard: ←/→ resize by 16px. */
export function Resizer({ side, width, label, onResize, onCommit, onReset }: Props) {
  const start = useRef<{ x: number; width: number } | null>(null);
  const sign = side === 'left' ? 1 : -1;
  return (
    <div
      className={`resizer resizer-${side}`}
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={width}
      tabIndex={0}
      title={`${label}: drag to resize, double-click to reset`}
      onPointerDown={(e) => {
        start.current = { x: e.clientX, width };
        e.currentTarget.setPointerCapture(e.pointerId);
        document.body.classList.add('resizing');
      }}
      onPointerMove={(e) => {
        if (!start.current) return;
        onResize(start.current.width + sign * (e.clientX - start.current.x));
      }}
      onPointerUp={(e) => {
        if (!start.current) return;
        start.current = null;
        e.currentTarget.releasePointerCapture(e.pointerId);
        document.body.classList.remove('resizing');
        onCommit?.();
      }}
      onDoubleClick={onReset}
      onKeyDown={(e) => {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        e.preventDefault();
        const step = (e.key === 'ArrowRight' ? 16 : -16) * sign;
        onResize(width + step);
        onCommit?.();
      }}
    />
  );
}
