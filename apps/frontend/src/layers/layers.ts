import { visibleOwner } from '../chart/chartView.js';
import type { CheckDiagnostic, SpecView } from '../api/types.js';

/** The root `layers` order and each component's own `layer`, from the check's specs. */
export interface LayerModel {
  /** Layer names from top to bottom. */
  order: string[];
  /** Component folder to its own `layer`. */
  own: Map<string, string>;
}

export function layerModel(specs: readonly Pick<SpecView, 'component' | 'layer' | 'layers'>[]): LayerModel {
  const root = specs.find((s) => s.component === '.');
  return {
    order: (root?.layers ?? []).map((l) => l.name),
    own: new Map(specs.flatMap((s) => (s.layer ? [[s.component, s.layer.name] as const] : []))),
  };
}

/** True when the specs give a layer order and at least one component a known layer. */
export function hasLayers(model: LayerModel): boolean {
  return model.order.length > 0 && [...model.own.values()].some((l) => model.order.includes(l));
}

/** Position (0 = top) of the layer of `folder`: its own `layer`, else the one of the
 *  deepest component above it. `null` when it has none or the name is not in `layers`. */
export function layerIndex(model: LayerModel, folder: string): number | null {
  const best = visibleOwner(folder, [...model.own.keys()]);
  if (best === null) return null;
  const at = model.order.indexOf(model.own.get(best)!);
  return at < 0 ? null : at;
}

/** ELK partition per node id: its layer index; nodes with no layer go below the last. */
export function layerPartitions(
  nodes: readonly { id: string; folder: string }[],
  model: LayerModel,
): Map<string, number> {
  return new Map(nodes.map((n) => [n.id, layerIndex(model, n.folder) ?? model.order.length]));
}

/** Edges that break a layer or tag rule, as `connor check` reports them (C0024), between
 *  visible node ids. A C0024 that an `allow` covers is not a finding, so it is not here:
 *  the chart follows the check and never derives upward edges itself. */
export function layerBreaks(
  diagnostics: readonly Pick<CheckDiagnostic, 'code' | 'component' | 'target'>[],
  nodes: readonly { id: string; folder: string }[],
): Set<string> {
  const folders = nodes.map((n) => n.folder);
  const idOf = new Map(nodes.map((n) => [n.folder, n.id]));
  const out = new Set<string>();
  for (const d of diagnostics) {
    if (d.code !== 'C0024' || !d.component || !d.target) continue;
    const from = visibleOwner(d.component, folders);
    const to = visibleOwner(d.target, folders);
    if (from && to && from !== to) out.add(`${idOf.get(from)}→${idOf.get(to)}`);
  }
  return out;
}
