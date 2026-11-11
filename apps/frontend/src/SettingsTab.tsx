import { AgentSettingsEditor } from './agentSettings/AgentSettingsEditor.js';
import { SchedulesSection } from './schedules/SchedulesSection.js';

/** The Settings page: the repo's agent settings (root `.connor.jsonc`) and the schedules (#784). */
export function SettingsTab() {
  return (
    <div className="page">
      <div className="page-head">
        <h1>Agent settings</h1>
        <p>
          Saved in the root <code>.connor.jsonc</code> and used by every thread. A component adds its own in the Inspector.
        </p>
      </div>
      <div className="card">
        <AgentSettingsEditor folder="." />
      </div>
      <SchedulesSection />
    </div>
  );
}
