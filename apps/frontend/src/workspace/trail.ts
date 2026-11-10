import type { FlowEdge, FlowNode, GraphMode } from '../api/types.js';

export type LevelKind = 'root' | 'folder' | 'file';

export interface LevelState {
  path: string;
  kind: LevelKind;
  nodes: FlowNode[];
  edges: FlowEdge[];
}

export interface TrailEntry {
  path: string;
  label: string;
  kind: LevelKind;
  /** Components mode: `own` lists the folder's files that are in no child component. */
  view?: 'own';
}

export const ROOT_TRAIL: TrailEntry = { path: '', label: 'Components', kind: 'root' };

/** One breadcrumb per segment of `path`; `kindOf(isLeaf)` gives each crumb's kind. */
export function pathCrumbs(path: string, kindOf: (isLeaf: boolean) => 'file' | 'folder'): TrailEntry[] {
  const segments = path.split('/');
  return segments.map((segment, index) => ({
    path: segments.slice(0, index + 1).join('/'),
    label: segment,
    kind: kindOf(index === segments.length - 1),
  }));
}

/** The chart footer's first part: `22 of 37 parts · 10 links · apps/backend`. */
export function chartFootText(f: {
  overview: boolean;
  graphMode: GraphMode;
  level: { kind: string; path: string };
  shown: number;
  total: number;
  links: number;
  capped: boolean;
  canShowMore: boolean;
}): string {
  if (!f.overview) return f.level.path;
  const word = f.graphMode === 'functions' ? 'functions' : f.graphMode === 'files' ? 'items' : f.level.kind === 'root' ? 'components' : 'parts';
  const of = f.capped ? ` of ${f.total}` : '';
  const path = f.level.kind === 'root' ? '' : ` · ${f.level.path}`;
  const rest = f.capped && !f.canShowMore ? ' · search finds the rest' : '';
  return `${f.shown}${of} ${word} · ${f.links} links${path}${rest}`;
}
