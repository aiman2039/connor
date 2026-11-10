import { createContext, useContext, useMemo, useState } from 'react';

import { api } from '../api/api.js';
import type { AgentThreadHeader, CheckClaim, CheckDiagnostic } from '../api/types.js';
import { findingFolder } from '../chart/chartView.js';
import { canFix, claimGoal, claimNeedsFix, fixContext, fixEnds, openThreadFor, type FixEnd } from './fixThread.js';

/** What the fix buttons need from the app: the thread list, how to show a thread, and
 *  how to read the list again. Without a provider the buttons are not shown. */
export interface FixThreads {
  threads: readonly AgentThreadHeader[];
  /** Shows a saved thread in the Agent tab. */
  open: (id: string) => void;
  /** Reads the thread list again (a new thread then shows `thread open`). */
  refresh: () => Promise<unknown>;
  onError: (error: unknown) => void;
}

export const FixThreadContext = createContext<FixThreads | null>(null);

/** The context value for the app's provider; stable while its inputs are. */
export function useFixThreads(threads: readonly AgentThreadHeader[], actions: Omit<FixThreads, 'threads'>): FixThreads {
  // The actions only call state setters and the API, so a stale copy does the same; the
  // thread list is what changes the buttons.
  return useMemo(() => ({ threads, ...actions }), [threads]);
}

/** A new thread scoped to `scope` with `goal` (the same call as the Agent tab's new
 *  thread), with `context` as its `[context]` note. */
async function startThread(scope: string, goal: string, context: string): Promise<string> {
  const created = await api.createAgentThread(scope, goal);
  if (context.trim()) await api.addAgentContext(created.id, context);
  return created.id;
}

/** The explain page of a code, or `''` when it cannot be read. */
async function explain(code: string | undefined): Promise<string> {
  if (!code) return '';
  try {
    return (await api.explainCode(code)).text;
  } catch {
    return '';
  }
}

/** `Open a thread to fix` for one end, or `thread open` when its thread exists. */
function FixButton({ end, label, context, code }: { end: FixEnd; label: string; context: (explain: string) => string; code?: string }) {
  const fix = useContext(FixThreadContext);
  const [busy, setBusy] = useState(false);
  if (!fix) return null;
  const existing = openThreadFor(fix.threads, end.goal);
  if (existing) {
    return (
      <button className="linkish fix-thread open" title={`Open the thread: ${end.goal}`} onClick={() => fix.open(existing.id)}>
        thread open
      </button>
    );
  }
  return (
    <button
      className="linkish fix-thread"
      disabled={busy}
      title={`New thread in ${end.scope}: ${end.goal} (${end.rule})`}
      onClick={async () => {
        setBusy(true);
        try {
          const id = await startThread(end.scope, end.goal, context(await explain(code)));
          await fix.refresh();
          fix.open(id);
        } catch (e) {
          fix.onError(e);
        } finally {
          setBusy(false);
        }
      }}
    >
      {label}
    </button>
  );
}

/** The fix buttons of one finding: one per end, each naming the rule it changes. */
export function FixFinding({ finding }: { finding: CheckDiagnostic }) {
  const ends = fixEnds(finding);
  if (ends.length === 0) return null;
  return (
    <span className="fix-ends">
      {ends.map((end, i) => (
        <span key={end.scope} className="fix-end">
          <FixButton
            end={end}
            code={finding.code}
            label={i === 0 ? 'Open a thread to fix' : `…or in ${end.scope}`}
            context={(page) => fixContext({ finding, rule: end.rule, explain: page })}
          />
          <span className="muted"> {end.rule}</span>
        </span>
      ))}
    </span>
  );
}

/** `Open a thread to fix` for a claim that is not proven. */
export function FixClaim({ claim }: { claim: CheckClaim }) {
  if (!claimNeedsFix(claim)) return null;
  const end: FixEnd = { scope: claim.component, goal: claimGoal(claim), rule: 'the rule stays' };
  return (
    <span className="fix-ends">
      <FixButton end={end} label="Open a thread to fix" context={(page) => fixContext({ claim, explain: page })} />
    </span>
  );
}

/** Card inspector: every finding of this component, each with its fix. */
export function CardFindings({ diagnostics, folder, onOpen }: { diagnostics: readonly CheckDiagnostic[]; folder: string; onOpen: (file: string, line: number) => void }) {
  const own = diagnostics.filter((d) => findingFolder(d) === folder);
  if (own.length === 0) return null;
  return (
    <div className="inspector-section card-findings">
      <h4>Findings</h4>
      <ul className="evidence-list">
        {own.map((d, i) => (
          <li key={`${d.code}:${d.file}:${d.line ?? 0}:${i}`} className="edge-finding">
            <span className="mono">{d.code}</span>{' '}
            <button className="linkish" onClick={() => onOpen(d.file, d.line ?? 1)}>
              {d.message}
            </button>
            <div>{canFix(d) ? <FixFinding finding={d} /> : <span className="muted">Only the owner clears this (`connor approve`).</span>}</div>
          </li>
        ))}
      </ul>
    </div>
  );
}
