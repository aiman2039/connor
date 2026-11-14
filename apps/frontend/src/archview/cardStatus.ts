import type { FlowNode } from '../api/types.js';

/** Where a component stands for its owner, as the chart card and the inspector show it. */
export type CardStatusKey = 'approved' | 'needs-ok' | 'no-spec';

export interface CardStatus {
  key: CardStatusKey;
  glyph: string;
  label: string;
  /** Why, in words (the tooltip). */
  title: string;
}

/** What a component card shows under its purpose: the status line, its color key and
 *  the tooltip. Plain data, so the chart card needs nothing from here. */
export interface CardFace {
  key: CardStatusKey;
  text: string;
  title: string;
  /** The status in plain words, without the glyph or the coverage (Simple mode). */
  plain: string;
}

/** A status in plain words. */
const PLAIN: Record<CardStatusKey, string> = { approved: 'Reviewed', 'needs-ok': 'Needs your review', 'no-spec': 'Not described yet' };

/** The status of a component: `Approved` only when the owner approved it and the code
 *  facts still match that approval; `No spec` when it has no `.connor.md` block (known
 *  only after a check, so `hasSpec` is `null` before one); else `Needs OK`. */
export function cardStatus(node: Pick<FlowNode, 'status' | 'freshness'>, hasSpec: boolean | null): CardStatus {
  if (hasSpec === false) return { key: 'no-spec', glyph: '◌', label: 'No spec', title: 'This component has no .connor.md spec block' };
  if (node.status === 'approved' && node.freshness.state === 'fresh') {
    return { key: 'approved', glyph: '●', label: 'Approved', title: 'Approved; the code facts match the approval' };
  }
  const title =
    node.freshness.state === 'stale'
      ? `Approved before the code changed: ${node.freshness.reason}`
      : node.status === 'approved'
        ? 'Approved, but never reviewed against the code facts'
        : 'The description is a draft; it waits for your approval';
  return { key: 'needs-ok', glyph: '◐', label: 'Needs OK', title };
}

/** `● Approved · 92%`: the status line of a card; `coverage` is the spec coverage in
 *  percent, `null` when no check ran or no coverage rule counts the component. */
export function cardStatusText(status: CardStatus, coverage: number | null): string {
  return `${status.glyph} ${status.label}${coverage === null ? '' : ` · ${coverage}%`}`;
}

/** The face of a component card. */
export function cardFace(status: CardStatus, coverage: number | null): CardFace {
  const title = coverage === null ? status.title : `${status.title} · spec coverage ${coverage}%`;
  return { key: status.key, text: cardStatusText(status, coverage), title, plain: PLAIN[status.key] };
}
