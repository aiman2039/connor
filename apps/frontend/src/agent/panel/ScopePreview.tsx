import { useEffect, useState } from 'react';

import { api } from '../../api/api.js';
import type { PromptPreview } from '../../api/types.js';
import { describeError } from '../../ui/toasts.js';
import { packTokens, ruleTokens } from '../agentView.js';

/** The kind of a system-prompt part, as the context views name it. */
export function partKind(item: PromptPreview['items'][number]): string {
  if (item.pin) return 'pinned';
  if (item.rule) return 'rule';
  if (item.pack) return 'pack';
  return '';
}

/** One line on what a scope's prompt holds: total, rules and pack sizes. */
export function previewSummary(preview: Pick<PromptPreview, 'items' | 'totalTokens'> & Partial<Pick<PromptPreview, 'tools' | 'toolsTokens'>>): string {
  const rules = preview.items.filter((i) => i.rule && !i.off).length;
  const pack = packTokens(preview);
  const tools = preview.tools?.length ?? 0;
  return [
    `System prompt ~${preview.totalTokens} tokens`,
    `${rules} rule part${rules === 1 ? '' : 's'} ~${ruleTokens(preview)}`,
    pack > 0 ? `scope pack ~${pack}` : 'no scope pack',
    ...(tools > 0 ? [`${tools} tools ~${preview.toolsTokens ?? 0}`] : []),
  ].join(' · ');
}

/** The tool definitions sent with every call: name, size, description and input schema. */
export function ToolList({ tools }: { tools: PromptPreview['tools'] }) {
  return (
    <div className="tool-list">
      {tools.map((t) => (
        <details key={t.name} className="tool-def">
          <summary>
            <span className="mono">{t.name}</span>
            <span className="muted"> ~{t.tokens}</span>
            <span className="tool-def-desc">{t.description}</span>
          </summary>
          <pre className="agent-center-pre">{JSON.stringify(t.inputSchema, null, 2)}</pre>
        </details>
      ))}
    </div>
  );
}

/** What a new thread on `scope` gets before its first message (#728): the system prompt,
 * the rules and the scope pack. Asks the server; no thread is made. */
export function ScopePreview({ scope }: { scope: string }) {
  const [preview, setPreview] = useState<PromptPreview | null>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    setError('');
    const timer = window.setTimeout(() => {
      api
        .previewScope(scope.trim() || '.')
        .then((p) => live && setPreview(p))
        .catch((e) => {
          if (!live) return;
          setPreview(null);
          setError(describeError(e));
        });
    }, 250);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [scope]);

  return (
    <div className="scope-preview" aria-label="Context the thread will get">
      <span className="scope-preview-title">Context for {scope.trim() || '.'}</span>
      {error ? (
        <span className="muted">{error}</span>
      ) : !preview ? (
        <span className="muted">Loading the context…</span>
      ) : (
        <>
          <span className="muted">{previewSummary(preview)}</span>
          <details>
            <summary>Parts ({preview.items.length})</summary>
            <table className="agent-center-table">
              <tbody>
                {preview.items.map((i) => (
                  <tr key={i.source}>
                    <td className="mono">{i.source}</td>
                    <td className="muted">~{i.tokens}</td>
                    <td className="muted">{partKind(i)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </details>
          {preview.tools.length > 0 && (
            <details>
              <summary>Tools ({preview.tools.length})</summary>
              <ToolList tools={preview.tools} />
            </details>
          )}
          {preview.pack && (
            <details>
              <summary>Scope pack</summary>
              <pre className="agent-center-pre scope-preview-pre">{preview.pack}</pre>
            </details>
          )}
          <details>
            <summary>Full system prompt</summary>
            <pre className="agent-center-pre scope-preview-pre">{preview.system}</pre>
          </details>
        </>
      )}
    </div>
  );
}
