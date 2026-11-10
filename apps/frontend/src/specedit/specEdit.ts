import type { PreviewFinding, SpecEdit, SpecPreview } from '../api/types.js';

export type { SpecEdit };

/** A value the user gives before the edit can be proposed. */
export interface SpecAsk {
  label: string;
  /** Free text, or one of these values. */
  choices?: readonly { value: string; label: string }[];
  placeholder?: string;
  /** The edits for the value; `null` = the value is not usable yet. */
  build: (value: string) => SpecEdit[] | null;
}

/** A rule edit started from the chart: the component, a title, and the edits (or the
 *  question whose answer gives them). */
export interface SpecDraft {
  component: string;
  title: string;
  edits?: SpecEdit[];
  ask?: SpecAsk;
  /** Called when the dialog closes without Apply (a dropped card snaps back). */
  onCancel?: () => void;
}

/** A card dropped in another band of the schematic: set its `layer` (a reviewed diff). */
export function layerDraft(folder: string, layer: string, onCancel: () => void): SpecDraft {
  return { component: folder, title: `Move ${folder} to layer ${layer}`, edits: [{ kind: 'set_layer', layer }], onCancel };
}

/** `this edit adds 2 findings · removes 1`, or that it changes no finding. */
export function previewText(preview: Pick<SpecPreview, 'added' | 'removed'>): string {
  const n = (count: number) => `${count} finding${count === 1 ? '' : 's'}`;
  const parts = [preview.added.length && `adds ${n(preview.added.length)}`, preview.removed.length && `removes ${n(preview.removed.length)}`].filter(Boolean);
  return parts.length ? `This edit ${parts.join(' · ')}.` : 'This edit adds and removes no finding.';
}

/** `C0004 a → b: message` for one finding of the preview. */
export function findingLine(f: PreviewFinding): string {
  const where = [f.component, f.target].filter(Boolean).join(' → ');
  return `${f.code}${where ? ` ${where}` : ''}: ${f.message}`;
}

/** The comma list of an `effects` answer: `none` or empty gives `effects none`. */
export function effectsList(value: string): string[] {
  const names = value.split(',').map((s) => s.trim()).filter(Boolean);
  return names.length === 1 && names[0] === 'none' ? [] : names;
}

/** The card actions of a component: forbid a dependency, set the layer, set the effects.
 *  `listed`: folders its spec already names in `uses` or `never` (not offered to forbid). */
export function cardDrafts(
  folder: string,
  others: readonly string[],
  layers: readonly string[],
  listed: readonly string[] = [],
): { label: string; draft: SpecDraft }[] {
  return [
    {
      label: 'Forbid dependency on…',
      draft: {
        component: folder,
        title: `Forbid a dependency of ${folder}`,
        ask: {
          label: 'Never depend on',
          choices: others.filter((o) => o !== folder && !listed.includes(o)).map((o) => ({ value: o, label: o })),
          build: (target) => (target ? [{ kind: 'add_never', target }] : null),
        },
      },
    },
    {
      label: 'Set layer…',
      draft: {
        component: folder,
        title: `Set the layer of ${folder}`,
        ask: {
          label: 'Layer',
          choices: [...layers.map((l) => ({ value: l, label: l })), { value: '-', label: '(no own layer: inherit)' }],
          build: (layer) => (layer ? [{ kind: 'set_layer', layer: layer === '-' ? null : layer }] : null),
        },
      },
    },
    {
      label: 'Set effects…',
      draft: {
        component: folder,
        title: `Set the effects of ${folder}`,
        ask: {
          label: 'Effects (`none`, or a comma list such as `fs, net`)',
          placeholder: 'none',
          build: (value) => (value.trim() ? [{ kind: 'set_effects', effects: effectsList(value) }] : null),
        },
      },
    },
  ];
}

/** Codes an `allow` can cover on a dependency edge. */
const EDGE_ALLOW = new Set(['C0004', 'C0010', 'C0019', 'C0024']);

/** The rule actions of a check edge between two components: declare it with `uses` (an
 *  undeclared dependency), or allow its finding with a reason. */
