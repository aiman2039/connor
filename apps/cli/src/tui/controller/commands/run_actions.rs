//! `/run` (#522): the worktree's run actions (`scripts.run.<name>`), through
//! `RunActions`.

use connor_backend::agent::{RunActionState, RunActionView, RunActions, WorktreeHelpers};

use super::Controller;
use crate::tui::state::Overlay;

const USAGE: &str = "use `/run`, `/run <name>`, `/run <name> output` or `/run <name> stop`";

impl Controller {
    /// `/run [name] [output|stop]`.
    pub(super) fn run_action(&mut self, args: &str) -> Result<(), String> {
        let Some(header) = self.open.as_ref().map(|o| &o.header) else {
            if !args.trim().is_empty() {
                return Err("run actions run in a thread worktree; open a thread first".to_string());
            }
            let mut lines = Self::run_list(&RunActions::list(&self.root));
            lines.push("Open a thread to start one: it runs in the thread's worktree.".to_string());
            self.app.overlay = Some(Overlay::new("Run actions", lines));
            return Ok(());
        };
        let Some(worktree) = &header.worktree else {
            return Err(
                "this thread works in place (no worktree); run actions run in a thread worktree"
                    .to_string(),
            );
        };
        let dir = WorktreeHelpers::owner(&self.root, worktree).join(&worktree.path);
        let words: Vec<&str> = args.split_whitespace().collect();
        match words.as_slice() {
            [] => {
                let lines = Self::run_list(&RunActions::list(&dir));
                self.app.overlay = Some(Overlay::new("Run actions", lines));
            }
            [name] => {
                let view = RunActions::start(&dir, name)?;
                self.app.transcript.notice(format!(
                    "started `{name}` ({}) in {}; `/run {name} output` shows its output, `/run {name} stop` stops it",
                    view.command, worktree.path
                ));
            }
            [name, "output"] => {
                let view = RunActions::list(&dir)
                    .into_iter()
                    .find(|v| v.name == *name)
                    .ok_or_else(|| format!("no run action `{name}`"))?;
                let mut lines = vec![format!("{} · {}", view.command, Self::run_state(&view))];
                lines.push(String::new());
                if view.output.is_empty() {
                    lines.push("No output yet.".to_string());
                }
                lines.extend(view.output.lines().map(str::to_string));
                self.app.overlay = Some(Overlay::new(&format!("Run {name}"), lines));
            }
            [name, "stop"] => {
                RunActions::stop(&dir, name)?;
                self.app.transcript.notice(format!(
                    "stopping `{name}`: SIGTERM sent; SIGKILL follows after 5 s"
                ));
            }
            _ => return Err(format!("unknown `/run {args}`; {USAGE}")),
        }
        Ok(())
    }

    fn run_list(views: &[RunActionView]) -> Vec<String> {
        if views.is_empty() {
            return vec![
                "No run actions. Add them to the root `.connor.jsonc` of the main checkout:"
                    .to_string(),
                r#"  "scripts": { "run": { "dev": "npm run dev -- --port $CONNOR_PORT" } }"#
                    .to_string(),
            ];
        }
        let width = views.iter().map(|v| v.name.len()).max().unwrap_or(0);
        let mut lines: Vec<String> = views
            .iter()
            .map(|v| {
                format!(
                    "{:width$}  {:10}  {}",
                    v.name,
                    Self::run_state(v),
                    v.command
                )
            })
            .collect();
        lines.push(String::new());
        lines.push(USAGE.to_string());
        lines
    }

    fn run_state(view: &RunActionView) -> String {
        match (view.state, view.exit_code) {
            (RunActionState::Idle, _) => "idle".to_string(),
            (RunActionState::Running, _) => "running".to_string(),
            (RunActionState::Stopping, _) => "stopping".to_string(),
            (RunActionState::Stopped, _) => "stopped".to_string(),
            (RunActionState::Exited, _) => "exited 0".to_string(),
            (RunActionState::Failed, Some(code)) => format!("failed {code}"),
            (RunActionState::Failed, None) => "failed".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: RunActionState, exit_code: Option<i32>) -> RunActionView {
        RunActionView {
            name: "dev".to_string(),
            command: "npm run dev".to_string(),
            state,
            exit_code,
            output: String::new(),
        }
    }

    #[test]
    fn list_lines_show_state_and_command() {
        let lines = Controller::run_list(&[view(RunActionState::Failed, Some(2))]);
        assert_eq!(lines[0], "dev  failed 2    npm run dev");
        assert!(Controller::run_list(&[])[0].starts_with("No run actions"));
    }
}
