/// <reference types="node" />
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { COMPONENT_ICONS } from './componentIcons.js';

describe('component icons', () => {
  it('draws exactly the names the backend accepts in `icon <name>`', () => {
    const rust = readFileSync(new URL('../../../backend/src/spec/icons.rs', import.meta.url), 'utf8');
    const list = rust.slice(rust.indexOf('pub const ICONS'), rust.indexOf('];'));
    const names = [...list.matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]);
    expect(names.length).toBeGreaterThan(10);
    expect(Object.keys(COMPONENT_ICONS).sort()).toEqual(names);
  });
});
