import { api } from '../../api/api.js';
import type { WorktreeTerminal } from '../../api/types.js';
import { describeError } from '../../ui/toasts.js';

/** What the two worktree buttons need; tests pass fakes. */
export interface TerminalDeps {
  /** The worktree's folder and `cd` command, from the server. */
  read: (id: string) => Promise<WorktreeTerminal>;
  /** Asks the server to open the terminal app there. */
  open: (id: string) => Promise<WorktreeTerminal>;
  copy: (text: string) => Promise<void>;
}

const liveDeps: TerminalDeps = {
  read: (id) => api.worktreeTerminal(id),
  open: (id) => api.openTerminal(id),
  copy: async (text) => {
    await navigator.clipboard?.writeText(text);
  },
};

/** Copy cd: copies `cd <worktree path>`; the path comes from the server, never the page.
 *  Answers the note to show. */
export async function copyCd(id: string, deps: TerminalDeps = liveDeps): Promise<string> {
  try {
    const { cd } = await deps.read(id);
    try {
      await deps.copy(cd);
      return `Copied: ${cd}`;
    } catch {
      return `Copy it yourself: ${cd}`;
    }
  } catch (e) {
    return describeError(e);
  }
}

/** Open in terminal: the server opens the OS terminal app in the thread's worktree (macOS).
 *  Where it cannot, the `cd` command is copied instead. Answers the note to show. */
export async function openInTerminal(id: string, deps: TerminalDeps = liveDeps): Promise<string> {
  try {
    const { path } = await deps.open(id);
    return `Opened a terminal in ${path}`;
  } catch (e) {
    const copied = await copyCd(id, deps);
    return `${describeError(e)}. ${copied}`;
  }
}

/** The "Copy cd" and "Open in terminal" buttons of a thread worktree (#667). No shell runs
 *  in the browser. */
export function WorktreeTerminalButtons({ threadId, onNote, className = 'sm ghost' }: { threadId: string; onNote: (note: string) => void; className?: string }) {
  return (
    <>
      <button className={className} title="Copy `cd <worktree folder>` to paste in your terminal" onClick={() => void copyCd(threadId).then(onNote)}>
        Copy cd
      </button>
      <button className={className} title="Open your terminal app in this worktree (macOS Terminal; elsewhere the cd command is copied)" onClick={() => void openInTerminal(threadId).then(onNote)}>
        Open in terminal
      </button>
    </>
  );
}
