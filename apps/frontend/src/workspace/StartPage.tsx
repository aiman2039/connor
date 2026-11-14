import { ArrowRight, Folder, Play } from 'lucide-react';
import { useState, type CSSProperties } from 'react';

import { threadTitle } from '../agent/agentView.js';
import type { AgentThreadHeader } from '../api/types.js';
import { hueOf } from '../ui/hue.js';
import { Select } from '../ui/Select.js';
import { taskGroup, taskLine } from './taskGroups.js';

/** One part of the project the user can start in: a component with its purpose. */
export interface StartArea {
  folder: string;
  title: string;
  purpose: string;
}

/** Everyday requests that fill the box (the user finishes the sentence). */
export const START_EXAMPLES: readonly string[] = [
  'Fix a bug: ',
  'Explain how this project works',
  'Add a small feature: ',
  'Find and fix the failing tests',
  'Tidy up the code and keep it working',
];

const GROUP_WORD = { needs: 'Needs you', working: 'Working', done: 'Done', other: '' } as const;

interface Props {
  /** `repo / branch`, from the health reply. */
  repo: string;
  areas: StartArea[];
  hues: ReadonlyMap<string, string>;
  /** The newest tasks, newest first. */
  recent: AgentThreadHeader[];
  /** Starts a task in `scope` with `text` as its first message. */
  onStart: (text: string, scope: string) => void;
  onOpenTask: (id: string) => void;
  onOpenMap: () => void;
}

/** Simple mode's Home: one question, a box to answer it, the parts of the project to start
 *  in, and the latest tasks. */
export function StartPage({ repo, areas, hues, recent, onStart, onOpenTask, onOpenMap }: Props) {
  const [text, setText] = useState('');
  const [scope, setScope] = useState('.');
  const name = repo.split(' / ')[0] || 'this project';
  const start = () => {
    if (!text.trim()) return;
    onStart(text.trim(), scope);
    setText('');
  };
  return (
    <div className="start-page">
      <div className="start-inner">
        <h1>
          What would you like to change in <span className="start-repo">{name}</span>?
        </h1>
        <div className="start-box">
          <textarea
            id="start-text"
            value={text}
            rows={3}
            placeholder="Describe it in your own words…"
            aria-label="What would you like to change?"
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
                e.preventDefault();
                start();
              }
            }}
          />
          <div className="start-box-row">
            <Select
              className="start-where"
              value={scope}
              aria-label="Where to work"
              prefix="In: "
              options={[{ value: '.', label: 'the whole project' }, ...areas.map((a) => ({ value: a.folder, label: a.title, detail: a.purpose }))]}
              onChange={setScope}
            />
            <button type="button" className="primary start-go" disabled={!text.trim()} onClick={start} title="Start the task (⌘Enter)">
              <Play size={13} aria-hidden="true" />
              Start
            </button>
          </div>
        </div>
        <div className="start-examples" aria-label="Examples">
          {START_EXAMPLES.map((ex) => (
            <button
              key={ex}
              type="button"
              className="chip start-example"
              onClick={() => {
                setText(ex);
                document.getElementById('start-text')?.focus();
              }}
            >
              {ex.replace(/: $/, '…')}
            </button>
          ))}
        </div>

        {areas.length > 0 && (
          <section className="start-section" aria-label="Parts of the project">
            <div className="start-section-head">
              <h2>Or start in one part of the project</h2>
              <button type="button" className="linkish" onClick={onOpenMap}>
                See the map <ArrowRight size={12} aria-hidden="true" />
              </button>
            </div>
            <div className="start-areas">
              {areas.map((a) => (
                <button
                  key={a.folder}
                  type="button"
                  className={`start-area${scope === a.folder ? ' on' : ''}`}
                  style={{ '--hue': hueOf(a.folder, hues) ?? 'var(--muted)' } as CSSProperties}
                  aria-pressed={scope === a.folder}
                  onClick={() => {
                    setScope(scope === a.folder ? '.' : a.folder);
                    document.getElementById('start-text')?.focus();
                  }}
                >
                  <span className="start-area-tile" aria-hidden="true">
                    <Folder size={15} />
                  </span>
                  <b>{a.title}</b>
                  <small>{a.purpose || a.folder}</small>
                </button>
              ))}
            </div>
          </section>
        )}

        {recent.length > 0 && (
          <section className="start-section" aria-label="Latest tasks">
            <div className="start-section-head">
              <h2>Latest tasks</h2>
            </div>
            <div className="start-recent">
              {recent.map((t) => {
                const g = taskGroup(t);
                return (
                  <button key={t.id} type="button" className="start-task" onClick={() => onOpenTask(t.id)}>
                    <span className="start-task-text">
                      <b>{threadTitle(t)}</b>
                      <small>{taskLine(t) ?? ''}</small>
                    </span>
                    {GROUP_WORD[g] && <span className={`start-task-state state-${g}`}>{GROUP_WORD[g]}</span>}
                  </button>
                );
              })}
            </div>
          </section>
        )}
      </div>
    </div>
  );
}

/** The areas of the start page: the components on the map, by name. */
export function startAreas(nodes: readonly { folder: string; title: string; oneLiner?: string | null; kind?: string | null }[]): StartArea[] {
  return nodes
    .filter((n) => n.folder !== '.' && (n.kind ?? 'folder') === 'folder')
    .map((n) => ({ folder: n.folder, title: n.title, purpose: n.oneLiner ?? '' }))
    .sort((a, b) => a.title.localeCompare(b.title));
}
