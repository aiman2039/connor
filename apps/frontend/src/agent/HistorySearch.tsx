import { useEffect, useRef, useState, type KeyboardEvent } from 'react';

import { moveSelection } from '../commands/commands.js';
import { searchHistory, type HistoryEntry } from './composerInput.js';

interface Props {
  history: HistoryEntry[];
  /** Puts the picked entry in the composer. */
  onPick: (text: string) => void;
  onClose: () => void;
}

/** Rows the popup lists at most. */
const ROWS = 50;

/** Ctrl+R in the composer: search the input history. ↑↓ / Ctrl+R select, Enter uses, Esc closes. */
export function HistorySearch({ history, onPick, onClose }: Props) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const matches = searchHistory(history, query).slice(0, ROWS);
  const listRef = useRef<HTMLUListElement>(null);
  useEffect(() => {
    listRef.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  function onKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    const older = e.key === 'r' && e.ctrlKey;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || older) {
      e.preventDefault();
      setActive((i) => moveSelection(i, e.key === 'ArrowUp' ? -1 : 1, matches.length));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const text = matches[Math.min(active, matches.length - 1)];
      if (text !== undefined) onPick(text);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      onClose();
    }
  }

  return (
    <div className="command-popup history-search" role="dialog" aria-label="Search history">
      <input
        autoFocus
        value={query}
        placeholder="Search sent messages…"
        aria-label="Search history"
        role="combobox"
        aria-expanded="true"
        aria-controls="history-matches"
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
        }}
        onKeyDown={onKeyDown}
        onBlur={onClose}
      />
      <ul ref={listRef} id="history-matches" className="command-list" role="listbox" aria-label="History" onMouseDown={(e) => e.preventDefault()}>
        {matches.length === 0 && <li className="command-empty">{history.length ? 'No match' : 'Nothing sent yet'}</li>}
        {matches.map((text, i) => (
          <li
            key={text}
            data-index={i}
            role="option"
            aria-selected={i === active}
            className={`command-item history-item${i === active ? ' active' : ''}`}
            onMouseEnter={() => setActive(i)}
            onClick={() => onPick(text)}
          >
            <span className="history-text">{text}</span>
          </li>
        ))}
      </ul>
      <div className="history-foot muted">↑↓ / Ctrl+R select · Enter use · Esc close</div>
    </div>
  );
}
