import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import { api } from '../../api/api.js';
import type { AgentThreadView, CommandCatalog } from '../../api/types.js';
import { completeCommands, popupQuery } from '../../commands/commands.js';
import { canRecall, loadHistory, pushHistory, recallNewer, recallOlder, saveHistory, threadHistory, type HistoryEntry, type Recall } from '../composerInput.js';
import { addImages, imageError, imageFiles, imageName, type PendingImage } from '../imageAttach.js';
import { activeMention, insertMention, rankFiles } from '../mentions.js';

interface ComposerInputs {
  thread: AgentThreadView | null;
  /** The slash-command catalog of the open thread's scope (the root's until it loads). */
  commands: CommandCatalog | null;
  setError: (text: string) => void;
  showError: (e: unknown) => void;
}

/** The composer's state: the text, the `/` and `@` pickers, history recall and images. */
export function useComposer({ thread, commands, setError, showError }: ComposerInputs) {
  const [input, setInput] = useState('');
  const [hintsOpen, setHintsOpen] = useState(false);
  /** The `/` popup: its selected row, and whether Esc closed it (typing opens it again). */
  const [popup, setPopup] = useState({ active: 0, closed: false });
  const composerRef = useRef<HTMLTextAreaElement>(null);
  /** Sent messages and commands in this browser (↑ ↓, Ctrl+R). */
  const [history, setHistory] = useState<HistoryEntry[]>(() => loadHistory());
  /** ↑ ↓ browsing state. */
  const [recall, setRecall] = useState<Recall | null>(null);
  /** Ctrl+R search popup. */
  const [historySearch, setHistorySearch] = useState(false);
  /** The caret in the composer; the `@` picker reads the word at it. */
  const [caret, setCaret] = useState(0);
  /** The `@` picker: the server's files for the query, the active row, and the `@` Esc closed. */
  const [mentionFiles, setMentionFiles] = useState<string[]>([]);
  const [mentionPick, setMentionPick] = useState<{ active: number; closedAt: number | null }>({ active: 0, closedAt: null });
  /** Images pasted or dropped on the composer, sent with the next message. */
  const [images, setImages] = useState<PendingImage[]>([]);
  const [dragging, setDragging] = useState(false);
  /** Where the caret goes once the composer shows a picked `@path` (before the next key). */
  const pendingCaret = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (pendingCaret.current === null) return;
    composerRef.current?.setSelectionRange(pendingCaret.current, pendingCaret.current);
    pendingCaret.current = null;
  }, [input]);
  // Composer images belong to the open thread.
  useEffect(() => setImages([]), [thread?.id]);

  /** Adds a sent message or command to this browser's history. */
  function remember(text: string) {
    setRecall(null);
    setHistory((list) => {
      const next = pushHistory(list, thread?.id ?? null, text);
      if (next !== list) saveHistory(next);
      return next;
    });
  }

  /** Reads pasted or dropped image files into thumbnails; says why a file was left out. */
  function attachFiles(files: File[]) {
    const picked = imageFiles(files);
    if (!picked.length) return;
    const bad = picked.map(imageError).filter((e): e is string => !!e);
    const ok = picked.filter((f) => !imageError(f));
    void Promise.all(
      ok.map(
        (file) =>
          new Promise<PendingImage>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () =>
              resolve({
                id: `${Date.now()}-${Math.random().toString(36).slice(2)}`,
                name: imageName(file.name, file.type),
                mediaType: file.type,
                size: file.size,
                dataUrl: String(reader.result),
              });
            reader.onerror = () => reject(new Error(`${file.name}: cannot read the file`));
            reader.readAsDataURL(file);
          }),
      ),
    )
      .then((read) => {
        setImages((current) => {
          const next = addImages(current, read);
          const errors = [...bad, ...next.errors];
          setError(errors.join('\n'));
          return next.images;
        });
      })
      .catch(showError);
  }

  /** ↑ / ↓ in a one-line composer: older / newer sent messages of this thread. */
  function recallKey(up: boolean): boolean {
    if (!thread || !canRecall(input, recall)) return false;
    const texts = threadHistory(history, thread.id);
    let next: { recall: Recall | null; text: string } | null;
    if (up) {
      const older = recallOlder(texts, recall, input);
      next = older && { recall: older, text: older.shown };
    } else {
      next = recallNewer(texts, recall, input);
    }
    if (!next) return false;
    setRecall(next.recall);
    setInput(next.text);
    setPopup({ active: 0, closed: true });
    return true;
  }

  const threadId = thread?.id;
  const mention = historySearch ? null : activeMention(input, caret);
  const mentionOpen = mention !== null && mention.start !== mentionPick.closedAt;
  const mentionQuery = mentionOpen ? mention.query : null;
  const mentionItems = mentionOpen && thread ? rankFiles(mentionFiles, mention.query, thread.scope) : [];
  const mentionActive = Math.min(mentionPick.active, Math.max(mentionItems.length - 1, 0));
  // The `@` picker asks the server (debounced); the last list filters at once meanwhile.
  useEffect(() => {
    if (mentionQuery === null || !threadId) return;
    const scope = thread?.scope ?? '.';
    const timer = window.setTimeout(() => {
      api
        .files(mentionQuery, scope, threadId)
        .then((r) => setMentionFiles(r.files))
        .catch(() => setMentionFiles([]));
    }, 120);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mentionQuery, threadId]);

  /** A pick in the `@` picker: `@path ` replaces the typed mention. */
  function pickMention(path: string) {
    if (!mention) return;
    const next = insertMention(input, mention.start, caret, path);
    setInput(next.text);
    setCaret(next.caret);
    setMentionPick({ active: 0, closedAt: null });
    pendingCaret.current = next.caret;
  }

  const query = popupQuery(input);
  const popupCommands = commands && query !== null && !popup.closed && !historySearch ? completeCommands(commands.commands, query) : [];
  const popupActive = Math.min(popup.active, Math.max(popupCommands.length - 1, 0));

  return {
    input,
    setInput,
    hintsOpen,
    setHintsOpen,
    popup,
    setPopup,
    composerRef,
    history,
    setRecall,
    historySearch,
    setHistorySearch,
    setCaret,
    setMentionPick,
    images,
    setImages,
    dragging,
    setDragging,
    remember,
    attachFiles,
    recallKey,
    mention,
    mentionItems,
    mentionActive,
    pickMention,
    popupCommands,
    popupActive,
  };
}

export type ComposerState = ReturnType<typeof useComposer>;
