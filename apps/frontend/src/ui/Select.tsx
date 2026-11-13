import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';

import { Icon } from './Icon.js';
import { edgeEnabled, stepEnabled, typeAhead } from './selectKeys.js';

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  disabled?: boolean;
  /** Tooltip for the option. */
  hint?: string;
  /** Muted text after the label in the list (e.g. an age). */
  detail?: string;
}

export interface SelectProps<T extends string = string> {
  value: T | '';
  options: SelectOption<T>[];
  onChange: (value: T) => void;
  /** Shown when no option matches `value`. */
  placeholder?: string;
  disabled?: boolean;
  title?: string;
  'aria-label'?: string;
  className?: string;
  /** Text before the picked label on the button only (`Lens: `), so the list rows do not repeat it. */
  prefix?: string;
  /** Runs when the button gets focus (for lazy option loading). */
  onFocus?: () => void;
  /** Each new non-zero value opens the list and focuses the button (e.g. `/threads`). */
  openSignal?: number;
  /** Text on the button in place of the picked option's label (the list rows keep theirs). */
  display?: string;
}

interface Placement {
  left: number;
  top?: number;
  bottom?: number;
  minWidth: number;
  /** Keeps the list inside the viewport on the right (long option labels ellipsize). */
  maxWidth: number;
  maxHeight: number;
}

const MAX_LIST_HEIGHT = 280;

/**
 * Themed dropdown: a button plus a listbox popover. Use it instead of a native select element.
 * Keyboard: arrows, Home/End, Enter/Space, Escape, Tab, and type-ahead.
 */
export function Select<T extends string = string>({
  value,
  options,
  onChange,
  placeholder = 'Select…',
  disabled,
  title,
  'aria-label': ariaLabel,
  className,
  prefix,
  onFocus,
  openSignal,
  display,
}: SelectProps<T>) {
  const id = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const typed = useRef({ text: '', at: 0 });
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [place, setPlace] = useState<Placement | null>(null);

  const selectedIndex = options.findIndex((o) => o.value === value);
  const selected = selectedIndex >= 0 ? options[selectedIndex] : undefined;

  function show(at = selectedIndex) {
    if (disabled) return;
    setActive(at >= 0 && !options[at]?.disabled ? at : edgeEnabled(options, false));
    setOpen(true);
  }

  function close(refocus = true) {
    setOpen(false);
    if (refocus) buttonRef.current?.focus();
  }

  function choose(index: number) {
    const option = options[index];
    if (!option || option.disabled) return;
    close();
    if (option.value !== value) onChange(option.value);
  }

  useEffect(() => {
    if (!openSignal) return;
    buttonRef.current?.focus();
    show();
    // Only a new signal opens the list.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openSignal]);

  // Place the list under the button, or above it when the space below is short.
  useLayoutEffect(() => {
    if (!open || !buttonRef.current) return;
    const r = buttonRef.current.getBoundingClientRect();
    const below = window.innerHeight - r.bottom - 8;
    const above = r.top - 8;
    const up = below < Math.min(MAX_LIST_HEIGHT, 160) && above > below;
    const left = Math.max(8, Math.min(r.left, window.innerWidth - Math.max(r.width, 160) - 8));
    setPlace({
      left,
      minWidth: r.width,
      maxWidth: Math.max(r.width, Math.min(480, window.innerWidth - left - 8)),
      maxHeight: Math.min(MAX_LIST_HEIGHT, up ? above : below),
      ...(up ? { bottom: window.innerHeight - r.top + 4 } : { top: r.bottom + 4 }),
    });
  }, [open]);

  // Close on an outside click, scroll outside the list, or resize.
  useEffect(() => {
    if (!open) return;
    const outside = (e: Event) => {
      if (rootRef.current?.contains(e.target as Node)) return;
      setOpen(false);
    };
    const resize = () => setOpen(false);
    window.addEventListener('mousedown', outside);
    window.addEventListener('wheel', outside, { passive: true });
    window.addEventListener('resize', resize);
    return () => {
      window.removeEventListener('mousedown', outside);
      window.removeEventListener('wheel', outside);
      window.removeEventListener('resize', resize);
    };
  }, [open]);

  useEffect(() => {
    if (!open || active < 0) return;
    listRef.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [open, active]);

  function onKeyDown(e: KeyboardEvent<HTMLButtonElement>) {
    if (disabled) return;
    const key = e.key;
    if (key === 'Tab') {
      if (open) close(false);
      return;
    }
    if (key === 'Escape') {
      if (!open) return;
      // Handled here, so an enclosing popover does not close too.
      e.preventDefault();
      e.stopPropagation();
      close();
      return;
    }
    if (key === 'ArrowDown' || key === 'ArrowUp') {
      e.preventDefault();
      if (!open) return show();
      setActive((i) => stepEnabled(options, i, key === 'ArrowDown' ? 1 : -1));
      return;
    }
    if (key === 'Home' || key === 'End') {
      if (!open) return;
      e.preventDefault();
      setActive(edgeEnabled(options, key === 'End'));
      return;
    }
    if (key === 'Enter' || (key === ' ' && !typed.current.text)) {
      e.preventDefault();
      if (open) choose(active);
      else show();
      return;
    }
    if (key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      const now = Date.now();
      const text = now - typed.current.at > 600 ? key : typed.current.text + key;
      typed.current = { text, at: now };
      const from = open ? active : selectedIndex;
      const match = typeAhead(options, text, from);
      if (match < 0) return;
      if (open) setActive(match);
      else show(match);
    }
  }

  // Clear a finished type-ahead so Space selects again.
  useEffect(() => {
    if (!open) typed.current = { text: '', at: 0 };
  }, [open]);

  const listId = `${id}-list`;
  const optionId = (i: number) => `${id}-opt-${i}`;

  return (
    <div ref={rootRef} className={`select${open ? ' open' : ''}${className ? ` ${className}` : ''}`}>
      <button
        ref={buttonRef}
        type="button"
        className="select-button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listId}
        aria-activedescendant={open && active >= 0 ? optionId(active) : undefined}
        aria-label={ariaLabel}
        title={title}
        disabled={disabled}
        onFocus={onFocus}
        onClick={() => (open ? close() : show())}
        onKeyDown={onKeyDown}
      >
        <span className={`select-value${selected ? '' : ' placeholder'}`}>
          {selected ? `${prefix ?? ''}${display ?? selected.label}` : placeholder}
        </span>
        <Icon name="chevronDown" size={12} className="select-caret" />
      </button>
      {open && place && (
        <ul
          ref={listRef}
          id={listId}
          className="select-list"
          role="listbox"
          aria-label={ariaLabel ?? title}
          style={place}
          onMouseDown={(e) => e.preventDefault()}
        >
          {options.length === 0 && <li className="select-empty">{placeholder}</li>}
          {options.map((option, i) => (
            <li
              key={`${option.value}-${i}`}
              id={optionId(i)}
              data-index={i}
              role="option"
              aria-selected={i === selectedIndex}
              aria-disabled={option.disabled || undefined}
              title={option.hint}
              className={`select-option${i === active ? ' active' : ''}${i === selectedIndex ? ' selected' : ''}`}
              onMouseEnter={() => !option.disabled && setActive(i)}
              onClick={() => choose(i)}
            >
              {option.label}
              {option.detail && <span className="select-detail">{option.detail}</span>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
