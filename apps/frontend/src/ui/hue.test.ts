import { describe, expect, it } from 'vitest';

import { HUES, componentHues, hueOf } from './hue.js';

describe('component hues', () => {
  it('gives each component its own hue in folder order, none to the repo root', () => {
    const hues = componentHues(['scripts', 'apps/cli', '.', 'apps/backend', 'apps/cli']);
    expect([...hues]).toEqual([
      ['apps/backend', HUES[0]],
      ['apps/cli', HUES[1]],
      ['scripts', HUES[2]],
    ]);
  });

  it('colors a path with the deepest component that holds it', () => {
    const hues = componentHues(['apps/backend', 'apps/backend/src/scip', 'apps/cli']);
    expect(hueOf('apps/backend/src/routes', hues)).toBe(hues.get('apps/backend'));
    expect(hueOf('apps/backend/src/scip/cache.rs', hues)).toBe(hues.get('apps/backend/src/scip'));
    expect(hueOf('./apps/cli/', hues)).toBe(hues.get('apps/cli'));
    expect(hueOf('apps/cli-extra', hues)).toBeNull();
    expect(hueOf('.', hues)).toBeNull();
  });
});
