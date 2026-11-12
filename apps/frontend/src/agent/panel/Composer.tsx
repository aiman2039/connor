import { useState } from 'react';

import type { AgentThreadView, CommandSpec, PlanProposal, PromptPreview, QueuedMessage } from '../../api/types.js';
import { contextChip } from '../../api/agentModels.js';
import { CommandList } from '../../commands/CommandMenu.js';
import { completion, moveSelection } from '../../commands/commands.js';
import { todoMark, todoSummary } from '../../commands/modeCommands.js';
import type { AgentCenterTab } from '../AgentCenterView.js';
import { carriesPin, PIN_MIME } from '../../api/pinDrag.js';
import { promptWarning } from '../agentView.js';
import { queuedLine } from '../composerInput.js';
import { HistorySearch } from '../HistorySearch.js';
import { imageCaption, imageFiles, removeImage } from '../imageAttach.js';
import { composerPlaceholder, isCommandLine } from './panelLogic.js';
import { PlanPanel } from './PlanPanel.js';
import type { ComposerState } from './useComposer.js';

interface Props {
  thread: AgentThreadView;
  busy: string;
  running: boolean;
  error: string;
  /** The model chip's text and title; a click opens the agent settings. */
  model: { label: string; title: string };
  onModel: () => void;
  center: AgentCenterTab | null;
  setCenter: (update: (cur: AgentCenterTab | null) => AgentCenterTab | null) => void;
  preview: PromptPreview | null;
  contextBox: { draft: string | null } | null;
  setContextBox: (update: { draft: string | null } | null | ((b: { draft: string | null } | null) => { draft: string | null } | null)) => void;
  saveContext: (text: string) => Promise<void>;
  composer: ComposerState;
  /** The thread's queue as the server keeps it (#781). */
  queued: QueuedMessage[];
  dropQueued: (item: number) => Promise<void>;
  /** Starts the first queued message now (no run in progress). */
  sendQueue: () => void;
  setPlan: (on: boolean) => Promise<void>;
  /** The plan above the composer (#844): the picked step, shown on the chart, Approve,
   *  the user's edits (`onSave`), and `open` = shown also with no plan (Show plan). */
  plan: { step: number | null; onStep: (step: number | null) => void; onApprove: () => void; onSave: (next: PlanProposal | null) => Promise<void>; open: boolean; onShow: () => void; /** The plan board shows beside the chart (the Plan tab): no second plan list here. */ onBoard?: boolean };
  stopRun: () => Promise<void>;
  /** A lead's "Stop lead and children" (#779); absent on other threads. */
  stopTree?: () => Promise<void>;
  submit: (text: string) => void;
  pickCommand: (spec: CommandSpec) => void;
  /** A file-tree row or chart card dropped on the composer: pin that file (#728). */
  onPin?: (path: string) => void;
}

/** The todo list, the attached context, and the message composer. Its footer has the
 * model chip, the Plan toggle and, when the prompt is wrapped or the rules are over
 * budget, a warning that opens the context view (the full views: "Inspect prompt…" in the
 * thread menu). */
