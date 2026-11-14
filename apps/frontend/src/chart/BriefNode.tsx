import { Handle, Position, useStore, type NodeProps } from '@xyflow/react';
import type { CSSProperties } from 'react';
import { Icon } from '../ui/Icon.js';
import { useUiMode } from '../ui/uiMode.js';
import { pinPathFor, startPinDrag } from '../api/pinDrag.js';
import { META_FILE } from '../files/componentFiles.js';
import { PathIcon } from '../files/TreeIcon.js';
import { EXTERNAL_KIND, OWN_FILES_KIND, hasSymbols } from './componentLevel.js';
import type { StatementCount } from './claims.js';
import { Sparkline } from './Sparkline.js';
import type { TrendSeries } from './trend.js';
import { findingsTitle } from './chartView.js';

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
  /** Codes of the `connor check` findings in this node (violations overlay); empty when off. */
  findings: string[];
  /** The component's `holds` statements (violations overlay); absent when off or none. */
  statements?: StatementCount;
  /** Change heat 0..1 (0 = none / off). */
  heat: number;
  /** Findings per commit, oldest first (History: Trend); absent when off or none. */
  trend?: TrendSeries;
  /** New since the compared base revision. */
  added: boolean;
  /** Part of the declared flow drawn on the chart. */
  inFlow: boolean;
  /** Boundaries: the selected card's spec says `never` (`direct`: `never direct`) this
   *  card, or this card's spec says `never` the selected card (`for`). */
  boundary?: BoundaryMark;
  /** Spec coverage: the component's spec has no `never` line (violations overlay). */
  noBoundary?: boolean;
  /** Thread overlay: holds the thread's scope, has files its worktree changed, or both. */
  thread?: 'scope' | 'touched' | 'both';
  /** Plan overlay: the plan steps that touch this card, whether it holds the thread's
   *  scope, and whether a plan file under it is outside that scope. */
  plan?: { steps: number[]; selected: number | null; scope: boolean; outside: boolean };
  /** The selected node depends on this one (focus). */
  upstream: boolean;
  /** On the highlighted route. */
  onRoute: boolean;
  /** The code facts changed since the description was reviewed. */
  stale: boolean;
  staleReason: string | null;
  /** Approved, and the code facts match the approval. */
  reviewed?: boolean;
  /** Faded by an overlay (Stale: not stale). */
  dimmed: boolean;
  direction: 'DOWN' | 'RIGHT';
  /** `auto`: title only when zoomed out; `full`: always the whole card; `names`: always the title. */
  detail?: NodeDetail;
  onDrillIn?: () => void;
  /** Dense level: a small fixed-size card (title and fan-in / fan-out), see `density.ts`. */
  dense?: boolean;
  /** Dense level, widely used card: how many undeclared edges into it are drawn on focus
   *  only (`hubFanIn`); 0 or absent for other cards. */
  hubIn?: number;
  /** The component's spec says `shared` (#723): `hubIn` counts all its incoming edges,
   *  declared or not, and they are drawn on focus only. */
  shared?: boolean;
  /** The size the layout reserved for this card. */
  cardSize?: { width: number; height: number };
  /** Schematic: the card's rules (`service · uses 6 · never 3`), shown instead of the
   *  file pills. */
  rules?: string;
  /** Nodes with an edge to this one, and nodes this one has an edge to. */
  fanIn?: number;
  fanOut?: number;
  /** Components view: the status line (`● Approved · 92%`), its color key and tooltip;
   *  the card then also shows its one-line purpose. */
  face?: { key: string; text: string; title: string; plain?: string };
  /** The spec's `icon <name>` (#824); the folder icon when absent. */
  icon?: string;
  /** The component's hue (`componentHues`): the icon tile's color. */
  hue?: string;
  [key: string]: unknown;
}

