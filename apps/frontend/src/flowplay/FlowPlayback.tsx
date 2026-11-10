import { useEffect, useState } from 'react';
import { hopPlace, hopText, moveStep, noWitnessText, type PlaybackStep } from './playback.js';

/** Time each step stays on screen while playing. */
const STEP_MS = 1600;

interface Props {
  /** `component: flow` */
  title: string;
  steps: PlaybackStep[];
  /** The picked step; `null` = all steps drawn. */
  current: number | null;
  onStep: (step: number | null) => void;
  /** Opens a witness call site in the editor. */
  onOpen: (file: string, line: number) => void;
}

/** Playback bar of a declared flow: step through it (or play it), see each step's verdict
 *  and the call sites that prove it; a call site opens in the editor. */
export function FlowPlayback({ title, steps, current, onStep, onOpen }: Props) {
  const [playing, setPlaying] = useState(false);
  const count = steps.length;

  useEffect(() => {
    if (!playing) return;
    const last = current !== null && current >= count - 1;
    const id = window.setTimeout(
      () => {
        if (last) setPlaying(false);
        else onStep(moveStep(current, count, 1));
      },
      current === null ? 0 : STEP_MS,
    );
    return () => window.clearTimeout(id);
  }, [playing, current, count, onStep]);

  const step = current === null ? null : steps[current];
  const play = () => {
    if (!playing && current !== null && current >= count - 1) onStep(null);
    setPlaying((p) => !p);
  };
  const go = (to: number | null) => {
    setPlaying(false);
    onStep(to);
  };
  return (
    <div className="flow-playback" role="region" aria-label={`Flow playback: ${title}`}>
      <div className="flow-playback-bar">
        <button className="ghost" title="Previous step" aria-label="Previous step" disabled={count === 0 || current === 0} onClick={() => go(moveStep(current, count, -1))}>
          ‹
        </button>
        <button className={playing ? 'on' : ''} aria-pressed={playing} disabled={count === 0} title={playing ? 'Pause' : 'Play the flow step by step'} onClick={play}>
          {playing ? 'Pause' : 'Play'}
        </button>
        <button className="ghost" title="Next step" aria-label="Next step" disabled={count === 0 || current === count - 1} onClick={() => go(moveStep(current, count, 1))}>
          ›
        </button>
        <span className="flow-playback-count">{current === null ? `${count} steps` : `Step ${current + 1} / ${count}`}</span>
        <span className="flow-playback-title" title={title}>{title}</span>
        {current !== null && (
          <button className="linkish" title="Draw all steps again" onClick={() => go(null)}>
            All steps
          </button>
        )}
      </div>
      {step && (
        <div className="flow-playback-step">
          <div className="flow-playback-text">
            <code>{step.text}</code>
            <span className={`flow-verdict verdict-${step.verdict}`}>{step.verdict}</span>
          </div>
          {step.witness.length > 0 ? (
            <ol className="flow-witness" aria-label="Witness call sites">
              {step.witness.map((hop, i) => (
                <li key={`${hop.file}:${hop.line}:${i}`}>
                  <span>{hopText(hop)}</span>
                  <button className="linkish" title={`Open ${hop.file}:${hop.line}`} onClick={() => onOpen(hop.file, hop.line)}>
                    {hopPlace(hop)}
                  </button>
                </li>
              ))}
            </ol>
          ) : (
            <div className="flow-witness-none">{noWitnessText(step)}</div>
          )}
        </div>
      )}
    </div>
  );
}
