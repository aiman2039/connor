import { Search, X } from 'lucide-react';
import { useEffect, useState } from 'react';

import { threadTitle } from '../agent/agentView.js';
import { api } from '../api/api.js';
import type { ThreadSearchReply } from '../api/generated.js';
import { displayScope } from '../chart/chartView.js';
import { describeError } from '../ui/toasts.js';
import { highlightParts, matchKindLabel, searchTerms } from './threadSearchText.js';

/** Wait this long after the last keystroke before asking the server. */
const SEARCH_DEBOUNCE_MS = 250;

/** The Threads tab's search field. */
export function ThreadSearchField({ query, onQuery }: { query: string; onQuery: (q: string) => void }) {
  return (
    <label className="thread-search">
      <Search size={13} aria-hidden="true" />
      <input value={query} placeholder="Search threads…" aria-label="Search threads" onChange={(e) => onQuery(e.target.value)} onKeyDown={(e) => e.key === 'Escape' && onQuery('')} />
      {query && (
        <button type="button" className="icon ghost" aria-label="Clear the search" title="Clear the search" onClick={() => onQuery('')}>
          <X size={13} />
        </button>
      )}
    </label>
  );
}

/** Threads whose transcript (or title or goal) holds every term: each with its first
 *  matching lines; a click opens the thread at that line. */
export function ThreadSearchResults({ query, onOpen }: { query: string; onOpen: (id: string, index: number | null) => void }) {
  const [reply, setReply] = useState<ThreadSearchReply | null>(null);
  const [error, setError] = useState('');
  const [loading, setLoading] = useState(false);
  useEffect(() => {
    let live = true;
    setLoading(true);
    const timer = window.setTimeout(() => {
      api
        .searchThreads(query)
        .then((r) => {
          if (!live) return;
          setReply(r);
          setError('');
        })
        .catch((e) => live && setError(describeError(e)))
        .finally(() => live && setLoading(false));
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [query]);

  const terms = searchTerms(query);
  if (error) return <p className="empty">{error}</p>;
  if (!reply) return <p className="empty">Searching…</p>;
  const hits = reply.hits;
  return (
    <div className={`thread-results${loading ? ' loading' : ''}`} aria-label="Thread search results">
      <p className="thread-results-count">
        {hits.length === 0 ? `No thread mentions “${query.trim()}”.` : `${hits.length}${reply.truncated ? '+' : ''} thread${hits.length === 1 ? '' : 's'}`}
      </p>
      {hits.map((hit) => (
        <div key={hit.id} className="thread-hit">
          <button className="thread-hit-head" title={hit.id} onClick={() => onOpen(hit.id, hit.matches[0]?.index ?? null)}>
            <span className="thread-title">
              <Marked text={threadTitle({ id: hit.id, title: hit.title, goal: hit.goal, preview: hit.preview })} terms={terms} />
            </span>
            <span className="thread-meta">
              {displayScope(hit.scope ?? '.')} · {hit.total} match{hit.total === 1 ? '' : 'es'}
              {hit.archived && ' · archived'}
            </span>
          </button>
          {hit.matches.map((m) => (
            <button key={m.index} className="thread-snippet" onClick={() => onOpen(hit.id, m.index)}>
              <span className={`thread-snippet-who kind-${m.kind}`}>{matchKindLabel(m.kind)}</span>
              <span className="thread-snippet-text">
                <Marked text={m.snippet} terms={terms} />
              </span>
            </button>
          ))}
        </div>
      ))}
    </div>
  );
}

function Marked({ text, terms }: { text: string; terms: readonly string[] }) {
  return (
    <>
      {highlightParts(text, terms).map((part, i) => (part.hit ? <mark key={i}>{part.text}</mark> : <span key={i}>{part.text}</span>))}
    </>
  );
}