const GLYPHS: Record<string, string> = {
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

/** Folders and files take the file tree's icons and folder colours (#820). */
function glyphFor(kind: string, path: string, icon?: string) {
  if (kind === 'folder') return <PathIcon path={path} folder size={14} icon={icon} />;
  if (kind === 'file') return <PathIcon path={path} folder={false} size={14} />;
  if (kind === 'mod') return <Icon name="folder" size={13} />;
  if (kind === OWN_FILES_KIND) return <Icon name="file" size={13} />;
  if (kind === EXTERNAL_KIND) return '↗';
  return GLYPHS[kind] ?? '◇';
}

export type NodeDetail = 'auto' | 'full' | 'names';

export type BoundaryMark = 'never' | 'direct' | 'for';

const BOUNDARY_BADGE: Record<BoundaryMark, { text: string; title: string }> = {
  never: { text: 'never', title: 'The selected component never reaches this one, also through others (proven `never`)' },
  direct: { text: 'never direct', title: 'The selected component never depends on this one directly (proven `never direct`)' },
  for: { text: 'never →', title: "This component's spec says it never reaches the selected one (proven `never`)" },
};

/** In `auto`, below this zoom a node shows only its title, scaled up so it stays readable. */
const COMPACT_ZOOM = 0.6;

/** Title scale for a zoom level: 1 = full card; above 1 = title only, enlarged by that factor. */
export function titleScale(zoom: number, detail: NodeDetail = 'auto'): number {
  if (detail === 'full') return 1;
  const grow = Math.min(2, Math.round((COMPACT_ZOOM / zoom) * 4) / 4);
  if (detail === 'names') return Math.max(1.25, grow);
  return zoom >= COMPACT_ZOOM ? 1 : Math.max(1.25, grow);
}

export function BriefNode({ id, data, selected }: NodeProps) {
  const d = data as unknown as BriefNodeData;
  const { mode } = useUiMode();
  const isFolder = d.kind === 'folder';
  const isFile = d.kind === 'file';
  // Components-mode drill levels: the own-files group and stubs for outside components.
  const isGroup = d.kind === OWN_FILES_KIND || d.kind === EXTERNAL_KIND;
  const isSymbol = !isFolder && !isFile && !isGroup;
  const symbolFile = isFile && hasSymbols(d.folder);
  const targetPos = d.direction === 'RIGHT' ? Position.Left : Position.Top;
  const sourcePos = d.direction === 'RIGHT' ? Position.Right : Position.Bottom;
  const drillable = (isFolder || isFile || isGroup) && d.onDrillIn !== undefined;
  // Bucketed so nodes re-render only when the scale step changes, not on every zoom frame.
  const scale = useStore((s) => (d.dense ? 1 : titleScale(s.transform[2], d.detail)));
  const compact = scale > 1;
  const face = isFolder && !compact ? d.face : undefined;
  // A card too low for three lines keeps its name and status.
  const roomy = !d.cardSize || d.cardSize.height >= 72;
  // The glyph of a folder or file card drags the card onto an agent thread as a pin (#728).
  const pinPath = isFolder || isFile ? pinPathFor(d.folder, isFile ? 'file' : 'component') : null;
  const pinHandle = pinPath
    ? {
        draggable: true,
        title: `Drag onto an agent thread to pin ${pinPath}`,
        onDragStart: (e: React.DragEvent) => startPinDrag(e.dataTransfer, pinPath),
      }
    : undefined;

  return (
    <div
      style={{
        ...(d.heat > 0 ? { boxShadow: `inset 0 0 0 999px rgba(240, 120, 60, ${(0.08 + d.heat * 0.32).toFixed(2)})` } : {}),
        ...(d.cardSize ? { width: d.cardSize.width, height: d.cardSize.height, overflow: 'hidden' } : {}),
      }}
      className={`brief-node${d.dense ? ' dense' : compact ? ' compact' : ''}${d.cardSize && d.cardSize.height < 50 ? ' tight' : ''}${face ? ' face' : ''} kind-${isSymbol ? 'symbol' : d.kind}${selected ? ' selected' : ''}${d.impacted ? ' impacted' : ''}${d.inFlow ? ' in-flow' : ''}${d.thread ? ` thread-${d.thread}` : ''}${d.plan?.scope ? ' plan-scope' : ''}${d.plan && d.plan.steps.length > 0 ? (d.plan.outside ? ' plan-outside' : ' plan-touched') : ''}${d.upstream ? ' upstream' : ''}${d.onRoute ? ' on-route' : ''}${d.added ? ' diff-added' : ''}${d.status === 'locked' ? ' locked' : ''}${d.dimmed ? ' dimmed' : ''}${d.boundary ? ` boundary-${d.boundary}` : ''}`}
    >
      <Handle type="target" position={targetPos} />
      {face && (
        <span className="face-icon nodrag pin-drag" style={d.hue ? ({ '--hue': d.hue } as CSSProperties) : undefined} {...pinHandle}>
          {glyphFor(d.kind, d.folder, d.icon)}
        </span>
      )}
      <div className="brief-head">
        <span className={`node-glyph${isFolder ? ' folder' : ''}${pinHandle ? ' nodrag pin-drag' : ''}`} {...pinHandle}>
          {glyphFor(d.kind, d.folder, d.icon)}
        </span>
        <h4 title={face && d.folder !== d.title ? `${d.title} · ${d.folder}` : d.title} style={compact ? { fontSize: `${13 * scale}px` } : undefined}>
          {d.title}
        </h4>
        {isSymbol && d.line !== null && <span className="brief-line">:{d.line}</span>}
        {d.plan && d.plan.steps.length > 0 && (
          <span className="brief-plan" title={`Plan step${d.plan.steps.length === 1 ? '' : 's'} ${d.plan.steps.join(', ')}${d.plan.outside ? ': outside the thread scope' : ''}`}>
            {d.plan.steps.map((step) => (
              <span key={step} className={`plan-step${d.plan?.selected === step ? ' on' : d.plan?.selected != null ? ' off' : ''}`}>
                {step}
              </span>
            ))}
          </span>
        )}
        {d.commentCount > 0 && <span className="brief-count">{d.commentCount}</span>}
        {d.findings.length > 0 && (
          <span className="brief-findings" title={findingsTitle(d.findings)}>
            ⚠ {d.findings.length}
          </span>
        )}
        {d.shared && (
          <span className="brief-hub brief-shared" title={`Shared: any component may use it without a \`uses\` entry. ${d.hubIn ?? 0} ${d.hubIn === 1 ? 'edge' : 'edges'} into it show when you point at or select a card`}>
            shared{(d.hubIn ?? 0) > 0 ? ` ⇢${d.hubIn}` : ''}
          </span>
        )}
        {!d.shared && (d.hubIn ?? 0) > 0 && (
          <span className="brief-hub" title={`Widely used: ${d.hubIn} undeclared ${d.hubIn === 1 ? 'edge' : 'edges'} into it show when you point at or select a card`}>
            ⇢{d.hubIn}
          </span>
        )}
        {d.statements && !d.dense && (
          <span
            className={`brief-holds${d.statements.violated > 0 ? ' violated' : d.statements.proven === d.statements.total ? ' proven' : ''}`}
            title={`holds: ${d.statements.proven} of ${d.statements.total} statements proven${d.statements.violated > 0 ? `, ${d.statements.violated} violated` : ''}`}
          >
            holds {d.statements.proven}/{d.statements.total}
          </span>
        )}
        {d.boundary && (
          <span className={`brief-boundary ${d.boundary}`} title={BOUNDARY_BADGE[d.boundary].title}>
            {/* Small cards keep room for the title: the muted mark is one glyph. */}
            {d.dense && (d.boundary === 'for' || face) ? '⊘' : BOUNDARY_BADGE[d.boundary].text}
          </span>
        )}
        {d.noBoundary && !d.dense && (
          <span className="brief-boundary missing" title="Spec coverage: no `never` line, so the spec says nothing this component must not use">
            no boundary
          </span>
        )}
        {d.trend && !compact && <Sparkline values={d.trend} />}
        {d.stale && !face && (
          <span className="brief-stale" title={`Description may be out of date: ${d.staleReason ?? 'facts changed'}`}>
            stale
          </span>
        )}
        {d.reviewed && !face && (
          <span className="brief-reviewed" title="Approved; the code facts match the approval">
            ✓
          </span>
        )}
      </div>

      {face && d.dense && roomy && <p className="brief-purpose" title={d.oneLiner}>{d.oneLiner}</p>}
      {d.dense && !face && (
        <div className="dense-degree" title={d.rules ?? `${d.fanIn ?? 0} in, ${d.fanOut ?? 0} out`}>
          <span>{d.rules ?? `${d.fanOut ?? 0} out · ${d.fanIn ?? 0} in`}</span>
          {d.kind === EXTERNAL_KIND && <span>outside</span>}
          {d.kind === OWN_FILES_KIND && <span>{d.childCount} files</span>}
        </div>
      )}
      {/* A component card names its folder in the title's tooltip: title, purpose, one meta row. */}
      {!compact && !d.dense && !face && (isFolder || d.kind === EXTERNAL_KIND) && <div className="folder-tag">{d.folder}</div>}
      {!compact && !d.dense && !isSymbol && <p>{d.oneLiner}</p>}
      {!compact && !d.dense && isSymbol && <p className="signature">{d.oneLiner}</p>}
      {face && !(!compact && !d.dense) && (
        <div className={`brief-status is-${face.key}`} title={d.rules ? `${face.title} · ${d.rules}` : face.title}>
          {mode === 'simple' && face.plain ? face.plain : face.text}
        </div>
      )}

      {!compact && !d.dense && <div className="meta">
        {face && (
          <span className={`brief-status is-${face.key}`} title={[d.rules ? `${face.title} · ${d.rules}` : face.title, d.hasAgentsMd && 'has AGENTS.md', d.hasConnorFile && `has ${META_FILE}`].filter(Boolean).join(' · ')}>
            {mode === 'simple' && face.plain ? face.plain : face.text}
          </span>
        )}
        {drillable && (
          <button
            className="linkish"
            title={isFile ? (symbolFile ? 'Open definitions' : 'Open file') : d.kind === EXTERNAL_KIND ? 'Go to this component' : 'Drill into this folder'}
            onClick={(e) => {
              e.stopPropagation();
              d.onDrillIn?.();
            }}
          >
            <Icon name="drill" size={11} />
            {isFile ? (symbolFile ? 'symbols' : 'open') : d.kind === EXTERNAL_KIND ? 'open' : `${d.childCount > 0 ? `${d.childCount} ` : ''}items`}
          </button>
        )}
        {d.rules ? (
          <span className="pill rules" title="From the spec: layer, tag, `uses` and `never` lines">
            {d.rules}
          </span>
        ) : face ? null : (
          <>
            {d.hasAgentsMd && <span className="pill on">AGENTS.md</span>}
            {d.hasConnorFile && <span className="pill on">{META_FILE}</span>}
          </>
        )}
        {isSymbol && d.language !== null && <span className="pill">{d.language}</span>}
      </div>}
      <Handle type="source" position={sourcePos} />
    </div>
  );
}
