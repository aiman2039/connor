import { useEffect, useRef, useState, type KeyboardEvent } from 'react';

import { commandUsage, moveSelection, paletteMatches } from './commands.js';
import type { CommandSpec } from '../api/types.js';

interface ListProps {
  commands: CommandSpec[];
  active: number;
  onPick: (spec: CommandSpec) => void;
  onHover: (index: number) => void;
  id: string;
  label: string;
}

/** The command list of the `/` popup and the ⌘K palette: usage, summary, active row. */
export function CommandList({ commands, active, onPick, onHover, id, label }: ListProps) {
  const ref = useRef<HTMLUListElement>(null);
  useEffect(() => {
    ref.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [active]);
  return (
    <ul ref={ref} id={id} className="command-list" role="listbox" aria-label={label} onMouseDown={(e) => e.preventDefault()}>
      {commands.length === 0 && <li className="command-empty">No matching command</li>}
      {commands.map((c, i) => (
        <li
          key={c.name}
          id={`${id}-${c.name}`}
          data-index={i}
          role="option"
          aria-selected={i === active}
          className={`command-item${i === active ? ' active' : ''}`}
          onMouseEnter={() => onHover(i)}
          onClick={() => onPick(c)}
        >
          <span className="command-usage mono">{commandUsage(c)}</span>
          <span className="command-summary">{c.summary}</span>
        </li>
      ))}
    </ul>
  );
}

interface PaletteProps {
  commands: CommandSpec[];
  onRun: (spec: CommandSpec) => void;
  onClose: () => void;
}

/** ⌘K / Ctrl+K: every web command, filtered by typing. Enter runs, Esc closes. */
export function CommandPalette({ commands, onRun, onClose }: PaletteProps) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const matches = paletteMatches(commands, query);

  function onKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setActive((i) => moveSelection(i, e.key === 'ArrowDown' ? 1 : -1, matches.length));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const spec = matches[Math.min(active, matches.length - 1)];
      if (spec) onRun(spec);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    }
  }

  return (
    <div className="palette-bg" onMouseDown={onClose}>
      <div className="palette" role="dialog" aria-label="Command palette" onMouseDown={(e) => e.stopPropagation()}>
        <input
          autoFocus
          value={query}
          placeholder="Type a command…"
          aria-label="Command"
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-list"
          aria-activedescendant={matches[active] ? `palette-list-${matches[active].name}` : undefined}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
        <CommandList id="palette-list" label="Commands" commands={matches} active={active} onPick={onRun} onHover={setActive} />
        <div className="palette-foot muted">↑↓ select · Enter run · Esc close · type / in the agent composer for the same list</div>
      </div>
    </div>
  );
}
