import { Handle, Position, type NodeProps } from '@xyflow/react';

export interface BriefNodeData {
  title: string;
  folder: string;
  oneLiner: string;
  kind: string;
  line: number | null;
  language: string | null;
  status: 'draft' | 'approved' | 'locked';
  hasAgentsMd: boolean;
  hasConnorFile: boolean;
  childCount: number;
  commentCount: number;
  impacted: boolean;
  /** `connor check` findings for this node (violations overlay); 0 when off. */
  findings: number;
  /** Change heat 0..1 (0 = none / off). */
  heat: number;
  /** New since the compared base revision. */
  added: boolean;
  /** Part of the declared flow drawn on the chart. */
  inFlow: boolean;
  /** The selected node depends on this one (focus). */
  upstream: boolean;
  /** On the highlighted route. */
  onRoute: boolean;
  direction: 'DOWN' | 'RIGHT';
  onDrillIn?: () => void;
  [key: string]: unknown;
}

const GLYPHS: Record<string, string> = {
  folder: '▸',
  file: '▤',
  fn: 'ƒ',
  struct: '◆',
  enum: '◇',
  trait: '◇',
  impl: '⟡',
  type: '⌗',
  const: '∎',
  static: '∎',
  macro: '§',
  mod: '▸',
  class: '◆',
  method: 'ƒ',
  field: '·',
  item: '·',
};

function glyphFor(kind: string): string {
  if (kind === 'folder' || kind === 'file') return GLYPHS[kind] ?? '▸';
  return GLYPHS[kind] ?? '◇';
}

export function BriefNode({ id, data, selected }: NodeProps) {
  const d = data as unknown as BriefNodeData;
  const isFolder = d.kind === 'folder';
  const isFile = d.kind === 'file';
  const isSymbol = !isFolder && !isFile;
  const targetPos = d.direction === 'RIGHT' ? Position.Left : Position.Top;
  const sourcePos = d.direction === 'RIGHT' ? Position.Right : Position.Bottom;
  const drillable = (isFolder || isFile) && d.onDrillIn !== undefined;

  return (
    <div
      style={d.heat > 0 ? { boxShadow: `inset 0 0 0 999px rgba(240, 120, 60, ${(0.08 + d.heat * 0.32).toFixed(2)})` } : undefined}
      className={`brief-node kind-${isSymbol ? 'symbol' : d.kind}${selected ? ' selected' : ''}${d.impacted ? ' impacted' : ''}${d.inFlow ? ' in-flow' : ''}${d.upstream ? ' upstream' : ''}${d.onRoute ? ' on-route' : ''}${d.added ? ' diff-added' : ''}${d.status === 'locked' ? ' locked' : ''}`}
    >
      <Handle type="target" position={targetPos} />
      <div className="brief-head">
        <span className={`node-glyph${isFolder ? ' folder' : ''}`}>{glyphFor(d.kind)}</span>
        <h4 title={d.title}>{d.title}</h4>
        {isSymbol && d.line !== null && <span className="brief-line">:{d.line}</span>}
        {d.commentCount > 0 && <span className="brief-count">{d.commentCount}</span>}
        {d.findings > 0 && (
          <span className="brief-findings" title="connor check findings in this component">
            ⚠ {d.findings}
          </span>
        )}
      </div>

      {isFolder && <div className="folder-tag">{d.folder}</div>}
      {!isSymbol && <p>{d.oneLiner}</p>}
      {isSymbol && <p className="signature">{d.oneLiner}</p>}

      <div className="meta">
        {drillable && (
          <button
            className="linkish"
            title={isFile ? 'Open definitions' : 'Drill into this folder'}
            onClick={(e) => {
              e.stopPropagation();
              d.onDrillIn?.();
            }}
          >
            {isFile
              ? '↘ symbols'
              : `↘ ${d.childCount > 0 ? `${d.childCount} ` : ''}items`}
          </button>
        )}
        {d.hasAgentsMd && <span className="pill on">AGENTS.md</span>}
        {d.hasConnorFile && <span className="pill on">.connor</span>}
        {isSymbol && d.language !== null && <span className="pill">{d.language}</span>}
      </div>
      <Handle type="source" position={sourcePos} />
    </div>
  );
}
