import { useCallback, useEffect, useRef, useState } from 'react';
import { api } from '../api/api.js';
import type { CommandCatalog, CommandSpec, FilePreview, FlowNode } from '../api/types.js';
import { needsArgs } from '../commands/commands.js';
import { setupApi } from '../commands/setupCommands.js';

/** The selected file's preview for the Inspector; null for anything else. */
export function useFilePreview(selected: FlowNode | null) {
  const [preview, setPreview] = useState<FilePreview | null>(null);
  useEffect(() => {
    setPreview(null);
    if (!selected || selected.kind !== 'file') return;
    let cancelled = false;
    api
      .file(selected.folder)
      .then((p) => {
        if (!cancelled) setPreview(p);
      })
      .catch(() => {
        if (!cancelled) setPreview(null);
      });
    return () => {
      cancelled = true;
    };
  }, [selected]);
  return preview;
}

/** A palette command for the Agent panel: run `line`, or put it in the composer. */
export interface PaletteCommand {
  line: string;
  run: boolean;
  nonce: number;
}

/** The slash-command catalog and the ⌘K palette (⌘K / Ctrl+K opens it from anywhere). */
/** The palette's own command: scan the repository again (the Rescan of the chart). */
export const RESCAN_COMMAND: CommandSpec = {
  name: 'rescan',
  aliases: ['scan'],
  args: [],
  summary: 'Scan the repository again and redraw the chart',
  details: '',
  group: 'chart',
  surfaces: { tui: false, web: true },
  needsThread: false,
  readOnly: true,
};

/** The ⌘K palette list: the server catalog plus the web UI's own commands. */
/** ⌘K: switch the interface between Simple and Expert. */
export const MODE_COMMAND: CommandSpec = {
  name: 'interface',
  aliases: ['simple', 'expert', 'mode'],
  args: [],
  summary: 'Switch the interface between Simple and Expert',
  details: '',
  group: 'chart',
  surfaces: { tui: false, web: true },
  needsThread: false,
  readOnly: true,
};

export function paletteCommands(catalog: readonly CommandSpec[]): CommandSpec[] {
  const extra = [RESCAN_COMMAND, MODE_COMMAND].filter((x) => !catalog.some((c) => c.name === x.name));
  return [...catalog, ...extra];
}

export function useCommandPalette({ openClaims, showAgent, rescan, toggleMode }: { openClaims: () => void; showAgent: () => void; rescan: () => void; toggleMode: () => void }) {
  /** Slash commands (GET /api/commands) for the agent composer and the ⌘K palette. */
  const [commandCatalog, setCommandCatalog] = useState<CommandCatalog | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [agentCommand, setAgentCommand] = useState<PaletteCommand | null>(null);
  useEffect(() => {
    setupApi
      .catalog()
      .then(setCommandCatalog)
      .catch(() => setCommandCatalog(null));
  }, []);
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== 'k') return;
      e.preventDefault();
      setPaletteOpen((open) => !open);
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
  /** A palette pick runs in the Agent panel; one that needs arguments goes to its composer. */
  const runPaletteCommand = (spec: CommandSpec) => {
    if (spec.name === 'claims') return openClaims();
    if (spec === RESCAN_COMMAND) {
      setPaletteOpen(false);
      return rescan();
    }
    if (spec === MODE_COMMAND) {
      setPaletteOpen(false);
      return toggleMode();
    }
    const args = needsArgs(spec);
    setPaletteOpen(false);
    setAgentCommand({ line: `/${spec.name}${args ? ' ' : ''}`, run: !args, nonce: Date.now() });
    showAgent();
  };
  return { commandCatalog, paletteOpen, setPaletteOpen, agentCommand, runPaletteCommand };
}

/** A request for the Agent panel; `nonce` changes on every request so the same one can repeat. */
export function useAgentRequest<T extends { nonce: number }>(showAgent: () => void) {
  const [request, setRequest] = useState<T | null>(null);
  /** Sends `r` to the Agent panel and shows its tab. */
  const ask = (r: Omit<T, 'nonce'>) => {
    setRequest({ ...r, nonce: Date.now() } as T);
    showAgent();
  };
  /** The panel handled the request: it must not run again when the Agent tab opens again. */
  const done = useCallback((nonce: number) => setRequest((r) => (r?.nonce === nonce ? null : r)), []);
  return { request, ask, done };
}

/** ⌘N (Ctrl+N off macOS): `onNew`. Browsers that keep the key for a new window never send it. */
export function useNewThreadKey(onNew: () => void) {
  const latest = useRef(onNew);
  latest.current = onNew;
  useEffect(() => {
    const mac = /Mac|iPhone|iPad/.test(navigator.platform);
    const key = (e: KeyboardEvent) => {
      if (!(mac ? e.metaKey : e.ctrlKey) || e.altKey || e.shiftKey || e.key.toLowerCase() !== 'n') return;
      e.preventDefault();
      latest.current();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, []);
}

/** Copies `text` to the clipboard and says so. */
export function copyText(text: string, notify: (text: string) => void) {
  void navigator.clipboard?.writeText(text).catch(() => {});
  notify(`Copied ${text}`);
}
