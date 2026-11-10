import { useMemo, type Dispatch, type SetStateAction } from 'react';
import { api } from './api/api.js';
import type { AgentModels, HarnessConfig, ThreadQueue } from './api/types.js';
import { displayScope } from './chart/chartView.js';
import { itemAnswer, itemStatus, queueAskableItems } from './commands/reviewCommands.js';
import { modelKey, parseModelKey, sameModel } from './api/agentModels.js';
import { Icon } from './ui/Icon.js';
import { Select } from './ui/Select.js';
import { StagedAnswerInput } from './ui/StagedAnswerInput.js';
import type { ToastLevel } from './ui/toasts.js';

interface Props {
  queue: ThreadQueue | null;
  goal: string;
  setGoal: (value: string) => void;
  config: HarnessConfig;
  setConfig: Dispatch<SetStateAction<HarnessConfig>>;
  busy: string;
  queueModels: AgentModels | null;
  commentInput: string;
  setCommentInput: (value: string) => void;
  splitQuestion: string;
  setSplitQuestion: (value: string) => void;
  setDrawerOpen: (open: boolean) => void;
  /** Starts a queue at the repo root. */
  openRootQueue: () => void;
  setQueue: (updated: ThreadQueue) => void;
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
  askItems: (request: string) => Promise<void>;
  submit: () => Promise<void>;
  openChat: (queue: ThreadQueue) => void;
}

