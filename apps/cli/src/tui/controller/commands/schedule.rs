//! `/schedule` (#784): the user's timers in the terminal. It edits
//! `.connor-state/schedules.json` like `connor schedule`; only `connor serve` runs them.

use connor_backend::agent::{Schedule, ScheduleClock, ScheduleInput, ScheduleStore};

use super::Controller;
use crate::tui::state::Overlay;

const SCHEDULE_TITLE: &str = "Schedules";
const USAGE: &str = "use `/schedule`, `/schedule add <name> | <timer> | <prompt>`, `/schedule edit <id|name> name|timer|scope|prompt <value>` or `/schedule pause|resume|rm <id|name>`";

impl Controller {
    pub(super) fn schedule_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        let store = ScheduleStore::new(&self.root);
        let clock = ScheduleClock::system();
        let (action, rest) = Self::split_action(arg);
        let err = |e: connor_backend::agent::ScheduleError| e.to_string();
        let done = match action {
            None | Some("list") => return self.show_schedules(&store, &clock),
            Some("add") => {
                let input = self.schedule_input(rest)?;
                format!(
                    "added {}",
                    clock.line(&store.add(&input, &clock).map_err(err)?)
                )
            }
            Some("edit") => {
                let edited = Self::edit_schedule(&store, &clock, rest)?;
                format!("edited {}", clock.line(&edited))
            }
            Some("pause") => {
                let key = Self::needs(rest, "id|name")?;
                format!(
                    "paused {}",
                    clock.line(&store.set_paused(key, true, &clock).map_err(err)?)
                )
            }
            Some("resume") => {
                let key = Self::needs(rest, "id|name")?;
                format!(
                    "resumed {}",
                    clock.line(&store.set_paused(key, false, &clock).map_err(err)?)
                )
            }
            Some("rm") => {
                let key = Self::needs(rest, "id|name")?;
                format!(
                    "deleted {} (its threads stay)",
                    store.remove(key).map_err(err)?.name
                )
            }
            Some(other) => return Err(format!("unknown `/schedule {other}`; {USAGE}")),
        };
        self.app.overlay = Some(Overlay::new(SCHEDULE_TITLE, vec![done]));
        Ok(())
    }

    fn show_schedules(
        &mut self,
        store: &ScheduleStore,
        clock: &ScheduleClock,
    ) -> Result<(), String> {
        let list = store.list().map_err(|e| e.to_string())?;
        let mut lines: Vec<String> = list.iter().map(|s| clock.line(s)).collect();
        if lines.is_empty() {
            lines.push("No schedules.".to_string());
        }
        lines.push(String::new());
        lines.push("Only a running `connor serve` runs them; each due run starts a new thread, marked scheduled in Fleet.".to_string());
        lines.push(USAGE.to_string());
        self.app.overlay = Some(Overlay::new(SCHEDULE_TITLE, lines));
        Ok(())
    }

    /// `<name> | <timer> | <prompt>`, scoped to the open thread's scope (else the root).
    fn schedule_input(&self, rest: &str) -> Result<ScheduleInput, String> {
        let parts: Vec<&str> = rest.splitn(3, '|').map(str::trim).collect();
        let [name, timer, prompt] = parts.as_slice() else {
            return Err(format!(
                "`/schedule add` needs <name> | <timer> | <prompt>; {USAGE}"
            ));
        };
        let scope = self
            .open
            .as_ref()
            .and_then(|o| o.run.thread())
            .map_or_else(|| ".".to_string(), |t| t.scope.clone());
        Ok(ScheduleInput {
            name: (*name).to_string(),
            scope,
            prompt: (*prompt).to_string(),
            provider: None,
            model: None,
            timer: (*timer).to_string(),
        })
    }

    /// `<id|name> name|timer|scope|prompt <value>`.
    fn edit_schedule(
        store: &ScheduleStore,
        clock: &ScheduleClock,
        rest: &str,
    ) -> Result<Schedule, String> {
        let (key, rest) = Self::split_action(Some(rest));
        let key = key.ok_or_else(|| format!("`/schedule edit` needs <id|name>; {USAGE}"))?;
        let (field, value) = Self::split_action(Some(rest));
        let value = Self::needs(value, "value")?.to_string();
        let current = store
            .list()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.id == key || s.name == key)
            .ok_or_else(|| format!("no schedule `{key}`; `/schedule` lists them"))?;
        let mut input = ScheduleInput {
            name: current.name.clone(),
            scope: current.scope.clone(),
            prompt: current.prompt.clone(),
            provider: current.provider.clone(),
            model: current.model.clone(),
            timer: current.timer.to_string(),
        };
        match field {
            Some("name") => input.name = value,
            Some("timer") => input.timer = value,
            Some("scope") => input.scope = value,
            Some("prompt") => input.prompt = value,
            _ => {
                return Err(format!(
                    "`/schedule edit` changes name, timer, scope or prompt; {USAGE}"
                ));
            }
        }
        store
            .edit(&current.id, &input, clock)
            .map_err(|e| e.to_string())
    }
}
