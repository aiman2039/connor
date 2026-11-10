import { useContext } from 'react';

import type { CheckClaim, CheckDiagnostic } from '../api/types.js';
import { SpecEditContext } from './SpecEditDialog.js';
import { exposeDraft, statementDraft, type SpecDraft } from './specEdit.js';

/** A link that opens the rule-edit dialog; hidden outside the app. */
function DraftButton({ draft, label }: { draft: SpecDraft; label: string }) {
  const open = useContext(SpecEditContext);
  if (!open) return null;
  return (
    <button className="linkish spec-edit-link" title={draft.title} onClick={() => open(draft)}>
      {label}
    </button>
  );
}

/** `Expose` on a C0019 use: adds the symbol to `expose` of its owner (a reviewed diff). */
export function ExposeButton({ finding }: { finding: CheckDiagnostic }) {
  const draft = exposeDraft(finding);
  return draft ? <DraftButton draft={draft} label="Expose" /> : null;
}

/** `Mark unverified…` on a `holds`, `Prove with a test…` on an `unverified`. */
export function StatementEditButton({ claim }: { claim: CheckClaim }) {
  const edit = statementDraft(claim);
  return edit ? <DraftButton draft={edit.draft} label={edit.label} /> : null;
}

/** `Declare` on an edge not in the spec: adds `uses <to>` to the spec of `from`. */
export function DeclareUsesButton({ from, to }: { from: string; to: string }) {
  return <DraftButton draft={{ component: from, title: `Declare that ${from} uses ${to}`, edits: [{ kind: 'add_uses', target: to }] }} label="Declare" />;
}
