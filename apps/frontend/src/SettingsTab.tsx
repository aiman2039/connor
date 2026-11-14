import { AgentSettingsEditor } from './agentSettings/AgentSettingsEditor.js';
import { PermissionsSection } from './permissions/PermissionsSection.js';
import { SchedulesSection } from './schedules/SchedulesSection.js';
import { useUiMode, type UiMode } from './ui/uiMode.js';
import { glossary } from './ui/words.js';

/** The Settings page: the repo's agent settings (root `.connor.jsonc`), the user's
 * permissions (#848) and the schedules (#784). `threadId` is the open thread. */
export function SettingsTab({ threadId }: { threadId?: string | null }) {
  return (
    <div className="page">
      <InterfaceSection />
      <div className="page-head">
        <h1>Agent settings</h1>
        <p>
          Saved in the root <code>.connor.jsonc</code> and used by every thread. A component adds its own in the Inspector.
        </p>
      </div>
      <div className="card">
        <AgentSettingsEditor folder="." />
      </div>
      <PermissionsSection threadId={threadId} />
      <SchedulesSection />
    </div>
  );
}

/** Simple or Expert: plain words and fewer details, or every term and tool as the code names it. */
function InterfaceSection() {
  const { mode, setMode } = useUiMode();
  const options: [UiMode, string, string][] = [
    ['simple', 'Simple', 'Plain words; ids, codes and git steps stay out of sight.'],
    ['expert', 'Expert', 'Every view, lens and tool, named as in the code and the docs.'],
  ];
  return (
    <section className="card interface-mode" aria-label="Interface">
      <h2>Interface</h2>
      <div className="interface-choices" role="radiogroup" aria-label="Interface mode">
        {options.map(([id, label, hint]) => (
          <button key={id} type="button" role="radio" aria-checked={mode === id} className={`choice${mode === id ? ' on' : ''}`} onClick={() => setMode(id)}>
            <strong>{label}</strong>
            <small>{hint}</small>
          </button>
        ))}
      </div>
      <details>
        <summary>Words Simple mode uses</summary>
        <table className="glossary">
          <tbody>
            {glossary().map((w) => (
              <tr key={w.key}>
                <td>{w.simple}</td>
                <td className="muted">{w.expert}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </section>
  );
}
