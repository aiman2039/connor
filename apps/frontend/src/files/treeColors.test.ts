/// <reference types="node" />
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { StatusIndex, folderTint, statusColor } from './treeColors.js';

describe('folderTint', () => {
  it('tints source icons and gives test and excluded rows a fill', () => {
    expect(folderTint('source')).toEqual({ icon: 'var(--tree-source)' });
    expect(folderTint('test')).toEqual({ icon: 'var(--tree-test)', fill: 'var(--tree-test-fill)' });
    expect(folderTint('excluded')).toEqual({
      icon: 'var(--tree-excluded)',
      fill: 'var(--tree-excluded-fill)',
    });
    expect(folderTint('plain')).toEqual({});
  });

  it('defines the issue colours for dark and light in styles.css', () => {
    const css = readFileSync(new URL('../styles.css', import.meta.url), 'utf8');
    const block = (selector: string) => {
      const start = css.indexOf(`${selector} {`);
      return css.slice(start, css.indexOf('}', start));
    };
    const dark = block(':root');
    const light = block(":root[data-theme='light']");
    for (const [name, value] of [
      ['--tree-source', '#548af7'],
      ['--tree-test', '#57965c'],
      ['--tree-excluded', '#c77d55'],
      ['--tree-test-fill', 'rgba(87, 150, 92, 0.118)'],
      ['--git-added', '#73bd79'],
      ['--git-modified', '#70aeff'],
      ['--git-deleted', '#de6a66'],
      ['--git-untracked', '#e88f89'],
      ['--git-ignored', '#d69a6b'],
    ]) {
      expect(dark).toContain(`${name}: ${value};`);
    }
    for (const [name, value] of [
      ['--tree-source', '#3574f0'],
      ['--tree-test', '#208a3c'],
      ['--tree-excluded', '#e66d17'],
      ['--tree-excluded-fill', 'rgba(230, 109, 23, 0.118)'],
    ]) {
      expect(light).toContain(`${name}: ${value};`);
    }
    for (const status of ['added', 'modified', 'deleted', 'untracked', 'ignored']) {
      expect(light).toContain(`--git-${status}:`);
    }
  });
});

describe('StatusIndex', () => {
  const index = new StatusIndex({
    git: true,
    entries: [
      { path: 'src/a.rs', dir: false, status: 'modified' },
      { path: 'src/new.rs', dir: false, status: 'added' },
      { path: 'tmp', dir: true, status: 'untracked' },
      { path: 'out', dir: true, status: 'ignored' },
    ],
  });

  it('colours a path by its own status with its letter', () => {
    expect(index.of('src/a.rs', false)).toEqual({ status: 'modified', letter: 'M' });
    expect(index.of('src/new.rs', false)).toEqual({ status: 'added', letter: 'A' });
    expect(statusColor('added')).toBe('var(--git-added)');
  });

  it('passes an untracked or ignored folder to what is inside', () => {
    expect(index.of('tmp/x.ts', false)).toEqual({ status: 'untracked', letter: 'U' });
    expect(index.of('out', true)).toEqual({ status: 'ignored', letter: 'I' });
    expect(index.of('out/bin', false)).toEqual({ status: 'ignored' });
    expect(index.of('outside.ts', false)).toBeNull();
  });

  it('marks a folder with changes inside as modified, without a letter', () => {
    expect(index.of('src', true)).toEqual({ status: 'modified' });
    expect(index.of('docs', true)).toBeNull();
    expect(new StatusIndex(null).of('src', true)).toBeNull();
  });
});
