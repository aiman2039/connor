import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import type { ReactFlowInstance } from '@xyflow/react';

import { api } from '../api/api.js';
import { flatResults, searchResults, type SearchResult } from './searchRank.js';
import { moveSelection } from '../commands/commands.js';
import { Icon } from '../ui/Icon.js';
import type { FlowNode, RepoSearch } from '../api/types.js';

/** Wait after the last key before asking the backend. */
const DEBOUNCE_MS = 120;

interface Props {
  /** Nodes on the canvas now. */
  levelNodes: readonly FlowNode[];
  /** Every component (Components mode); empty in other modes. */
  components: readonly FlowNode[];
  /** False while the editor or another center view covers the chart: no shortcuts. */
  enabled: boolean;
  /** The live query, for dimming the level; '' when closed or after a pick. */
  onQuery: (query: string) => void;
  onPick: (result: SearchResult) => void;
}

/** True when keys go to a text field or the code editor, not the chart. */
function typingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName) || Boolean(target.closest('.cm-editor'));
}

/**
 * Chart search: a toolbar button and a panel with grouped results (this level,
 * components, folders, files, symbols). ⌘F / Ctrl+F or `/` opens it; ↑↓ Enter pick; Esc closes.
 */
export function ChartSearch({ levelNodes, components, enabled, onQuery, onPick }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const [remote, setRemote] = useState<RepoSearch | null>(null);
  const [failed, setFailed] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const seq = useRef(0);

  const close = () => {
    setOpen(false);
    onQuery('');
  };

  // ⌘F / Ctrl+F (outside text fields and the editor) and `/` on the chart open the search.
  useEffect(() => {
    if (!enabled) return;
    const key = (e: globalThis.KeyboardEvent) => {
      const find = (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'f';
      const slash = e.key === '/' && !e.metaKey && !e.ctrlKey && !e.altKey;
      if (find && e.target === inputRef.current) {
        e.preventDefault();
        inputRef.current?.select();
        return;
      }
      if ((!find && !slash) || typingTarget(e.target)) return;
      e.preventDefault();
      // Focusing the input (autoFocus) selects the last query.
      setOpen(true);
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [enabled]);

  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!ref.current?.contains(e.target as Node)) close();
    };
    window.addEventListener('mousedown', outside);
    return () => window.removeEventListener('mousedown', outside);
  });

  useEffect(() => {
    if (open) onQuery(query);
  }, [open, query, onQuery]);

  // Folders, files and symbols from the backend, debounced; late answers are dropped.
  useEffect(() => {
    const q = query.trim();
    const id = ++seq.current;
    if (!open || !q) {
      setRemote(null);
      return;
    }
    const timer = window.setTimeout(() => {
      api
        .search(q)
        .then((r) => {
          if (seq.current !== id) return;
          setRemote(r);
          setFailed(false);
        })
        .catch(() => {
          if (seq.current === id) setFailed(true);
        });
    }, DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [open, query]);

  const groups = useMemo(
    () => searchResults({ query, levelNodes, components, remote }),
    [query, levelNodes, components, remote],
  );
  const flat = useMemo(() => flatResults(groups), [groups]);
  const current = Math.min(active, Math.max(0, flat.length - 1));

  useEffect(() => {
    listRef.current?.querySelector(`[data-index="${current}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [current]);

  const pick = (r: SearchResult) => {
    setOpen(false);
    onQuery('');
    onPick(r);
  };

  function onKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setActive(moveSelection(current, e.key === 'ArrowDown' ? 1 : -1, flat.length));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      const r = flat[current];
      if (r) pick(r);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  }

  const loading = Boolean(query.trim()) && remote === null && !failed;
  let index = -1;
  return (
    <div ref={ref} className="popover chart-search">
      <button
        type="button"
        className={`popover-button${open ? ' open' : ''}`}
        title="Search components, folders, files and symbols (⌘F or /)"
        aria-label="Search the chart"
        aria-expanded={open}
        onClick={() => {
          if (open) close();
          else setOpen(true);
        }}
      >
        <Icon name="search" />
        <span className="wide-only chart-search-label-text">Search</span>
        <kbd className="wide-only">⌘F</kbd>
      </button>
      {open && (
        <div className="popover-panel chart-search-panel" role="dialog" aria-label="Search the chart">
          <input
            ref={inputRef}
            autoFocus
            onFocus={(e) => e.currentTarget.select()}
            value={query}
            placeholder="Search components, folders, files, symbols…"
            aria-label="Search"
            role="combobox"
            aria-expanded="true"
            aria-controls="chart-search-list"
            aria-activedescendant={flat[current] ? `chart-search-${current}` : undefined}
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            onKeyDown={onKeyDown}
          />
          <ul ref={listRef} id="chart-search-list" className="chart-search-list" role="listbox" aria-label="Results" onMouseDown={(e) => e.preventDefault()}>
            {query.trim() && flat.length === 0 && (
              <li className="command-empty">{loading ? 'Searching…' : 'No match'}</li>
            )}
            {groups.map((g) => (
              <li key={g.kind} role="presentation">
                <div className="chart-search-group">{g.label}</div>
                <ul role="group" aria-label={g.label}>
                  {g.results.map((r) => {
                    index += 1;
                    const i = index;
                    return (
                      <li
                        key={r.key}
                        id={`chart-search-${i}`}
                        data-index={i}
                        role="option"
                        aria-selected={i === current}
                        className={`chart-search-item${i === current ? ' active' : ''}`}
                        onMouseEnter={() => setActive(i)}
                        onClick={() => pick(r)}
                      >
                        <Icon name={r.kind === 'file' || r.kind === 'symbol' ? 'file' : 'folder'} size={12} />
                        <span className="chart-search-label">{r.label}</span>
                        <span className="chart-search-detail mono">{r.detail}</span>
                      </li>
                    );
                  })}
                </ul>
              </li>
            ))}
          </ul>
          <div className="palette-foot muted">
            ↑↓ select · Enter go · Esc close
            {loading && flat.length > 0 ? ' · searching files…' : ''}
            {remote?.symbolsNote ? ' · no symbol index' : ''}
          </div>
        </div>
      )}
    </div>
  );
}

interface RevealInput {
  /** Nodes on the canvas now. */
  nodes: readonly FlowNode[];
  flow: ReactFlowInstance | null;
  /** Bumps after each layout pass (the pass re-fits the whole view). */
  layoutVersion: number;
  /** Selects the node (and shows it in the inspector). */
  onSelect: (id: string) => void;
}

/** How long the found node pulses. */
const HIT_MS = 1800;

/**
 * Selects, centers and briefly highlights a node once it is on the canvas. `reveal`
 * waits for the level to load; the view is centered again after the layout's own fit.
 */
export function useSearchReveal({ nodes, flow, layoutVersion, onSelect }: RevealInput) {
  const [pending, setPending] = useState<{ id?: string; folder?: string } | null>(null);
  const [hit, setHit] = useState<string | null>(null);
  const selectRef = useRef(onSelect);
  selectRef.current = onSelect;

  useEffect(() => {
    if (!pending) return;
    const node = nodes.find((n) => (pending.id ? n.id === pending.id : n.folder === pending.folder));
    if (!node) return;
    setPending(null);
    selectRef.current(node.id);
    setHit(node.id);
  }, [pending, nodes]);

  // A node that never shows up (for example hidden by a role filter) stops waiting.
  useEffect(() => {
    if (!pending) return;
    const timer = window.setTimeout(() => setPending(null), 5000);
    return () => window.clearTimeout(timer);
  }, [pending]);

  useEffect(() => {
    if (!hit || !flow) return;
    const center = window.setTimeout(
      () => void flow.fitView({ nodes: [{ id: hit }], padding: 0.6, maxZoom: 1.15, duration: 300 }),
      380,
    );
    const done = window.setTimeout(() => setHit(null), HIT_MS);
    return () => {
      window.clearTimeout(center);
      window.clearTimeout(done);
    };
  }, [hit, flow, layoutVersion]);

  return { reveal: setPending, hit };
}
