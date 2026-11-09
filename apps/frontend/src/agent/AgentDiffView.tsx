import { useEffect, useMemo, useRef, useState } from 'react';

import { diffLineClass } from './agentView.js';
import { filterDiffFiles, splitDiff } from './diffView.js';
import type { WorktreeDiff } from '../api/types.js';

interface Props {
  diff: WorktreeDiff;
  /** `/diff <path>`: only this file or folder. */
  path: string | null;
  /** The thread's goal or id, for the bar. */
  label: string;
  onClose: () => void;
}

/** `/diff`: the thread's worktree diff in the center pane. Files on the left, the colored diff on the right. */
export function AgentDiffView({ diff, path, label, onClose }: Props) {
  const parts = useMemo(() => filterDiffFiles(splitDiff(diff.diff), path), [diff.diff, path]);
  const [active, setActive] = useState(0);
  const sections = useRef<(HTMLElement | null)[]>([]);

  // Escape goes back to the chart, unless the user is typing.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      const el = e.target as HTMLElement | null;
      if (el && (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT')) return;
      onClose();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onClose]);

  function jump(i: number) {
    setActive(i);
    sections.current[i]?.scrollIntoView({ block: 'start' });
  }

  return (
    <div className="agent-center">
      <div className="agent-center-bar">
        <button className="icon ghost" title="Back to the chart (Esc)" aria-label="Close diff view" onClick={onClose}>
          ✕
        </button>
        <strong>Diff</strong>
        <span className="chip mono">{diff.branch}</span>
        <span className="muted">
          vs {diff.base.slice(0, 10)} · {parts.length} file(s){path ? ` in ${path}` : ''}
          {diff.truncated ? ' · diff truncated' : ''}
        </span>
        <span className="muted agent-center-thread">{label}</span>
      </div>
      {parts.length === 0 ? (
        <div className="agent-center-body">
          <p className="muted">{path ? `\`${path}\` has no changes in this thread's worktree.` : 'No changes yet.'}</p>
        </div>
      ) : (
        <div className="agent-diff-view">
          <nav className="agent-diff-files" aria-label="Changed files">
            {parts.map((p, i) => (
              <button key={p.path} className={`agent-diff-file${i === active ? ' on' : ''}`} aria-current={i === active} title={p.path} onClick={() => jump(i)}>
                <span className="diff-add">+{p.added}</span> <span className="diff-del">-{p.removed}</span> <span className="mono">{p.path}</span>
              </button>
            ))}
          </nav>
          <div className="agent-diff-text" role="region" aria-label="Diff">
            {parts.map((p, i) => (
              <pre
                key={p.path}
                ref={(el) => {
                  sections.current[i] = el;
                }}
                data-file={p.path}
              >
                {p.lines.map((line, j) => (
                  <span key={j} className={`diff-${diffLineClass(line) || 'ctx'}`}>
                    {line}
                    {'\n'}
                  </span>
                ))}
              </pre>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
