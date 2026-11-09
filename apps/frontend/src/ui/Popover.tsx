import { useEffect, useId, useRef, useState, type ReactNode } from 'react';

import { Icon } from './Icon.js';

interface Props {
  /** Button text. */
  label: ReactNode;
  title?: string;
  /** Highlights the button (for example when an overlay inside is on). */
  on?: boolean;
  className?: string;
  /** Aligns the panel to the button's right edge. */
  alignRight?: boolean;
  children: ReactNode;
}

/** Toolbar button with a themed panel under it. Closes on Escape or an outside click. */
export function Popover({ label, title, on, className, alignRight, children }: Props) {
  const id = useId();
  const ref = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const key = (e: KeyboardEvent) => {
      // A Select inside handles its own Escape and marks the event.
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      setOpen(false);
      buttonRef.current?.focus();
    };
    window.addEventListener('mousedown', outside, true);
    window.addEventListener('keydown', key);
    return () => {
      window.removeEventListener('mousedown', outside, true);
      window.removeEventListener('keydown', key);
    };
  }, [open]);

  return (
    <div ref={ref} className={`popover${className ? ` ${className}` : ''}`}>
      <button
        ref={buttonRef}
        type="button"
        className={`popover-button${on ? ' on' : ''}${open ? ' open' : ''}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={id}
        title={title}
        onClick={() => setOpen((v) => !v)}
      >
        {label}
        <Icon name="chevronDown" size={12} className="select-caret" />
      </button>
      {open && (
        <div id={id} className={`popover-panel${alignRight ? ' right' : ''}`} role="dialog" aria-label={title}>
          {children}
        </div>
      )}
    </div>
  );
}