/** The Queue dock tab: the one-by-one review card of an agent thread. */
export function ScopedQueue({
  queue,
  goal,
  setGoal,
  config,
  setConfig,
  busy,
  queueModels,
  commentInput,
  setCommentInput,
  splitQuestion,
  setSplitQuestion,
  setDrawerOpen,
  openRootQueue,
  setQueue,
  notify,
  notifyError,
  askItems,
  submit,
  openChat,
}: Props) {
  const current = useMemo(() => {
    if (!queue || queue.items.length === 0) return null;
    const idx = Math.min(queue.active, queue.items.length - 1);
    return { item: queue.items[idx]!, index: idx, total: queue.items.length };
  }, [queue]);

  const stage = (itemId: string, payload: { answer?: string; comment?: string; activeItemIndex?: number }) =>
    api
      .queueStage(queue!.threadId, { itemId, ...payload })
      .then(setQueue)
      .catch((e) => notifyError(e));

  const reviewAsk = queue && (
    <div className="review-ask">
      <label className="field">
        <span>Goal</span>
        <textarea
          rows={3}
          value={goal}
          placeholder="Check how connor-backend handles out-of-scope writes"
          onChange={(e) => setGoal(e.target.value)}
        />
      </label>
      <div className="field-row review-ask-row">
        <label className="field">
          <span>Source</span>
          <Select<HarnessConfig['source']>
            value={config.source}
            aria-label="Source"
            options={[
              { value: 'model', label: 'Live model' },
              { value: 'mock', label: 'Deterministic' },
            ]}
            onChange={(source) => setConfig((c) => ({ ...c, source }))}
          />
        </label>
        <label className="field">
          <span>Model</span>
          <Select
            value={config.model ? modelKey(config.model) : ''}
            aria-label="Model"
            disabled={config.source !== 'model'}
            title="The thread's model, unless you pick another for this queue"
            options={[
              { value: '', label: "Thread's model" },
              ...(queueModels?.available ?? [])
                .filter((m) => !queueModels?.default || !sameModel(m, queueModels.default))
                .map((m) => ({ value: modelKey(m), label: m.label || m.model })),
              // CLI instances answer read-only one-shot asks (#671).
              ...(queueModels?.instances ?? [])
                .filter((i) => i.available)
                .map((i) => ({ value: modelKey({ provider: `cli:${i.id}`, model: i.driver }), label: i.displayName })),
            ]}
            onChange={(key) => setConfig((c) => ({ ...c, model: parseModelKey(key) ?? undefined }))}
          />
        </label>
      </div>
      <button className="primary review-generate" disabled={!goal.trim() || Boolean(busy)} onClick={() => void askItems(goal)}>
        Generate review items
      </button>
    </div>
  );

  return (
    <>
      {!queue && (
        <div className="empty-state">
          <h3>No active thread</h3>
          <p>Pick a thread in the Threads panel, or start a review queue at the repo root.</p>
          <div className="row">
            <button onClick={() => setDrawerOpen(true)}>Open threads</button>
            <button onClick={openRootQueue}>Queue at repo root</button>
          </div>
        </div>
      )}

      {queue && !current && (
        <div className="review-compose">
          <h3>What should Connor review?</h3>
          <p>Describe a goal and Connor builds a review queue for {displayScope(queue.scope)}. You answer one item at a time.</p>
          {reviewAsk}
        </div>
      )}

      {queue && current && (
        <>
          <div className="queue-head">
            <div>
              <h3>One-by-One review</h3>
              <p className="note">Staged until Submit Batch</p>
            </div>
            <span className="mono">
              {current.index + 1} / {current.total}
            </span>
          </div>

          <div className="progress">
            <span style={{ width: `${((current.index + 1) / current.total) * 100}%` }} />
          </div>

          <div className="queue-item">
            <div className="queue-item-head">
              <span className={`status status-${itemStatus(current.item)}`}>{itemStatus(current.item)}</span>
              <h3>{current.item.title}</h3>
            </div>
            <p className="queue-prompt">{current.item.prompt}</p>

            {current.item.expandedDetail && <div className="callout">{current.item.expandedDetail}</div>}

            {current.item.comments.length > 0 && (
              <div className="comments">
                {current.item.comments.map((c, idx) => (
                  <span key={idx} className="pill">
                    {c}
                  </span>
                ))}
              </div>
            )}

            {current.item.state.kind === 'locked' ? (
              <div className="queue-locked">
                <p className="note">Submitted answer: {current.item.state.answer}</p>
                <button
                  onClick={() =>
                    void api
                      .queueReopen(queue.threadId, current.item.id)
                      .then(setQueue)
                      .catch((e) => notifyError(e))
                  }
                >
                  Reopen
                </button>
              </div>
            ) : (
              <>
                <div className="options">
                  {current.item.options.map((opt) => (
                    <button
                      key={opt}
                      className={itemAnswer(current.item) === opt ? 'active' : ''}
                      onClick={() => void stage(current.item.id, { answer: opt })}
                    >
                      {opt}
                    </button>
                  ))}
                </div>

                <label className="field">
                  <span>Staged answer</span>
                  <StagedAnswerInput
                    itemId={current.item.id}
                    value={itemAnswer(current.item)}
                    onSave={(answer) => void stage(current.item.id, { answer })}
                  />
                </label>

                <div className="inline-form">
                  <input value={commentInput} placeholder="Add a note to this item…" onChange={(e) => setCommentInput(e.target.value)} />
                  <button
                    onClick={() => {
                      if (!commentInput.trim()) return;
                      void stage(current.item.id, { comment: commentInput.trim() });
                      setCommentInput('');
                    }}
                  >
                    Note
                  </button>
                </div>

                <div className="inline-form">
                  <input
                    value={splitQuestion}
                    placeholder="Unclear? Ask and bisect just this item…"
                    onChange={(e) => setSplitQuestion(e.target.value)}
                  />
                  <button
                    onClick={() => {
                      void api
                        .queueSplit(queue.threadId, current.item.id, config, splitQuestion.trim() || undefined)
                        .then(setQueue)
                        .catch((e) => notifyError(e));
                      setSplitQuestion('');
                    }}
                  >
                    Bisect
                  </button>
                </div>
              </>
            )}
          </div>

          <div className="queue-actions">
            <button disabled={current.index === 0} onClick={() => void stage(current.item.id, { activeItemIndex: current.index - 1 })}>
              ← Prev
            </button>
            <button disabled={current.index + 1 >= current.total} onClick={() => void stage(current.item.id, { activeItemIndex: current.index + 1 })}>
              Next →
            </button>
            <button
              className="primary grow"
              disabled={!queueAskableItems(queue.items) || Boolean(busy)}
              title="Submits the answered items and tells the agent; you accept the statements before they go into this scope's .connor.md"
              onClick={() => void submit().catch((e) => notifyError(e))}
            >
              Submit batch
            </button>
          </div>
        </>
      )}
      {queue && current && (
        <details className="disclosure queue-ask">
          <summary>Ask for more review items</summary>
          {reviewAsk}
        </details>
      )}
      {queue && (
        <div className="queue-chat">
          <button className="queue-chat-head" onClick={() => openChat(queue)}>
            <span>Chat in {displayScope(queue.scope)}</span>
            <span>
              Agent tab
              <Icon name="chevronRight" size={11} />
            </span>
          </button>
          {queue.lastReply && <p className="queue-chat-last">{queue.lastReply}</p>}
        </div>
      )}
    </>
  );
}
