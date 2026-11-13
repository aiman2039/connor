import { useCallback, useEffect, useRef, useState } from 'react';
import { EditorView, basicSetup } from 'codemirror';
import { EditorState, type Extension } from '@codemirror/state';
import { keymap } from '@codemirror/view';
import { rust } from '@codemirror/lang-rust';
import { javascript } from '@codemirror/lang-javascript';
import { markdown } from '@codemirror/lang-markdown';
import { json } from '@codemirror/lang-json';
import { StreamLanguage } from '@codemirror/language';
import { toml } from '@codemirror/legacy-modes/mode/toml';
import { yaml } from '@codemirror/legacy-modes/mode/yaml';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { dockerFile } from '@codemirror/legacy-modes/mode/dockerfile';
import { python } from '@codemirror/legacy-modes/mode/python';
import DOMPurify from 'dompurify';
import { isMarkdown, markdownToHtml } from './markdown.js';
import { oneDark } from '@codemirror/theme-one-dark';

import { api } from '../api/api.js';
import { readStored, writeStored } from '../ui/safeStorage.js';
import type { FilePreview, FlowNode } from '../api/types.js';
import { isJsonFile } from './componentFiles.js';
import { connorSpec, isConnorFence } from './connorSpec.js';

export interface FileEditorProps {
  path: string;
  /** Symbols of the file (from the explore level), shown as an outline. */
  symbols: FlowNode[];
  /** Line to reveal when it changes (evidence links, outline clicks from outside). */
  revealLine: number | null;
  /** Back to the chart. */
  onClose?: () => void;
}

/** The spec DSL, for the ```connor block of a `.connor.md`. */
const connorLanguage = StreamLanguage.define(connorSpec);

/** Language support by file name. `.connor.jsonc` is JSONC; Markdown highlights a
 *  ```connor block with the spec DSL. */
export function languageFor(path: string): Extension[] {
  const name = path.split('/').pop() ?? path;
  if (name.endsWith('.rs')) return [rust()];
  if (/\.(ts|tsx|mts|cts)$/.test(name)) return [javascript({ typescript: true, jsx: name.endsWith('x') })];
  if (/\.(js|jsx|mjs|cjs)$/.test(name)) return [javascript({ jsx: name.endsWith('x') })];
  if (name.endsWith('.md')) return [markdown({ codeLanguages: (info) => (isConnorFence(info) ? connorLanguage : null) })];
  if (isJsonFile(name)) return [json()];
  if (name.endsWith('.toml') || name === 'Cargo.lock') return [StreamLanguage.define(toml)];
  if (/\.ya?ml$/.test(name)) return [StreamLanguage.define(yaml)];
  if (/\.(sh|bash|zsh)$/.test(name) || name === '.envrc') return [StreamLanguage.define(shell)];
  if (/^(Dockerfile|Containerfile)(\..+)?$/.test(name)) return [StreamLanguage.define(dockerFile)];
  if (name.endsWith('.py')) return [StreamLanguage.define(python)];
  return [];
}

export type MarkdownMode = 'preview' | 'split' | 'edit';

/** The Markdown view this browser used last; `preview` by default. */
export function storedMarkdownMode(): MarkdownMode {
  const v = readStored('connor.mdMode');
  return v === 'split' || v === 'edit' ? v : 'preview';
}

