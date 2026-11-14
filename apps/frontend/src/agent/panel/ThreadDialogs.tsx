import { useState, type ReactNode } from 'react';

import { modelKey, parseModelKey } from '../../api/agentModels.js';
import { ModelPicker } from '../../providers/ModelPicker.js';
import type { AgentModels, AgentThreadHeader, AgentThreadView } from '../../api/types.js';
import { visibleThreads } from '../../commands/accountCommands.js';
import { Select } from '../../ui/Select.js';
import { threadLabel, threadTree } from '../agentView.js';
import { finishedReplies, firstLine } from '../mentions.js';
import { ScopePreview } from './ScopePreview.js';
import { useUiMode } from '../../ui/uiMode.js';
import { word } from '../../ui/words.js';
import { dialogModelLabel, keyOf, type ForkDraft, type NewDraft, type SelectionDraft } from './panelLogic.js';

interface Props {
  thread: AgentThreadView | null;
  threads: AgentThreadHeader[];
  busy: string;
  models: AgentModels | null;
  threadModel: { provider: string; model: string } | null;
  showArchived: boolean;
  mainId: string | null;
  labelContext: { nowMs: number; scope: string | null; mainId: string | null };
  rewindOpen: boolean;
  setRewindOpen: (open: boolean) => void;
  forkDraft: ForkDraft | null;
  setForkDraft: (draft: ForkDraft | null) => void;
  selectionDraft: SelectionDraft | null;
  setSelectionDraft: (draft: SelectionDraft | null) => void;
  newDraft: NewDraft | null;
  setNewDraft: (draft: NewDraft | null) => void;
  fork: (draft: ForkDraft) => Promise<void>;
  startThread: (scope: string, goal: string, context?: string, model?: string, orchestrate?: boolean) => Promise<void>;
  continueWith: (id: string, context: string) => Promise<void>;
}

