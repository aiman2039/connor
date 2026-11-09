import { useMemo, type Dispatch, type SetStateAction } from 'react';
import { api } from './api/api.js';
import type { AgentModels, HarnessConfig, ScopedThread } from './api/types.js';
import { displayScope } from './chart/chartView.js';
import { modelKey, parseModelKey, sameModel, serverModelLabel } from './agent/agentModels.js';
import { Icon } from './ui/Icon.js';
import { Select } from './ui/Select.js';
import { StagedAnswerInput } from './ui/StagedAnswerInput.js';
import type { ToastLevel } from './ui/toasts.js';

interface Props {
  activeThread: ScopedThread | null;
  goal: string;
  setGoal: (value: string) => void;
  config: HarnessConfig;
  setConfig: Dispatch<SetStateAction<HarnessConfig>>;
  busy: string;
  modelLabel: string;
  queueModels: AgentModels | null;
  chatOpen: boolean;
  setChatOpen: Dispatch<SetStateAction<boolean>>;
  chatInput: string;
  setChatInput: (value: string) => void;
  bisectCommentInput: string;
  setBisectCommentInput: (value: string) => void;
  bisectExpandQuestion: string;
  setBisectExpandQuestion: (value: string) => void;
  setDrawerOpen: (open: boolean) => void;
  syncThread: (updated: ScopedThread) => void;
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
  sendScopedChat: (text?: string) => Promise<void>;
}

