import { evidencePath, groupEvidence, type Evidence, type EvidenceGroup } from './chartView.js';

interface Props {
  evidence: readonly Evidence[];
  /** Folder of the inspected component. */
  folder: string;
  folderOf: (id: string) => string | undefined;
  titleOf: (id: string) => string;
  onOpen: (file: string, line: number) => void;
}

function Rows({ group, folder, titleOf, onOpen }: { group: EvidenceGroup } & Pick<Props, 'folder' | 'titleOf' | 'onOpen'>) {
  return (
    <ul className="evidence-rows">
      {group.items.map((ev) => (
        <li key={`${ev.file}:${ev.line}:${ev.to}`}>
          <button className="evidence-row" title={`${ev.file}${ev.line !== null ? `:${ev.line}` : ''}`} onClick={() => onOpen(ev.file, ev.line ?? 1)}>
            <span className="evidence-target">
              {titleOf(ev.to)}
              {!ev.label.startsWith('cargo:') && ev.label && <small> {ev.label}</small>}
            </span>
            <span className="evidence-where">
              {evidencePath(ev.file, folder)}
              {ev.line !== null ? `:${ev.line}` : ''}
            </span>
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Evidence of a component, grouped by what each link is. */
export function EvidenceGroups({ evidence, folder, folderOf, titleOf, onOpen }: Props) {
  return (
    <div className="evidence-groups">
      {groupEvidence(evidence, folder, folderOf).map((group) =>
        group.collapsed ? (
          <details key={group.title} className="evidence-group">
            <summary>
              {group.title} <em>{group.items.length}</em>
            </summary>
            <Rows group={group} folder={folder} titleOf={titleOf} onOpen={onOpen} />
          </details>
        ) : (
          <div key={group.title} className="evidence-group">
            <h5>
              {group.title} <em>{group.items.length}</em>
            </h5>
            <Rows group={group} folder={folder} titleOf={titleOf} onOpen={onOpen} />
          </div>
        ),
      )}
    </div>
  );
}