export function edgeDrafts(from: string, to: string, codes: readonly string[]): { label: string; draft: SpecDraft }[] {
  const out: { label: string; draft: SpecDraft }[] = [];
  if (codes.includes('C0004')) {
    out.push({ label: 'Declare (uses)', draft: { component: from, title: `Declare that ${from} uses ${to}`, edits: [{ kind: 'add_uses', target: to }] } });
  }
  for (const code of codes.filter((c) => EDGE_ALLOW.has(c))) {
    out.push({
      label: `Allow ${code} with reason…`,
      draft: {
        component: from,
        title: `Allow ${code} from ${from} to ${to}`,
        ask: {
          label: 'Reason (the `allow` says why the exception is fine for now)',
          placeholder: 'moving out in #123',
          build: (reason) => (reason.trim() ? [{ kind: 'add_allow', code, target: to, reason: reason.trim() }] : null),
        },
      },
    });
  }
  return out;
}

/** `holds` → `unverified` (asks why) and `unverified` → `holds` (asks for the test). */
export function statementDraft(claim: { kind: string; component: string; label: string }): { label: string; draft: SpecDraft } | null {
  const text = statementText(claim.label);
  if (text === null) return null;
  if (claim.kind === 'holds') {
    return {
      label: 'Mark unverified…',
      draft: {
        component: claim.component,
        title: `Mark "${text}" unverified`,
        ask: { label: 'Reason', build: (reason) => (reason.trim() ? [{ kind: 'to_unverified', text, reason: reason.trim() }] : null) },
      },
    };
  }
  if (claim.kind === 'unverified') {
    return {
      label: 'Prove with a test…',
      draft: {
        component: claim.component,
        title: `Prove "${text}"`,
        ask: {
          label: 'Test (`<folder>.<path::test>` or `<file> "<title>"`)',
          build: (test) => (test.trim() ? [{ kind: 'to_holds', text, by: [test.trim()] }] : null),
        },
      },
    };
  }
  return null;
}

/** The statement text of a `holds "…"` / `unverified "…"` claim label; `null` for others. */
export function statementText(label: string): string | null {
  const m = /^(?:holds|unverified)\s+"((?:[^"\\]|\\.)*)"/.exec(label);
  return m ? m[1]!.replace(/\\(["\\])/g, '$1') : null;
}

/** `Expose` for a C0019 finding: the symbol its help names, added to `expose` of the
 *  component that owns it. */
export function exposeDraft(d: { target: string | null; help: string | null }): SpecDraft | null {
  const name = /add `([^`]+)` to `expose`/.exec(d.help ?? '')?.[1];
  if (!d.target || !name) return null;
  return { component: d.target, title: `Expose ${name} of ${d.target}`, edits: [{ kind: 'add_expose', name }] };
}

/** The rule edits of a check edge between two visible cards (see `edgeDrafts`). A rolled-up
 *  edge with one component pair edits that pair; else the two cards. */
export function overlayDrafts(
  overlay: readonly { from: string; to: string; codes: readonly string[]; pairs: readonly string[] }[],
  from: string | undefined,
  to: string | undefined,
): { label: string; draft: SpecDraft }[] {
  const edge = overlay.find((o) => o.from === from && o.to === to);
  if (!edge) return [];
  const [a, b] = edge.pairs.length === 1 ? (edge.pairs[0]!.split(' → ') as [string, string]) : [edge.from, edge.to];
  return edgeDrafts(a, b, edge.codes);
}

/** Context-menu rows for drafts; `open` shows the dialog. */
export function draftItems(drafts: readonly { label: string; draft: SpecDraft }[], open: (draft: SpecDraft) => void): { label: string; onSelect: () => void }[] {
  return drafts.map((d) => ({ label: d.label, onSelect: () => open(d.draft) }));
}

/** The folders a component's spec names in `uses` or `never` (from the check's intents). */
export function specListed(intents: readonly { component: string; uses: string[]; never: string[] }[] | undefined, folder: string): string[] {
  const own = intents?.find((i) => i.component === folder);
  return own ? [...own.uses, ...own.never] : [];
}
