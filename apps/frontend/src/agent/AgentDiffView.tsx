import { Fragment, useEffect, useMemo, useRef, useState } from 'react';

import { diffLineClass } from './agentView.js';
import { commentPlace, commentsMessage, findingComments, lineComment, linePlaces, type DiffComment } from './diffComments.js';
import { filterDiffFiles, splitDiff, type DiffFilePart } from './diffView.js';
import { reviewApi } from '../commands/reviewCommands.js';
import { describeError } from '../ui/toasts.js';
import type { WorktreeDiff } from '../api/types.js';

interface Props {
  threadId: string;
  diff: WorktreeDiff;
  /** `/diff <path>`: only this file or folder. */
  path: string | null;
  /** The thread's goal or id, for the bar. */
  label: string;
  /** A run is in progress: Send and Review wait. */
  running: boolean;
  /** "Send": the comments as one user message; false when it was not sent. */
  onSend: (message: string) => boolean;
  onClose: () => void;
}

/** Pending comments per thread, kept while the page is open (closing `/diff` does not drop them). */
const pending = new Map<string, DiffComment[]>();

/** `/diff`: the thread's worktree diff in the center pane. Files on the left, the colored diff on the right, line comments in between. */
export function AgentDiffView({ threadId, diff, path, label, running, onSend, onClose }: Props) {
  const parts = useMemo(() => filterDiffFiles(splitDiff(diff.diff), path), [diff.diff, path]);
  const [active, setActive] = useState(0);
  const sections = useRef<(HTMLElement | null)[]>([]);
  const [comments, setCommentsState] = useState<DiffComment[]>(() => pending.get(threadId) ?? []);
  /** The line being commented on: file path and line index. */
  const [editing, setEditing] = useState<{ file: string; index: number; text: string } | null>(null);
  const [review, setReview] = useState<{ status: 'idle' | 'running' } | { status: 'note'; text: string }>({ status: 'idle' });

  function setComments(update: (list: DiffComment[]) => DiffComment[]) {
    setCommentsState((list) => {
      const next = update(list);
      pending.set(threadId, next);
      return next;
    });
  }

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

  function save(part: DiffFilePart) {
    if (!editing) return;
    const made = lineComment(part, editing.index, editing.text.trim(), `c-${Date.now()}`);
    if (made && made.body) setComments((list) => [...list, made]);
    setEditing(null);
  }

  function runReview() {
    setReview({ status: 'running' });
    reviewApi
      .review(threadId)
      .then((report) => {
        const found = findingComments(splitDiff(diff.diff), report.findings, `r-${Date.now()}`);
        setComments((list) => [...list.filter((c) => c.source !== 'review'), ...found]);
        setReview(found.length ? { status: 'idle' } : { status: 'note', text: 'The review found no problems.' });
      })
      .catch((e) => setReview({ status: 'note', text: describeError(e) }));
  }

  function send() {
    const message = commentsMessage(splitDiff(diff.diff), comments);
    if (message && onSend(message)) setComments(() => []);
  }

  const count = comments.length;
  const reviewing = review.status === 'running';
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
        <span className="row diff-comment-actions">
          <button className="sm" disabled={running || reviewing || parts.length === 0} onClick={runReview} title="The thread's model reviews this diff; its findings become comments">
            {reviewing ? 'Reviewing…' : 'Review'}
          </button>
          <button className="sm ghost" disabled={count === 0} onClick={() => setComments(() => [])}>
            Discard all
          </button>
          <button className="sm primary" disabled={running || count === 0} onClick={send} title={running ? 'A run is in progress' : 'Send all comments to the thread as one message'}>
            Send {count} comment{count === 1 ? '' : 's'}
          </button>
        </span>
      </div>
      {review.status === 'note' && <p className="muted diff-review-note" role="status">{review.text}</p>}
      {parts.length === 0 ? (
        <div className="agent-center-body">
          <p className="muted">{path ? `\`${path}\` has no changes in this thread's worktree.` : 'No changes yet.'}</p>
        </div>
      ) : (
        <div className="agent-diff-view">
          <nav className="agent-diff-files" aria-label="Changed files">
            {parts.map((p, i) => {
              const n = comments.filter((c) => c.file === p.path).length;
              return (
                <button key={p.path} className={`agent-diff-file${i === active ? ' on' : ''}`} aria-current={i === active} title={p.path} onClick={() => jump(i)}>
                  <span className="diff-add">+{p.added}</span> <span className="diff-del">-{p.removed}</span> <span className="mono">{p.path}</span>
                  {n > 0 && <span className="chip diff-comment-count">{n}</span>}
                </button>
              );
            })}
          </nav>
          <div className="agent-diff-text" role="region" aria-label="Diff">
            {parts.map((p, i) => (
              <div
                key={p.path}
                className="diff-file-body"
                ref={(el) => {
                  sections.current[i] = el;
                }}
                data-file={p.path}
              >
                {comments
                  .filter((c) => c.file === p.path && c.index < 0)
                  .map((c) => (
                    <CommentBox key={c.id} comment={c} onDiscard={() => setComments((list) => list.filter((x) => x.id !== c.id))} />
                  ))}
                <FileLines
                  part={p}
                  comments={comments}
                  editing={editing?.file === p.path ? editing : null}
                  onStart={(index) => setEditing({ file: p.path, index, text: '' })}
                  onEdit={(text) => setEditing((e) => (e ? { ...e, text } : e))}
                  onSave={() => save(p)}
                  onCancel={() => setEditing(null)}
                  onDiscard={(id) => setComments((list) => list.filter((x) => x.id !== id))}
                />
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

interface FileLinesProps {
  part: DiffFilePart;
  comments: DiffComment[];
  editing: { index: number; text: string } | null;
  onStart: (index: number) => void;
  onEdit: (text: string) => void;
  onSave: () => void;
  onCancel: () => void;
  onDiscard: (id: string) => void;
}

/** One file's diff lines; a line in a hunk has a gutter button that opens a comment box under it. */
function FileLines({ part, comments, editing, onStart, onEdit, onSave, onCancel, onDiscard }: FileLinesProps) {
  const places = useMemo(() => linePlaces(part), [part]);
  return (
    <>
      {part.lines.map((line, j) => {
        const place = places[j];
        const num = place.newLine ?? place.oldLine;
        const here = comments.filter((c) => c.file === part.path && c.index === j);
        return (
          <Fragment key={j}>
            <div className={`diff-row diff-${diffLineClass(line) || 'ctx'}`}>
              {num !== null ? (
                <button className="diff-gutter" title={`Comment on line ${num}`} aria-label={`Comment on ${part.path} line ${num}${place.newLine === null ? ' (removed)' : ''}`} onClick={() => onStart(j)}>
                  {num}
                </button>
              ) : (
                <span className="diff-gutter" />
              )}
              <span className="diff-code">{line}</span>
            </div>
            {here.map((c) => (
              <CommentBox key={c.id} comment={c} onDiscard={() => onDiscard(c.id)} />
            ))}
            {editing?.index === j && (
              <div className="diff-comment editing">
                <textarea
                  autoFocus
                  rows={3}
                  value={editing.text}
                  placeholder="Comment for the agent (Ctrl+Enter adds it; Esc cancels)"
                  aria-label="Line comment"
                  onChange={(e) => onEdit(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Escape') {
                      e.preventDefault();
                      onCancel();
                    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
                      e.preventDefault();
                      onSave();
                    }
                  }}
                />
                <div className="row">
                  <button className="sm primary" disabled={!editing.text.trim()} onClick={onSave}>
                    Add comment
                  </button>
                  <button className="sm ghost" onClick={onCancel}>
                    Cancel
                  </button>
                </div>
              </div>
            )}
          </Fragment>
        );
      })}
    </>
  );
}

function CommentBox({ comment, onDiscard }: { comment: DiffComment; onDiscard: () => void }) {
  return (
    <div className={`diff-comment ${comment.source}`} data-comment-source={comment.source}>
      <div className="row diff-comment-head">
        {comment.source === 'review' ? <span className={`chip review-severity ${comment.severity ?? 'medium'}`}>review · {comment.severity ?? 'medium'}</span> : <span className="chip">comment</span>}
        <span className="mono muted">{commentPlace(comment)}</span>
        <button className="sm ghost" onClick={onDiscard} title="Discard this comment">
          Discard
        </button>
      </div>
      <div className="diff-comment-body">{comment.body}</div>
    </div>
  );
}
