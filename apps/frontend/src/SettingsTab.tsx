import type { Dispatch, SetStateAction } from 'react';
import { HOOKS, RULES, SKILLS, type HarnessConfig, type ToggleDef } from './api/types.js';

interface Props {
  config: HarnessConfig;
  setConfig: Dispatch<SetStateAction<HarnessConfig>>;
  writePathInput: string;
  setWritePathInput: (value: string) => void;
}

/** The Settings page: rule, skill and hook toggles, and the write-gate test path. */
export function SettingsTab({ config, setConfig, writePathInput, setWritePathInput }: Props) {
  const toggle = (kind: 'rules' | 'skills' | 'hooks', id: string, on: boolean) =>
    setConfig((c) => ({ ...c, [kind]: on ? [...c[kind], id] : c[kind].filter((x) => x !== id) }));

  const toggleGroup = (
    title: string,
    sub: string,
    defs: ToggleDef[],
    kind: 'rules' | 'skills' | 'hooks',
  ) => (
    <section className="toggle-group">
      <h3>
        {title} <span>{sub}</span>
      </h3>
      {defs.map((d) => {
        const on = config[kind].includes(d.id);
        return (
          <label key={d.id} className="toggle">
            <input
              type="checkbox"
              checked={on}
              onChange={(e) => toggle(kind, d.id, e.target.checked)}
            />
            <span>
              <b>{d.label}</b>
              <small>{d.desc}</small>
            </span>
          </label>
        );
      })}
    </section>
  );

  return (
    <div className="page">
      <div className="page-head">
        <h1>Rules and hooks</h1>
        <p>Toggles apply to the compiled system prompt for the next turn.</p>
      </div>
      <div className="grid-2">
        <div className="card">
          {toggleGroup('Rules', 'Always-on instructions', RULES, 'rules')}
        </div>
        <div className="card">
          {toggleGroup('Skills', 'Loaded into the system slot', SKILLS, 'skills')}
          {toggleGroup('Hooks', 'Enforced around turns and writes', HOOKS, 'hooks')}
          <label className="field">
            <span>Test the write gate</span>
            <input
              value={writePathInput}
              placeholder="Path outside the scope"
              onChange={(e) => setWritePathInput(e.target.value)}
            />
            <small className="note">Your next message in the Queue chat tries this write. A path outside the scope pauses for approval.</small>
          </label>
        </div>
      </div>
    </div>
  );
}
