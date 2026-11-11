import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { WorktreeTerminal } from '../../api/types.js';
import { copyCd, openInTerminal, WorktreeTerminalButtons, type TerminalDeps } from './WorktreeTerminal.js';

const view: WorktreeTerminal = { path: '/repo/.connor-state/worktrees/t1', cd: 'cd /repo/.connor-state/worktrees/t1', canOpen: true };

function fake(over: Partial<TerminalDeps> = {}) {
  const calls: string[] = [];
  const deps: TerminalDeps = {
    read: async (id) => {
      calls.push(`read ${id}`);
      return view;
    },
    open: async (id) => {
      calls.push(`open ${id}`);
      return view;
    },
    copy: async (text) => {
      calls.push(`copy ${text}`);
    },
    ...over,
  };
  return { deps, calls };
}

describe('worktree terminal buttons (#667)', () => {
  it('copies the cd command the server gives for the thread', async () => {
    const { deps, calls } = fake();
    expect(await copyCd('t1', deps)).toBe('Copied: cd /repo/.connor-state/worktrees/t1');
    expect(calls).toEqual(['read t1', 'copy cd /repo/.connor-state/worktrees/t1']);
    const blocked = fake({ copy: async () => Promise.reject(new Error('denied')) });
    expect(await copyCd('t1', blocked.deps)).toBe('Copy it yourself: cd /repo/.connor-state/worktrees/t1');
  });

  it('asks the server to open the terminal, and copies the cd command where it cannot', async () => {
    const { deps, calls } = fake();
    expect(await openInTerminal('t1', deps)).toBe('Opened a terminal in /repo/.connor-state/worktrees/t1');
    expect(calls).toEqual(['open t1']);
    const linux = fake({ open: async () => Promise.reject(new Error('Open in terminal works on macOS only; use Copy cd')) });
    expect(await openInTerminal('t1', linux.deps)).toBe('Open in terminal works on macOS only; use Copy cd. Copied: cd /repo/.connor-state/worktrees/t1');
    expect(linux.calls).toEqual(['read t1', 'copy cd /repo/.connor-state/worktrees/t1']);
  });

  it('renders the two buttons and sends no path from the page', () => {
    const html = renderToStaticMarkup(<WorktreeTerminalButtons threadId="t1" onNote={() => undefined} />);
    expect(html).toContain('>Copy cd<');
    expect(html).toContain('>Open in terminal<');
    expect(html).not.toContain('.connor-state');
  });
});
