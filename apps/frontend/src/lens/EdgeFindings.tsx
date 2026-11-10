import { useEffect, useState } from 'react';

import { api } from '../api/api.js';
import type { CheckDiagnostic } from '../api/types.js';
import { OVERLAY_STYLE, type OverlayEdge } from '../chart/claims.js';
import { Popover } from '../ui/Popover.js';
import { edgeFindings } from './findingCodes.js';
import { FixFinding } from '../fixthread/FixButtons.js';

interface Props {
  edge: OverlayEdge;
  diagnostics: readonly CheckDiagnostic[];
  openFileAt: (file: string, line: number) => void;
}

/** Edge inspector section: the finding codes on a check overlay edge, each diagnostic's
 *  message and help, and `Why?` with the page of `connor check --explain`. */
export function EdgeFindings({ edge, diagnostics, openFileAt }: Props) {
  if (edge.codes.length === 0) return null;
  return (
    <div className="inspector-section edge-findings">
      <h4>Findings · {OVERLAY_STYLE[edge.status].label}</h4>
      <ul className="evidence-list">
        {edgeFindings(edge, diagnostics).map((f) => (
          <li key={f.code}>
            <div className="edge-finding-head">
              <span className="mono">{f.code}</span>
              <Popover label="Why?" title={`connor check --explain ${f.code}`} className="explain-popover">
                <ExplainText code={f.code} />
              </Popover>
            </div>
            {f.diagnostics.map((d, i) => (
              <div key={i} className="edge-finding">
                <button className="linkish" onClick={() => openFileAt(d.file, d.line ?? 1)}>
                  {d.message}
                </button>
                {d.help && <p className="muted">{d.help}</p>}
                <FixFinding finding={d} />
              </div>
            ))}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Loads the explain page when the popover opens. */
function ExplainText({ code }: { code: string }) {
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    api
      .explainCode(code)
      .then((r) => live && setText(r.text))
      .catch((e: unknown) => live && setError(e instanceof Error ? e.message : String(e)));
    return () => {
      live = false;
    };
  }, [code]);
  if (error) return <p className="danger-text">{error}</p>;
  return <pre className="explain-text">{text ?? 'Loading…'}</pre>;
}