export function Composer(p: Props) {
  const { thread, busy, running, error, model, onModel, center, setCenter, preview, contextBox, setContextBox, saveContext, queued, dropQueued, sendQueue, setPlan, stopRun, submit, pickCommand } = p;
  const { input, setInput, hintsOpen, setHintsOpen, setPopup, composerRef, history, setRecall, historySearch, setHistorySearch, setCaret, setMentionPick } = p.composer;
  const warning = promptWarning(preview);
  /** The plan list shows: a plan, plan mode on, or Show plan clicked. */
  const planShown = !p.plan.onBoard && Boolean(thread.proposal || thread.plan || p.plan.open);
  const { images, setImages, dragging, setDragging, attachFiles, recallKey, mention, mentionItems, mentionActive, pickMention, popupCommands, popupActive } = p.composer;
  return (
    <>
    {planShown && (
      <PlanPanel
        proposal={thread.proposal ?? null}
        waiting={!!thread.plan}
        locked={!!busy || running || !!thread.pending}
        step={p.plan.step}
        onStep={p.plan.onStep}
        onApprove={p.plan.onApprove}
        onSave={p.plan.onSave}
        onAsk={(text) => {
          setInput(text);
          composerRef.current?.focus();
        }}
      />
    )}
    {thread.todos && thread.todos.length > 0 && (
      <details className="agent-todos" open>
        <summary>{todoSummary(thread.todos)}</summary>
        <ul>
          {thread.todos.map((item, i) => (
            <li key={i} className={`todo-${item.status}`}>
              <span className="todo-mark" aria-hidden>
                {todoMark(item.status)}
              </span>
              <span>{item.text}</span>
            </li>
          ))}
        </ul>
      </details>
    )}

    <div className="agent-composer">
    {contextChip(thread.pendingContext) && (
      <div className="agent-context-attached">
        <button
          className={`pill context${contextBox ? ' on' : ''}`}
          aria-expanded={!!contextBox}
          title="Context that goes with your next message"
          onClick={() => setContextBox((b) => (b ? null : { draft: null }))}
        >
          {contextChip(thread.pendingContext)}
        </button>
        {contextBox && (
          <div className="agent-context-box">
            {contextBox.draft === null ? (
              <>
                <pre>{thread.pendingContext}</pre>
                <div className="row">
                  <button className="sm" disabled={!!busy || !!thread.pending} onClick={() => setContextBox({ draft: thread.pendingContext ?? '' })}>
                    Edit
                  </button>
                  <button className="sm danger" disabled={!!busy || !!thread.pending} onClick={() => void saveContext('')}>
                    Remove
                  </button>
                </div>
              </>
            ) : (
              <>
                <textarea
                  value={contextBox.draft}
                  aria-label="Attached context"
                  rows={6}
                  onChange={(e) => setContextBox({ draft: e.target.value })}
                />
                <div className="row">
                  <button className="sm primary" disabled={!!busy} onClick={() => void saveContext(contextBox.draft ?? '')}>
                    Save
                  </button>
                  <button className="sm" onClick={() => setContextBox({ draft: null })}>
                    Cancel
                  </button>
                </div>
              </>
            )}
          </div>
        )}
      </div>
    )}
    <div
      className={`agent-input${dragging ? ' dropping' : ''}`}
      onDragOver={(e) => {
        const types = Array.from(e.dataTransfer.types);
        if (!types.includes('Files') && !(p.onPin && carriesPin(types))) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        const pin = p.onPin && e.dataTransfer.getData(PIN_MIME);
        if (pin) {
          e.preventDefault();
          setDragging(false);
          p.onPin!(pin);
          return;
        }
        if (!e.dataTransfer.files.length) return;
        e.preventDefault();
        setDragging(false);
        attachFiles(Array.from(e.dataTransfer.files));
      }}
    >
      {images.length > 0 && (
        <ul className="agent-thumbs" aria-label="Attached images">
          {images.map((image) => (
            <li key={image.id} className="agent-thumb" title={`${image.name} (${imageCaption({ name: image.name, bytes: image.size })})`}>
              <img src={image.dataUrl} alt={image.name} />
              <button className="agent-thumb-remove" aria-label={`Remove ${image.name}`} onClick={() => setImages((list) => removeImage(list, image.id))}>
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      {historySearch && (
        <HistorySearch
          history={history}
          onPick={(text) => {
            setInput(text);
            setRecall(null);
            setHistorySearch(false);
            setPopup({ active: 0, closed: true });
            composerRef.current?.focus();
          }}
          onClose={() => {
            setHistorySearch(false);
            composerRef.current?.focus();
          }}
        />
      )}
      {mentionItems.length > 0 && (
        <div className="command-popup">
          <ul id="composer-files" className="command-list" role="listbox" aria-label="Files" onMouseDown={(e) => e.preventDefault()}>
            {mentionItems.map((path, i) => (
              <li
                key={path}
                id={`composer-files-${i}`}
                role="option"
                aria-selected={i === mentionActive}
                className={`command-item${i === mentionActive ? ' active' : ''}`}
                onMouseEnter={() => setMentionPick({ active: i, closedAt: null })}
                onClick={() => pickMention(path)}
              >
                <span className="command-usage mono">@{path}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {popupCommands.length > 0 && (
        <div className="command-popup">
          <CommandList
            id="composer-commands"
            label="Commands"
            commands={popupCommands}
            active={popupActive}
            onPick={pickCommand}
            onHover={(active) => setPopup({ active, closed: false })}
          />
        </div>
      )}
      <textarea
        ref={composerRef}
        value={input}
        rows={2}
        placeholder={
          composerPlaceholder(!!thread.pending, running)
        }
        disabled={(!!busy && !running) || !!thread.pending}
        aria-label="Message"
        aria-autocomplete="list"
        aria-controls={popupCommands.length ? 'composer-commands' : undefined}
        onChange={(e) => {
          setInput(e.target.value);
          setCaret(e.target.selectionStart);
          setPopup({ active: 0, closed: false });
          setMentionPick((m) => ({ ...m, active: 0 }));
        }}
        onSelect={(e) => setCaret(e.currentTarget.selectionStart)}
        onPaste={(e) => {
          const files = imageFiles(Array.from(e.clipboardData.files));
          if (!files.length) return;
          e.preventDefault();
          attachFiles(files);
        }}
        onKeyDown={(e) => {
          if (mentionItems.length > 0 && mention) {
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault();
              setMentionPick({ active: moveSelection(mentionActive, e.key === 'ArrowDown' ? 1 : -1, mentionItems.length), closedAt: null });
              return;
            }
            if (e.key === 'Tab' || (e.key === 'Enter' && !e.shiftKey)) {
              e.preventDefault();
              pickMention(mentionItems[mentionActive]!);
              return;
            }
            if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              setMentionPick({ active: 0, closedAt: mention.start });
              return;
            }
          }
          if (popupCommands.length > 0) {
            const spec = popupCommands[popupActive];
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault();
              setPopup({ active: moveSelection(popupActive, e.key === 'ArrowDown' ? 1 : -1, popupCommands.length), closed: false });
              return;
            }
            if (e.key === 'Tab' && spec) {
              e.preventDefault();
              setInput(completion(spec));
              return;
            }
            if (e.key === 'Escape') {
              // Handled here, so the center view does not close too.
              e.preventDefault();
              e.stopPropagation();
              setPopup({ active: 0, closed: true });
              return;
            }
            if (e.key === 'Enter' && !e.shiftKey && spec) {
              e.preventDefault();
              pickCommand(spec);
              return;
            }
          }
          if (e.key === 'r' && e.ctrlKey && !e.metaKey && !e.altKey) {
            e.preventDefault();
            setHistorySearch(true);
            return;
          }
          const plainArrow = (e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey;
          if (plainArrow && recallKey(e.key === 'ArrowUp')) {
            e.preventDefault();
            return;
          }
          const commandLine = isCommandLine(input);
          if (e.key === 'Enter' && (e.metaKey || e.ctrlKey || (commandLine && !e.shiftKey))) {
            e.preventDefault();
            submit(input);
          }
        }}
      />
      {queued.map((item, i) => (
        <div key={item.id} className="agent-queued" aria-label="Queued message">
          <span className="agent-queued-label">{queued.length > 1 ? `queued ${i + 1}/${queued.length}` : 'queued'}</span>
          <span className="agent-queued-text" title={item.text}>
            {queuedLine(item)}
          </span>
          {i === 0 && !running && (
            <button className="sm" title="Start the first queued message now; nothing starts by itself after a restart, an error or a stop" onClick={sendQueue}>
              Send now
            </button>
          )}
          <button className="sm agent-queued-drop" aria-label="Drop the queued message" title="Drop the queued message" onClick={() => void dropQueued(item.id)}>
            ×
          </button>
        </div>
      ))}
      {hintsOpen && !running && <div className="agent-hints">⌘↵ send · / commands · @ files · paste or drop images · ↑ history · Ctrl+R search · ⌘K palette · ! run a command</div>}
      <div className="agent-input-bar">
        <span className="muted">{running ? `${busy} · ⌘↵ queues` : ''}</span>
        {!running && (
          <button className={`sm ghost agent-hints-toggle${hintsOpen ? ' on' : ''}`} aria-expanded={hintsOpen} aria-label="More shortcuts" title="More shortcuts" onClick={() => setHintsOpen((o) => !o)}>
            ?
          </button>
        )}
        {warning && (
          <button className="sm ghost prompt-warn" title={`${warning.title} (opens the context view)`} onClick={() => setCenter((cur) => (cur === warning.tab ? null : warning.tab))}>
            ⚠ {warning.label}
          </button>
        )}
        <button
          className={`agent-model-chip${center === 'settings' ? ' on' : ''}`}
          title={model.title}
          aria-label={`Model ${model.label}; change the model`}
          onClick={onModel}
        >
          {model.label} ▾
        </button>
        <button
          className={`sm plan-toggle${thread.plan ? ' on' : ''}`}
          role="switch"
          aria-checked={!!thread.plan}
          disabled={!!busy}
          title={thread.plan ? 'Plan mode is on: the agent only reads and proposes a plan. Click to turn it off and let the agent change files (/plan off)' : 'Turn plan mode on: the agent only reads and proposes a plan, and changes nothing (/plan)'}
          onClick={() => void setPlan(!thread.plan)}
        >
          {thread.plan ? 'Plan mode: on' : 'Plan mode: off'}
        </button>
        {!planShown && (
          <button className="sm ghost show-plan" title="Show the plan list above and the plan on the chart (you can write the steps yourself)" onClick={p.plan.onShow}>
            Show plan
          </button>
        )}
        {running && (
          <button className="sm danger" title="Stop the run: a running command or model call ends now" onClick={() => void stopRun()}>
            Stop
          </button>
        )}
        {running && p.stopTree && <StopTreeButton stopTree={p.stopTree} />}
        <button className="sm primary" disabled={(!!busy && !running) || !!thread.pending || (!input.trim() && !images.length)} onClick={() => submit(input)}>
          {running ? 'Queue' : busy || 'Send'}
        </button>
      </div>
    </div>
    {error && <div className="agent-error">{error}</div>}
    </div>
    </>
  );
}

/** A lead's "Stop all" (#779): the first click asks, the second stops the lead's run and
 * the runs of its working spawned threads. */
export function StopTreeButton({ stopTree, asking = false }: { stopTree: () => Promise<void>; asking?: boolean }) {
  const [ask, setAsk] = useState(asking);
  if (!ask) {
    return (
      <button className="sm danger" title="Stop lead and children: this run and the threads it started that work" onClick={() => setAsk(true)}>
        Stop all
      </button>
    );
  }
  return (
    <span className="row" role="alertdialog" aria-label="Stop lead and children">
      <button
        className="sm danger"
        onClick={() => {
          setAsk(false);
          void stopTree();
        }}
      >
        Stop lead and children
      </button>
      <button className="sm" onClick={() => setAsk(false)}>
        Cancel
      </button>
    </span>
  );
}
