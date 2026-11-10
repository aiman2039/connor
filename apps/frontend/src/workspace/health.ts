import type { HealthState } from './useHealth.js';

/** The class suffix of the health dot and its label: bad, warn, or none. */
export function healthClass(state: HealthState): string {
  if (state === 'down' || state === 'auth' || state === 'model-error') return ' bad';
  return state === 'no-model' ? ' warn' : '';
}

/** The label next to the health dot. */
export function healthText(state: HealthState, answered: boolean): string {
  switch (state) {
    case 'down':
      return 'Server down';
    case 'auth':
      return 'Not signed in';
    case 'no-model':
      return 'No model';
    case 'model-error':
      return 'Model error';
    case 'ok':
      return answered ? 'Model ready' : 'Model set';
    default:
      return 'Checking…';
  }
}

/** The server answers and the session is valid, so server-side badges mean something. */
export function serverReachable(state: HealthState): boolean {
  return state !== 'auth' && state !== 'down';
}

/** The repo button text: the last folder of the workspace root, then ` / branch`. */
export function repoLabel(workspaceRoot: string, branch: string | null | undefined): string {
  const repo = workspaceRoot.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || workspaceRoot;
  return branch ? `${repo} / ${branch}` : repo;
}