/** The panel's dialogs: rewind to a reply, fork, agent with the chart selection, new thread. */
export function ThreadDialogs(p: Props) {
  const { mode } = useUiMode();
  const { thread, threads, busy, models, threadModel, showArchived, mainId, labelContext, rewindOpen, setRewindOpen, forkDraft, setForkDraft, selectionDraft, setSelectionDraft, newDraft, setNewDraft } = p;
  const { fork, startThread, continueWith } = p;
  return (
    <>
      {rewindOpen && thread && (
        <div className="agent-dialog-bg" onClick={() => setRewindOpen(false)}>
          <div
            className="agent-dialog"
            role="dialog"
            aria-label="Rewind"
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === 'Escape') setRewindOpen(false);
            }}
          >
            <h3>{mode === 'simple' ? word('rewind', mode) : 'Rewind to an earlier reply'}</h3>
            <p className="muted">The pick continues in a new thread with the history up to that reply. This thread stays as it is.</p>
            <div className="rewind-list" role="list" aria-label="Finished replies">
              {finishedReplies(thread.transcript)
                .reverse()
                .map((r, i) => (
                  <button
                    key={r.keep}
                    role="listitem"
                    className="command-item rewind-item"
                    autoFocus={i === 0}
                    disabled={!!busy}
                    onClick={() => {
                      setRewindOpen(false);
                      void fork({ keep: r.keep, goal: '', scope: thread.scope, mode: 'full', model: keyOf(threadModel) });
                    }}
                  >
                    <span className="command-usage mono">{i + 1}.</span>
                    <span className="command-summary">{firstLine(r.text)}</span>
                  </button>
                ))}
            </div>
            <div className="row">
              <button onClick={() => setRewindOpen(false)}>Cancel</button>
            </div>
          </div>
        </div>
      )}

      {forkDraft && thread && (
        <div className="agent-dialog-bg" onClick={() => setForkDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Fork thread" onClick={(e) => e.stopPropagation()}>
            <h3>{forkDraft.keep === undefined ? 'Fork this thread' : 'Fork from this reply'}</h3>
            <TaskModelTabs
              model={forkDraft.model}
              models={models}
              onPick={(model) => setForkDraft({ ...forkDraft, model })}
              task={
                <>
                  <label className="field">
                    <span>Goal</span>
                    <input value={forkDraft.goal} placeholder={thread.goal || 'Same goal'} onChange={(e) => setForkDraft({ ...forkDraft, goal: e.target.value })} />
                  </label>
                  <label className="field">
                    <span>Scope</span>
                    <input value={forkDraft.scope} onChange={(e) => setForkDraft({ ...forkDraft, scope: e.target.value })} />
                  </label>
                  <div className="field" role="radiogroup" aria-label="Start from">
                    <span>Start from</span>
                    <div className="choice-row">
                      {(
                        [
                          ['full', 'Full history', 'Every message up to this point. Exact, costs more per turn.'],
                          ['summary', 'Summary', 'A summary you can edit. Cheaper; uses the model once.'],
                        ] as const
                      ).map(([mode, label, hint]) => (
                        <button
                          key={mode}
                          role="radio"
                          aria-checked={forkDraft.mode === mode}
                          className={`choice${forkDraft.mode === mode ? ' on' : ''}`}
                          onClick={() => setForkDraft({ ...forkDraft, mode })}
                        >
                          <strong>{label}</strong>
                          <small>{hint}</small>
                        </button>
                      ))}
                    </div>
                  </div>
                </>
              }
            />
            <div className="row">
              <button onClick={() => setForkDraft(null)}>Cancel</button>
              <button className="primary" disabled={!!busy} onClick={() => void fork(forkDraft)}>
                {busy || 'Fork'}
              </button>
            </div>
          </div>
        </div>
      )}

      {selectionDraft && (
        <div className="agent-dialog-bg" onClick={() => setSelectionDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="Agent with this selection" onClick={(e) => e.stopPropagation()}>
            <h3>Agent with this selection</h3>
            <label className="field">
              <span>Context sent with the first message (edit before Start)</span>
              <textarea
                className="agent-selection"
                aria-label="Selection context"
                rows={16}
                value={selectionDraft.context}
                onChange={(e) => setSelectionDraft({ ...selectionDraft, context: e.target.value })}
              />
            </label>
            <div className="field" role="radiogroup" aria-label="Where">
              <span>Where</span>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'new'}
                className={`choice${selectionDraft.where === 'new' ? ' on' : ''}`}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'new' })}
              >
                <strong>New thread</strong>
                <small>Scope {selectionDraft.scope}. The selection goes with your first message.</small>
              </button>
              <button
                role="radio"
                aria-checked={selectionDraft.where === 'continue'}
                className={`choice${selectionDraft.where === 'continue' ? ' on' : ''}`}
                disabled={threads.length === 0}
                onClick={() => setSelectionDraft({ ...selectionDraft, where: 'continue' })}
              >
                <strong>Continue a thread</strong>
                <small>Adds the selection to that thread's next message.</small>
              </button>
            </div>
            {selectionDraft.where === 'new' && <ScopePreview scope={selectionDraft.scope} />}
            {selectionDraft.where === 'new' && <ModelLine value={selectionDraft.model} models={models} onPick={(model) => setSelectionDraft({ ...selectionDraft, model })} />}
            {selectionDraft.where === 'continue' && (
              <div className="field">
                <span>Thread</span>
                <Select
                  value={selectionDraft.target}
                  aria-label="Thread to continue"
                  placeholder="Pick a thread…"
                  options={threadTree(visibleThreads(threads, showArchived, thread?.id ?? null), mainId).map(({ thread: t, depth }) => {
                    const row = threadLabel(t, labelContext);
                    return { value: t.id, label: `${'\u2003'.repeat(depth)}${row.label}`, detail: row.detail, hint: `${t.id} · ${t.model}` };
                  })}
                  onChange={(target) => setSelectionDraft({ ...selectionDraft, target })}
                />
              </div>
            )}
            <div className="row">
              <button onClick={() => setSelectionDraft(null)}>Cancel</button>
              <button
                className="primary"
                disabled={!!busy || (selectionDraft.where === 'continue' && !selectionDraft.target)}
                onClick={() => {
                  const d = selectionDraft;
                  setSelectionDraft(null);
                  if (d.where === 'new') void startThread(d.scope, d.goal, d.context, d.model);
                  else void continueWith(d.target, d.context);
                }}
              >
                Start
              </button>
            </div>
          </div>
        </div>
      )}

      {newDraft && (
        <div className="agent-dialog-bg" onClick={() => setNewDraft(null)}>
          <div className="agent-dialog" role="dialog" aria-label="New thread" onClick={(e) => e.stopPropagation()}>
            <h3>{newDraft.title ?? word('newThread', mode)}</h3>
            <TaskModelTabs
              model={newDraft.model}
              models={models}
              onPick={(model) => setNewDraft({ ...newDraft, model })}
              task={
                <>
                  <label className="field">
                    <span>Goal</span>
                    <input value={newDraft.goal} placeholder="Optional; re-sent every turn" onChange={(e) => setNewDraft({ ...newDraft, goal: e.target.value })} />
                  </label>
                  <label className="field">
                    <span>Scope</span>
                    <input value={newDraft.scope} onChange={(e) => setNewDraft({ ...newDraft, scope: e.target.value })} />
                  </label>
                  <ScopePreview scope={newDraft.scope} />
                  <div className="field">
                    <span>Lead thread</span>
                    <button
                      role="switch"
                      aria-checked={!!newDraft.orchestrate}
                      className={`choice${newDraft.orchestrate ? ' on' : ''}`}
                      onClick={() => setNewDraft({ ...newDraft, orchestrate: !newDraft.orchestrate })}
                    >
                      <strong>{newDraft.orchestrate ? 'On: this thread may start threads' : 'Off'}</strong>
                      <small>A lead starts threads on components (each in its own worktree) and follows them. Their approvals come to you, not to the lead. Set only now.</small>
                    </button>
                  </div>
                </>
              }
            />
            <div className="row">
              <button onClick={() => setNewDraft(null)}>Cancel</button>
              <button
                className="primary"
                disabled={!!busy}
                onClick={() => {
                  const d = newDraft;
                  setNewDraft(null);
                  void startThread(d.scope.trim() || '.', d.goal, undefined, d.model, d.orchestrate);
                }}
              >
                Start
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

/** A dialog's model: the same picker as the Providers page (provider first, then a
 * model); the pick only sets the draft. `value` is a `provider|model` key. */
function DialogModel({ value, models, onPick }: { value: string; models: AgentModels | null; onPick: (key: string) => void }) {
  return (
    <div className="dialog-model">
      <ModelPicker current={parseModelKey(value) ?? { provider: '', model: '' }} models={models} locked={false} pickCli onPick={(choice) => onPick(modelKey(choice))} />
    </div>
  );
}

/** A dialog's two tabs: Task (what the thread does, opens first) and Model (the full
 * picker). The Task tab shows the picked model in one line, so Start needs no visit to Model. */
function TaskModelTabs({ task, model, models, onPick }: { task: ReactNode; model: string; models: AgentModels | null; onPick: (key: string) => void }) {
  const [tab, setTab] = useState<'task' | 'model'>('task');
  return (
    <>
      <div className="dialog-tabs" role="tablist" aria-label="Dialog sections">
        {(
          [
            ['task', 'Task'],
            ['model', 'Model'],
          ] as const
        ).map(([id, label]) => (
          <button key={id} type="button" role="tab" aria-selected={tab === id} className={tab === id ? 'on' : ''} onClick={() => setTab(id)}>
            {label}
          </button>
        ))}
      </div>
      <div className="dialog-tab-body" role="tabpanel">
        {tab === 'task' ? (
          <>
            {task}
            <div className="field">
              <span>Model</span>
              <div className="dialog-model-line">
                <span className="mono">{dialogModelLabel(model, models)}</span>
                <button type="button" className="sm ghost" onClick={() => setTab('model')}>
                  Change
                </button>
              </div>
            </div>
          </>
        ) : (
          <DialogModel value={model} models={models} onPick={onPick} />
        )}
      </div>
    </>
  );
}

/** The picked model in one line; Change opens the full picker in place. */
function ModelLine({ value, models, onPick }: { value: string; models: AgentModels | null; onPick: (key: string) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="field">
      <span>Model</span>
      {open ? (
        <DialogModel value={value} models={models} onPick={onPick} />
      ) : (
        <div className="dialog-model-line">
          <span className="mono">{dialogModelLabel(value, models)}</span>
          <button type="button" className="sm ghost" onClick={() => setOpen(true)}>
            Change
          </button>
        </div>
      )}
    </div>
  );
}
