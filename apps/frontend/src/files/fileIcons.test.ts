import { describe, expect, it } from 'vitest';
import { LANG_ICONS, extension, fileIcon, folderIcon, folderRole } from './fileIcons.js';

describe('fileIcon', () => {
  it('falls back through the name and extension tables', () => {
    expect(fileIcon('Cargo.toml')).toEqual({ kind: 'lang', name: 'rust' });
    expect(fileIcon('README.md')).toEqual({ kind: 'lang', name: 'markdown' });
    expect(fileIcon('main.rs')).toEqual({ kind: 'lang', name: 'rust' });
    expect(fileIcon('App.tsx')).toEqual({ kind: 'lang', name: 'react_ts' });
    expect(fileIcon('Dockerfile.dev')).toEqual({ kind: 'lang', name: 'docker' });
    expect(fileIcon('.env.local')).toEqual({ kind: 'lang', name: 'key' });
    expect(fileIcon('backup.tar.gz')).toEqual({ kind: 'lang', name: 'zip' });
    expect(fileIcon('components.json')).toEqual({ kind: 'lucide', name: 'FileSliders' });
    expect(fileIcon('setup.cfg')).toEqual({ kind: 'lucide', name: 'FileSliders' });
    expect(fileIcon('notes.zzz')).toEqual({ kind: 'lucide', name: 'File' });
    expect(fileIcon('.hidden')).toEqual({ kind: 'lucide', name: 'File' });
  });

  it('reads tarball extensions only after a dot', () => {
    expect(extension('backup.tar.gz')).toBe('tar.gz');
    expect(extension('backuptar.gz')).toBe('gz');
    expect(extension('.gitignore')).toBe('');
  });

  it('has a bundled SVG for every Material icon the tables name', () => {
    const bundled = new Set(
      Object.keys(import.meta.glob('./langs/*.svg')).map((path) => path.slice(8, -4)),
    );
    expect([...LANG_ICONS].filter((name) => !bundled.has(name))).toEqual([]);
  });
});

describe('folders', () => {
  it('gives source, test and excluded roles from the name or ignored', () => {
    expect(folderRole('src', false)).toBe('source');
    expect(folderRole('Tests', false)).toBe('test');
    expect(folderRole('target', false)).toBe('excluded');
    expect(folderRole('src', true)).toBe('excluded');
    expect(folderRole('docs', false)).toBe('plain');
  });

  it('picks the Lucide folder icon by role, git folder and open state', () => {
    expect(folderIcon('node_modules', false, false)).toBe('FolderX');
    expect(folderIcon('lib', true, false)).toBe('FolderCode');
    expect(folderIcon('e2e', false, false)).toBe('FolderCheck');
    expect(folderIcon('.github', false, false)).toBe('FolderGit');
    expect(folderIcon('docs', true, false)).toBe('FolderOpen');
    expect(folderIcon('docs', false, false)).toBe('Folder');
    expect(folderIcon('docs', false, true)).toBe('FolderX');
  });
});
