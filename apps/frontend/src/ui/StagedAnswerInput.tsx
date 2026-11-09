import { useEffect, useRef, useState } from 'react';

interface Props {
  itemId: string;
  value: string;
  onSave: (text: string) => void;
}

const SAVE_DELAY_MS = 350;

/** The answer field keeps what is typed locally and saves after a pause, so the server's
 *  trimmed copy never overwrites text while the user types. */
export function StagedAnswerInput({ itemId, value, onSave }: Props) {
  const [text, setText] = useState(value);
  const focused = useRef(false);
  const timer = useRef<number | null>(null);
  const save = useRef(onSave);
  save.current = onSave;

  const flush = (next: string) => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
    save.current(next);
  };

  useEffect(() => {
    if (!focused.current) setText(value);
  }, [value, itemId]);

  useEffect(() => {
    focused.current = false;
    setText(value);
    // A new item resets the field; its current value is read once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [itemId]);

  return (
    <input
      value={text}
      aria-label="Staged answer"
      placeholder="Edit freely before submitting the batch…"
      onFocus={() => {
        focused.current = true;
      }}
      onBlur={() => {
        focused.current = false;
        if (timer.current !== null) flush(text);
      }}
      onChange={(e) => {
        const next = e.target.value;
        setText(next);
        if (timer.current !== null) window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => flush(next), SAVE_DELAY_MS);
      }}
    />
  );
}
