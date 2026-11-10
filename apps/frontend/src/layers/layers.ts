import { visibleOwner } from '../chart/chartView.js';
import type { FlowEdge, SpecView } from '../api/types.js';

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

/** Edges that go up: from a lower layer to a higher one (both known). Only resolved code
 *  edges count, as in `connor check`: not import-name or HTTP text matches. */
export function upwardEdges(
  edges: readonly Pick<FlowEdge, 'from' | 'to' | 'kind' | 'inferred'>[],
  partitions: ReadonlyMap<string, number>,
  layers: number,
): Set<string> {
  const out = new Set<string>();
  for (const e of edges) {
    if ((e.kind !== 'data-flow' && e.kind !== 'dependency') || e.inferred) continue;
    const from = partitions.get(e.from);
    const to = partitions.get(e.to);
    if (from === undefined || to === undefined || from >= layers || to >= layers) continue;
    if (to < from) out.add(`${e.from}→${e.to}`);
  }
  return out;
}
