import { AgentSettingsEditor } from './agentSettings/AgentSettingsEditor.js';
import { PermissionsSection } from './permissions/PermissionsSection.js';
import { SchedulesSection } from './schedules/SchedulesSection.js';

/** The Settings page: the repo's agent settings (root `.connor.jsonc`), the user's
 * permissions (#848) and the schedules (#784). `threadId` is the open thread. */
export function SettingsTab({ threadId }: { threadId?: string | null }) {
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
      <PermissionsSection threadId={threadId} />
      <SchedulesSection />
    </div>
  );
}
