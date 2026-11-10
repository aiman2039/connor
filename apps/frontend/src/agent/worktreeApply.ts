import type { ApplyMethod, ApplyPreview } from '../api/types.js';

/** The methods in the order the row shows them. */
export const APPLY_METHODS: readonly ApplyMethod[] = ['fast-forward', 'merge', 'cherry-pick'];

export function applyMethodLabel(method: ApplyMethod): string {
  switch (method) {
    case 'fast-forward':
      return 'Fast-forward';
    case 'merge':
      return 'Merge';
    case 'cherry-pick':
      return 'Cherry-pick';
  }
}

/** The confirm is possible: nothing blocks it now. */
export function canConfirmApply(preview: ApplyPreview): boolean {
  return preview.blockers.length === 0 && preview.methods.includes(preview.method);
}

/** `POST …/apply` body: the confirm repeats what the preview showed. */
export function applyBody(preview: ApplyPreview, removeWorktree: boolean) {
  return { method: preview.method, tip: preview.tip, target: preview.target, removeWorktree };
}
