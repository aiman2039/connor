import { useEffect, useState } from 'react';

import { api } from '../../api/api.js';
import type { PlanPreview, PlanProposal, PromptPreview } from '../../api/types.js';
import { approvalMessage } from './panelLogic.js';
import { partKind, previewSummary, ToolList } from './ScopePreview.js';

interface Props {
  threadId: string;
  /** The plan on screen: it decides the approval message (the parallel note). */
  proposal: PlanProposal | null;
  locked: boolean;
  onApprove: () => void;
  onClose: () => void;
}

/** The text approving sends: the plan note (when the agent has not seen the plan since the
 *  user changed it), then the approval. */
export function sentText(preview: PlanPreview, proposal: PlanProposal | null): string {
  const approval = approvalMessage(proposal);
  return preview.note ? `${preview.note}\n\n${approval}` : approval;
}

/** Preview plan: the whole prompt Approve and run sends, read from the server: the message
 *  (with the folder's prompt wraps), and what goes with every message (system prompt, AGENTS.md,
 *  rules, scope pack, pinned files, tools). */
export function PlanPreviewDialog({ threadId, proposal, locked, onApprove, onClose }: Props) {
  const [plan, setPlan] = useState<PlanPreview | null>(null);
  const [prompt, setPrompt] = useState<PromptPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  // Read again when the plan's content changes while the dialog is open. Keyed on the text,
  // not the object: each thread refresh brings a new but equal proposal object, and restarting
  // on it dropped the reply in flight, so a slow preview never finished.
  const planKey = JSON.stringify(proposal ?? null);
  useEffect(() => {
    let live = true;
    const current = JSON.parse(planKey) as PlanProposal | null;
    void (async () => {
      try {
        const p = await api.previewAgentProposal(threadId);
        const full = await api.previewAgent(threadId, sentText(p, current));
        if (!live) return;
        setPlan(p);
        setPrompt(full);
      } catch (e) {
        if (live) setError(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      live = false;
    };
  }, [threadId, planKey]);

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [onClose]);

  const copy = () => {
    if (!prompt) return;
    void navigator.clipboard
      ?.writeText(`# System prompt\n\n${prompt.system}\n\n# Message\n\n${prompt.userMessage}`)
      .then(() => setCopied(true))
      .catch(() => undefined);
  };

  return (
    <div className="plan-preview-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="plan-preview" role="dialog" aria-label="Plan preview">
        <div className="plan-preview-head">
          <h3>What Approve and run sends</h3>
          <button type="button" className="ghost icon" aria-label="Close" onClick={onClose}>
            ×
          </button>
        </div>

        <div className="plan-preview-body">
          {error && <p className="danger-text">{error}</p>}
          {!prompt && !error && <p className="muted">Loading…</p>}
          {plan && prompt && (
            <>
              <section>
                <h4>The message</h4>
                <pre className="plan-preview-text">{prompt.userMessage}</pre>
                {!plan.note && (
                  <details className="plan-preview-more">
                    <summary>The plan is not repeated: the agent already has it</summary>
                    <pre className="plan-preview-text">{plan.plan.join('\n')}</pre>
                  </details>
                )}
              </section>

              <section>
                <h4>Sent with every message</h4>
                <p className="plan-preview-hint">{previewSummary(prompt)}</p>
                <ul className="plan-preview-items">
                  {prompt.items.map((item, i) => (
                    <li key={i} className={item.off ? 'off' : ''}>
                      <span className="mono">{item.source}</span>
                      {partKind(item) && <span className="plan-preview-kind">{partKind(item)}</span>}
                      <span className="plan-preview-tokens">{item.off ? 'off' : `~${item.tokens}`}</span>
                    </li>
                  ))}
                </ul>
                <details className="plan-preview-more">
                  <summary>System prompt (all of the above, as sent)</summary>
                  <pre className="plan-preview-text">{prompt.system}</pre>
                </details>
                {prompt.tools.length > 0 && (
                  <details className="plan-preview-more">
                    <summary>
                      {prompt.tools.length} tools ~{prompt.toolsTokens}
                    </summary>
                    <ToolList tools={prompt.tools} />
                  </details>
                )}
              </section>
            </>
          )}
        </div>

        <div className="plan-preview-foot">
          <button type="button" className="sm" disabled={!prompt} onClick={copy} title="Copy the system prompt and the message">
            {copied ? 'Copied' : 'Copy'}
          </button>
          <span className="plan-preview-gap" />
          <button type="button" className="sm ghost" onClick={onClose}>
            Close
          </button>
          <button
            type="button"
            className="sm primary"
            disabled={locked || !prompt}
            onClick={() => {
              onApprove();
              onClose();
            }}
          >
            ▶ Approve and run
          </button>
        </div>
      </div>
    </div>
  );
}
