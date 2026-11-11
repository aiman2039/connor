import type { ReactNode } from 'react';

import { PathIcon } from '../files/TreeIcon.js';
import type { CardStatus } from './cardStatus.js';
import { coveredLine } from './inspector.js';

/** The top of the inspector for one card: icon, name, layer (or path) and a status pill. */
export function InspectorHead({
  title,
  folderIcon,
  iconPath,
  icon,
  layer,
  path,
  status,
  pill,
}: {
  title: string;
  /** A folder icon for a component, a file icon otherwise. */
  folderIcon: boolean;
  /** The folder or file the icon is picked by (the file tree's icons, #820). */
  iconPath: string;
  /** The spec's `icon <name>` (#824), over the folder icon. */
  icon?: string;
  /** `L2 · Orchestration`, or `null` when the card has no layer. */
  layer: string | null;
  path: string;
  /** The status of a component; `null` for a file or a symbol (then `pill` is shown). */
  status: CardStatus | null;
  pill: { text: string; className: string };
}) {
  return (
    <div className="inspector-head arch-head">
      <span className="arch-head-icon">
        <PathIcon path={iconPath} folder={folderIcon} size={20} icon={icon} />
      </span>
      <div className="arch-head-text">
        <h3>{title}</h3>
        {layer && <span className="arch-layer">{layer}</span>}
        <span className="mono">{path}</span>
      </div>
      {status ? (
        <span className={`status arch-pill is-${status.key}`} title={status.title}>
          {status.glyph} {status.label}
        </span>
      ) : (
        <span className={`status ${pill.className}`}>{pill.text}</span>
      )}
    </div>
  );
}

/** A block of the inspector with its heading. */
export function ArchBlock({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <div className="inspector-section arch-block">
      <h4>
        {title}
        {aside}
      </h4>
      {children}
    </div>
  );
}

/** One item a coverage rule does not cover, in words, and where to look. */
export interface UncoveredItem {
  key: string;
  text: string;
  file: string;
  line: number | null;
}

/** `Spec coverage`: percent, bar, `x of y items covered` and the items not covered.
 *  `coverage` is `null` when no check ran or no rule counts the component. */
export function SpecCoverage({
  coverage,
  checked,
  onOpen,
}: {
  coverage: { covered: number; total: number; percent: number; items: UncoveredItem[] } | null;
  /** A check ran (else the block says how to get the numbers). */
  checked: boolean;
  onOpen: (file: string, line: number) => void;
}) {
  if (!coverage) {
    return (
      <ArchBlock title="Spec coverage">
        <p className="muted">{checked ? 'No coverage rule counts this component.' : 'Run a check to see the spec coverage.'}</p>
      </ArchBlock>
    );
  }
  return (
    <ArchBlock title="Spec coverage" aside={<span className="arch-coverage-pct">{coverage.percent}%</span>}>
      <span className="arch-bar" role="meter" aria-valuemin={0} aria-valuemax={100} aria-valuenow={coverage.percent}>
        <span style={{ width: `${coverage.percent}%` }} />
      </span>
      <p className="muted">
        {coveredLine(coverage.covered, coverage.total)}
        {coverage.items.length > 0 ? '. Not covered:' : ''}
      </p>
      {coverage.items.length > 0 && (
        <ul className="arch-uncovered">
          {coverage.items.map((item) => (
            <li key={item.key}>
              <button className="linkish" title={`${item.file}${item.line ? `:${item.line}` : ''}`} onClick={() => onOpen(item.file, item.line ?? 1)}>
                {item.text}
              </button>
            </li>
          ))}
        </ul>
      )}
    </ArchBlock>
  );
}

/** One code call behind an edge: its label and where it is. */
export interface EdgeCall {
  label: string;
  file: string;
  line: number | null;
}

/** The calls behind an edge not in the spec (`Show calls`), from the edge evidence. */
export function EdgeCalls({ labels, calls, onOpen }: { labels: readonly string[]; calls: readonly EdgeCall[]; onOpen: (file: string, line: number) => void }) {
  if (labels.length === 0 && calls.length === 0) return <p className="muted arch-calls">No call evidence on this edge.</p>;
  return (
    <ul className="arch-calls">
      {calls.map((c, i) => (
        <li key={`${c.file}:${c.line}:${i}`}>
          <span>{c.label}</span>{' '}
          <button className="linkish mono" onClick={() => onOpen(c.file, c.line ?? 1)}>
            {c.file}
            {c.line !== null ? `:${c.line}` : ''}
          </button>
        </li>
      ))}
      {calls.length === 0 && labels.map((l) => <li key={l} className="mono">{l}</li>)}
    </ul>
  );
}
