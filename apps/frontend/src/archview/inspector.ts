/** `L2 · Orchestration`: the layer of a component as the inspector head writes it, from
 *  its position in the root `layers` order (0 = top); `null` when it has no layer. */
export function layerTag(index: number | null, order: readonly string[]): string | null {
  if (index === null || index < 0 || index >= order.length) return null;
  const name = order[index]!;
  return `L${index + 1} · ${name.charAt(0).toUpperCase()}${name.slice(1)}`;
}

/** `7 of 9 items covered`. */
export function coveredLine(covered: number, total: number): string {
  return `${covered} of ${total} item${total === 1 ? '' : 's'} covered`;
}