/** The Queue dock tab: the one-by-one review card and the scoped chat. */
export function ScopedQueue({
  activeThread,
  goal,
  setGoal,
  config,
  setConfig,
  busy,
  modelLabel,
  queueModels,
  chatOpen,
  setChatOpen,
  chatInput,
  setChatInput,
  bisectCommentInput,
  setBisectCommentInput,
  bisectExpandQuestion,
  setBisectExpandQuestion,
  setDrawerOpen,
  syncThread,
  notify,
  notifyError,
  sendScopedChat,
}: Props) {
  const currentReviewItem = useMemo(() => {
    if (!activeThread || activeThread.reviewQueue.length === 0) return null;
    const idx = Math.min(activeThread.activeItemIndex, activeThread.reviewQueue.length - 1);
    return {
      item: activeThread.reviewQueue[idx]!,
      index: idx,
      total: activeThread.reviewQueue.length,
    };
  }, [activeThread]);

  const reviewAsk = activeThread && (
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
            title="The server default is set with CONNOR_PROVIDER / CONNOR_MODEL"
            options={[
              { value: '', label: serverModelLabel(modelLabel) || 'Server default' },
              ...(queueModels?.available ?? [])
                .filter((m) => !queueModels?.default || !sameModel(m, queueModels.default))
                .map((m) => ({ value: modelKey(m), label: m.label || m.model })),
            ]}
            onChange={(key) => setConfig((c) => ({ ...c, model: parseModelKey(key) ?? undefined }))}
          />
        </label>
      </div>
      <button className="primary review-generate" disabled={!goal.trim() || Boolean(busy)} onClick={() => void sendScopedChat(goal)}>
        Generate review items
      </button>
    </div>
  );

  return (
    <>
      {!activeThread && (
        <div className="empty-state">
          <h3>No active thread</h3>
          <p>Open the threads drawer and pick a scope, or double-click a node.</p>
          <button onClick={() => setDrawerOpen(true)}>Open threads</button>
        </div>
      )}

      {activeThread && !currentReviewItem && (
        <div className="review-compose">
          <h3>What should Connor review?</h3>
          <p>Describe a goal and Connor builds a review queue for {displayScope(activeThread.scopeFolder)}. You answer one item at a time.</p>
          {reviewAsk}
        </div>
      )}

      {activeThread && currentReviewItem && (
        <>
          <div className="queue-head">
            <div>
              <h3>One-by-One review</h3>
              <p className="note">Staged in memory until Submit Batch</p>
            </div>
            <span className="mono">
              {currentReviewItem.index + 1} / {currentReviewItem.total}
            </span>
          </div>

          <div className="progress">
            <span
              style={{
                width: `${((currentReviewItem.index + 1) / currentReviewItem.total) * 100}%`,
              }}
            />
          </div>

          <div className="queue-item">
            <div className="queue-item-head">
              <span className={`status status-${currentReviewItem.item.status}`}>
                {currentReviewItem.item.status}
              </span>
              <h3>{currentReviewItem.item.title}</h3>
            </div>
            <p className="queue-prompt">{currentReviewItem.item.prompt}</p>

            {currentReviewItem.item.expandedDetail && (
              <div className="callout">{currentReviewItem.item.expandedDetail}</div>
            )}

            {currentReviewItem.item.comments.length > 0 && (
              <div className="comments">
                {currentReviewItem.item.comments.map((c, idx) => (
                  <span key={idx} className="pill">
                    {c}
                  </span>
                ))}
              </div>
            )}

            <div className="options">
              {currentReviewItem.item.options.map((opt) => (
                <button
                  key={opt}
                  className={
                    currentReviewItem.item.draftAnswer === opt ? 'active' : ''
                  }
                  onClick={() =>
                    api
                      .stageBisect(activeThread.id, {
                        itemId: currentReviewItem.item.id,
                        draftAnswer: opt,
                      })
                      .then(syncThread)
                  }
                >
                  {opt}
                </button>
              ))}
            </div>

            <label className="field">
              <span>Staged answer</span>
              <StagedAnswerInput
                itemId={currentReviewItem.item.id}
                value={currentReviewItem.item.draftAnswer}
                onSave={(draftAnswer) =>
                  void api
                    .stageBisect(activeThread.id, { itemId: currentReviewItem.item.id, draftAnswer })
                    .then(syncThread)
                    .catch((e) => notifyError(e))
                }
              />
            </label>

            <div className="inline-form">
              <input
                value={bisectCommentInput}
                placeholder="Add a note to this item…"
                onChange={(e) => setBisectCommentInput(e.target.value)}
              />
              <button
                onClick={() => {
                  if (!bisectCommentInput.trim()) return;
                  void api
                    .stageBisect(activeThread.id, {
                      itemId: currentReviewItem.item.id,
                      comment: bisectCommentInput.trim(),
                    })
                    .then(syncThread);
                  setBisectCommentInput('');
                }}
              >
                Note
              </button>
            </div>

            <div className="inline-form">
              <input
                value={bisectExpandQuestion}
                placeholder="Unclear? Ask and bisect just this item…"
                onChange={(e) => setBisectExpandQuestion(e.target.value)}
              />
              <button
                onClick={() => {
                  void api
                    .expandBisect(
                      activeThread.id,
                      currentReviewItem.item.id,
                      config,
                      bisectExpandQuestion.trim() || undefined,
                    )
                    .then(syncThread);
                  setBisectExpandQuestion('');
                }}
              >
                Bisect
              </button>
            </div>
          </div>

          <div className="queue-actions">
            <button
              disabled={currentReviewItem.index === 0}
              onClick={() =>
                api
                  .stageBisect(activeThread.id, {
                    itemId: currentReviewItem.item.id,
                    activeItemIndex: currentReviewItem.index - 1,
                  })
                  .then(syncThread)
              }
            >
              ← Prev
            </button>
            <button
              disabled={currentReviewItem.index + 1 >= currentReviewItem.total}
              onClick={() =>
                api
                  .stageBisect(activeThread.id, {
                    itemId: currentReviewItem.item.id,
                    activeItemIndex: currentReviewItem.index + 1,
                  })
                  .then(syncThread)
              }
            >
              Next →
            </button>
            <button
              className="primary grow"
              disabled={activeThread.reviewQueue.every((item) => !item.draftAnswer)}
              title="Saves the answered items to this scope's .connor.jsonc"
              onClick={() =>
                void api
                  .submitBisect(activeThread.id)
                  .then((updated) => {
                    syncThread(updated);
                    const saved = updated.reviewQueue.filter((item) => item.draftAnswer).length;
                    notify(`Saved ${saved} answer${saved === 1 ? '' : 's'} to ${displayScope(updated.scopeFolder)}`);
                  })
                  .catch((e) => notifyError(e))
              }
            >
              Submit batch
            </button>
          </div>
        </>
      )}
      {activeThread && currentReviewItem && (
        <details className="disclosure queue-ask">
          <summary>Ask for more review items</summary>
          {reviewAsk}
        </details>
      )}
      {activeThread && (
        <div className="queue-chat">
          <button className="queue-chat-head" aria-expanded={chatOpen} onClick={() => setChatOpen((open) => !open)}>
            <span>Chat in {displayScope(activeThread.scopeFolder)}</span>
            <span>
              {activeThread.messages.length} message{activeThread.messages.length === 1 ? '' : 's'}
              <Icon name={chatOpen ? 'chevronDown' : 'chevronRight'} size={11} />
            </span>
          </button>
          {chatOpen ? (
            <div className="chat-log">
              {activeThread.messages.map((m) => (
                <div key={m.id} className={`chat-msg ${m.role}`}>
                  <span className="chat-role">{m.role}</span>
                  <span>{m.text}</span>
                </div>
              ))}
            </div>
          ) : (
            activeThread.messages.length > 0 && (
              <p className="queue-chat-last">{activeThread.messages[activeThread.messages.length - 1]!.text}</p>
            )
          )}
          <div className="composer">
            <input
              value={chatInput}
              placeholder={`Ask in ${displayScope(activeThread.scopeFolder)}…`}
              onChange={(e) => setChatInput(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && void sendScopedChat()}
            />
            <button onClick={() => void sendScopedChat()}>Send</button>
          </div>
        </div>
      )}
    </>
  );
}