/** File editor for the center pane: syntax highlighting, save with Ctrl/⌘+S, conflict-safe. */
export default function FileEditor({ path, symbols, revealLine, onClose }: FileEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const [file, setFile] = useState<FilePreview | null>(null);
  /** Bumps on every load from disk; the editor is rebuilt only then (not on save). */
  const [loads, setLoads] = useState(0);
  const [dirty, setDirty] = useState(false);
  /** Markdown view: rendered, side by side with the editor, or the editor alone. */
  const [mdMode, setMdModeRaw] = useState<MarkdownMode>(() => storedMarkdownMode());
  const setMdMode = (mode: MarkdownMode) => {
    setMdModeRaw(mode);
    writeStored('connor.mdMode', mode);
  };
  const markdownFile = isMarkdown(path);
  const showPreview = markdownFile && mdMode !== 'edit';
  const showEditor = !markdownFile || mdMode !== 'preview';
  /** The text the preview renders: the editor's current text (live in split), else the file. */
  const [mdText, setMdText] = useState('');
  useEffect(() => setMdText(''), [file]);
  const previewTimer = useRef<number | undefined>(undefined);
  /** Asked once when closing with unsaved changes. */
  const [confirmClose, setConfirmClose] = useState(false);

  const close = useCallback(() => {
    if (!onClose) return;
    if (dirty && !confirmClose) {
      setConfirmClose(true);
      return;
    }
    onClose();
  }, [onClose, dirty, confirmClose]);

  // Escape closes the file (outside the text, or anywhere when nothing is unsaved).
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      if (document.querySelector('.context-menu, .select-list, .popover-panel')) return;
      close();
    };
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  }, [close]);
  const [status, setStatus] = useState('');

  const save = async () => {
    const v = view.current;
    if (!v || !file || file.truncated || file.read_only) return;
    setStatus('Saving…');
    try {
      const text = v.state.doc.toString();
      const { sha } = await api.saveFile(path, text, file.sha);
      setFile({ ...file, sha, size: text.length });
      setDirty(false);
      setStatus('Saved');
    } catch (e) {
      setStatus(String(e).includes('(409)') ? 'Changed on disk since opened — reload to see it' : String(e));
    }
  };
  const saveRef = useRef(save);
  saveRef.current = save;

  const load = async () => {
    setStatus('');
    setDirty(false);
    try {
      setFile(await api.file(path));
      setLoads((n) => n + 1);
    } catch (e) {
      setFile(null);
      setStatus(String(e));
    }
  };

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path]);

  useEffect(() => {
    if (!host.current || !file || file.binary) return;
    const readOnly = file.truncated || file.read_only;
    const v = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: file.text,
        extensions: [
          basicSetup,
          oneDark,
          ...languageFor(path),
          EditorState.readOnly.of(readOnly),
          keymap.of([{ key: 'Mod-s', preventDefault: true, run: () => (void saveRef.current(), true) }]),
          EditorView.updateListener.of((u) => {
            if (!u.docChanged) return;
            setDirty(true);
            // Live preview (split view): re-render at most every 150 ms while typing.
            window.clearTimeout(previewTimer.current);
            previewTimer.current = window.setTimeout(() => setMdText(u.state.doc.toString()), 150);
          }),
        ],
      }),
    });
    view.current = v;
    return () => {
      v.destroy();
      view.current = null;
    };
    // Rebuild only when a file is (re)loaded from disk, not after a save.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loads]);

  const goTo = (line: number) => {
    const v = view.current;
    if (!v) return;
    const target = v.state.doc.line(Math.min(Math.max(line, 1), v.state.doc.lines));
    v.dispatch({ selection: { anchor: target.from }, effects: EditorView.scrollIntoView(target.from, { y: 'center' }) });
    v.focus();
  };

  useEffect(() => {
    if (revealLine) goTo(revealLine);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [revealLine, loads]);

  const outline = [...symbols].filter((s) => s.line).sort((a, b) => (a.line ?? 0) - (b.line ?? 0));

  return (
    <div className="file-editor">
      <div className="file-editor-bar">
        {onClose && (
          <button className="icon ghost" title="Close file and go back to the chart (Esc)" aria-label="Close file" onClick={close}>
            ✕
          </button>
        )}
        <span className="mono">{path}</span>
        {file && <span className="muted">{file.size} bytes</span>}
        {file?.truncated && <span className="muted">· too large to edit (read-only)</span>}
        {file?.read_only && !file.truncated && (
          <span className="read-only-badge" title="A tool owns this folder (git, Connor, a build): the editor does not save here">
            read-only
          </span>
        )}
        <span className="file-editor-status">{dirty ? '● unsaved' : ''} {status}</span>
        {markdownFile && (
          <div className="seg" role="group" aria-label="Markdown view">
            {(
              [
                ['preview', 'Preview', 'Show the rendered document'],
                ['split', 'Split', 'Editor and live preview side by side'],
                ['edit', 'Edit', 'Edit the Markdown source'],
              ] as const
            ).map(([mode, label, hint]) => (
              <button
                key={mode}
                className={mdMode === mode ? 'on' : ''}
                aria-pressed={mdMode === mode}
                title={hint}
                onClick={() => {
                  setMdText(view.current?.state.doc.toString() ?? file?.text ?? '');
                  setMdMode(mode);
                }}
              >
                {label}
              </button>
            ))}
          </div>
        )}
        <button onClick={() => void load()} title="Reload from disk (discards unsaved changes)">
          Reload
        </button>
        {!file?.read_only && (
          <button className="primary" disabled={!dirty || !file || file.truncated} onClick={() => void save()}>
            Save
          </button>
        )}
      </div>
      {confirmClose && (
        <div className="file-editor-confirm" role="alert">
          Unsaved changes in {path.split('/').pop()}.
          <button className="sm" onClick={() => setConfirmClose(false)}>
            Keep editing
          </button>
          <button className="sm danger" onClick={() => onClose?.()}>
            Discard and close
          </button>
        </div>
      )}
      <div className="file-editor-body">
        {outline.length > 0 && (
          <ul className="file-outline">
            {outline.map((s) => (
              <li key={s.id}>
                <button className="linkish" onClick={() => goTo(s.line!)} title={s.signature ?? s.oneLiner}>
                  <span className="muted">{s.kind}</span> {s.title}
                </button>
              </li>
            ))}
          </ul>
        )}
        {file?.binary ? (
          <div className="empty-state">Binary file; nothing to edit.</div>
        ) : (
          <>
            {/* Kept mounted in preview so unsaved edits survive switching modes. */}
            <div className={`file-editor-host${showPreview ? ' split-left' : ''}`} ref={host} hidden={!showEditor} />
            {showPreview && (
              <article
                className={`markdown-body${showEditor ? ' split-right' : ''}`}
                // Sanitized: repo Markdown may contain raw HTML.
                dangerouslySetInnerHTML={{
                  __html: DOMPurify.sanitize(markdownToHtml(mdText || file?.text || ''), { USE_PROFILES: { html: true } }),
                }}
              />
            )}
          </>
        )}
      </div>
    </div>
  );
}
