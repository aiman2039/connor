//! Inspect group (#263 P1): `/mcp`, `/hooks`, `/spec`, `/components`, `/feedback`,
//! `/goal`, `/rename`.
//!
//! The views are overlays. `/components` is pickable: Enter starts a new thread scoped to
//! the component. `/mcp restart` starts the server on the runtime, so the input stays
//! free; [`Controller::poll_mcp_restart`] shows the result. `/spec edit` opens the file in
//! the in-app vim editor (`tui::embedded`).

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::agent::{
    HookHelpers, HookResult, HookView, McpServerState, McpStart, McpState, McpTools, ThreadHeader,
};
use connor_backend::check::{CheckHelpers, ComponentSummary};
use connor_backend::commands::ParsedCommand;
use connor_backend::feedback::{FeedbackLog, FeedbackSummary};
use connor_backend::scope::ScopeHelpers;
use serde_json::Value;

use super::Controller;
use crate::tui::state::{Overlay, PickItem, PickKind};
use crate::tui::system::external::{EditRequest, EditTarget};

/// Records `/feedback` shows.
const FEEDBACK_LIMIT: usize = 20;
const MCP_TITLE: &str = "MCP servers";
const COMPONENTS_TITLE: &str = "Components";

/// A running `/mcp restart`: the server name and where its result arrives.
pub struct McpRestart {
    name: String,
    rx: Receiver<Result<McpServerState, String>>,
}

/// The id, root and scope of the open thread, or of the next one (no id, the main
/// checkout), for the MCP and hooks views.
struct ThreadPlace {
    id: String,
    root: std::path::PathBuf,
    scope: String,
}

impl Controller {
    pub(super) fn inspect_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        let (action, rest) = Self::first_word(cmd.arg(0));
        match (cmd.name(), action) {
            ("mcp", None) => self.show_mcp(),
            ("mcp", Some("restart")) if !rest.is_empty() => self.restart_mcp(rest),
            ("mcp", Some(_)) => Err("use `/mcp` or `/mcp restart <name>`".to_string()),
            ("hooks", _) => self.show_hooks(),
            ("spec", Some("edit")) => self.edit_spec(Some(rest).filter(|r| !r.is_empty())),
            ("spec", _) => self.show_spec(cmd.arg(0)),
            ("components", _) => self.show_components(),
            ("feedback", _) => self.show_feedback(),
            ("pwd" | "branch", _) => {
                self.refresh_workspace();
                let status = &self.app.status;
                let (title, value) = if cmd.name() == "pwd" {
                    ("Working directory", status.directory.as_str())
                } else {
                    (
                        "Git branch",
                        status.branch.as_deref().unwrap_or("No Git branch"),
                    )
                };
                self.app.overlay = Some(Overlay::new(title, vec![value.to_string()]));
                Ok(())
            }
            ("goal", _) => self.goal(cmd.arg(0)),
            ("rename", _) => self.rename(cmd.arg(0).unwrap_or_default()),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// Shows a finished `/mcp restart`. Called on every tick.
    pub(in crate::tui::controller) fn poll_mcp_restart(&mut self) {
        let Some(restart) = &self.mcp_restart else {
            return;
        };
        let result = match restart.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the restart stopped".to_string()),
        };
        let name = restart.name.clone();
        self.mcp_restart = None;
        let text = match result {
            Ok(server) => match server.state {
                McpState::Running { tools } => {
                    format!("MCP server `{name}` is running ({} tool(s))", tools.len())
                }
                McpState::Failed { error } => format!("MCP server `{name}` did not start: {error}"),
                McpState::Starting | McpState::Stopped => {
                    format!("MCP server `{name}` did not start: unknown error")
                }
            },
            Err(reason) => format!("MCP server `{name}`: {reason}"),
        };
        self.app.transcript.notice(text);
        if self
            .app
            .overlay
            .as_ref()
            .is_some_and(|v| v.title == MCP_TITLE)
        {
            let _ = self.show_mcp();
        }
    }

    // ----- /mcp -----

    fn show_mcp(&mut self) -> Result<(), String> {
        let place = self.thread_place();
        let (servers, notes) = McpTools::status(McpStart {
            workspace_root: &place.root,
            thread_id: &place.id,
            scope: &place.scope,
        });
        self.app.overlay = Some(Overlay::new(
            MCP_TITLE,
            Self::mcp_lines(&servers, &notes, &place.scope),
        ));
        Ok(())
    }

    fn mcp_lines(servers: &[McpServerState], notes: &[String], scope: &str) -> Vec<String> {
        let mut lines = Vec::new();
        if servers.is_empty() {
            lines.push(format!(
                "No MCP servers for scope `{scope}` (`.connor.jsonc` `mcp`, root → scope)."
            ));
        } else {
            lines.push(format!(
                "{} server(s) for scope `{scope}` · `/mcp restart <name>` restarts one",
                servers.len()
            ));
        }
        for server in servers {
            lines.push(String::new());
            let state = match server.state {
                McpState::Stopped => "not started (starts with the next run)",
                _ => server.state.as_str(),
            };
            lines.push(format!("  {}  {state}", server.name));
            lines.push(format!("      command: {}", server.command.join(" ")));
            match (&server.state, &server.allowed) {
                (McpState::Running { tools }, _) if !tools.is_empty() => {
                    lines.push(format!("      tools: {}", tools.join(", ")));
                }
                (_, Some(allowed)) => {
                    lines.push(format!("      allowed tools: {}", allowed.join(", ")));
                }
                _ => {}
            }
            if let McpState::Failed { error } = &server.state {
                let mut parts = error.lines();
                lines.push(format!("      error: {}", parts.next().unwrap_or_default()));
                lines.extend(parts.map(|l| format!("             {l}")));
            }
        }
        lines.extend(notes.iter().map(|n| format!("Note: {n}")));
        lines
    }

    /// Restarts the server on the runtime; the result arrives in [`Self::poll_mcp_restart`].
    fn restart_mcp(&mut self, name: &str) -> Result<(), String> {
        self.not_running("restart an MCP server")?;
        if self.mcp_restart.is_some() {
            return Err("an MCP restart is already running".to_string());
        }
        if self.open.is_none() {
            return Err("`/mcp restart` needs an open thread".to_string());
        }
        let place = self.thread_place();
        let (configs, _) = McpTools::collect(&place.root, &place.scope);
        if !configs.contains_key(name) {
            let known: Vec<&str> = configs.keys().map(String::as_str).collect();
            return Err(if known.is_empty() {
                "no MCP server is configured for this thread".to_string()
            } else {
                format!("no MCP server `{name}` (configured: {})", known.join(", "))
            });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let server = name.to_string();
        self.bridge.handle().spawn(async move {
            let ThreadPlace { id, root, scope } = place;
            let result = McpTools::restart(
                McpStart {
                    workspace_root: &root,
                    thread_id: &id,
                    scope: &scope,
                },
                &server,
            )
            .await;
            let _ = tx.send(result);
        });
        self.mcp_restart = Some(McpRestart {
            name: name.to_string(),
            rx,
        });
        self.app.overlay = Some(Overlay::new(
            MCP_TITLE,
            vec![format!(
                "Restarting MCP server `{name}`… The result shows here when it is done."
            )],
        ));
        Ok(())
    }

    // ----- /hooks -----

    fn show_hooks(&mut self) -> Result<(), String> {
        let place = self.thread_place();
        let (hooks, notes) = HookHelpers::list(&place.root, &place.scope);
        let lines = Self::hook_lines(&hooks, &notes, &place.scope, Self::now_ms());
        self.app.overlay = Some(Overlay::new("Hooks", lines));
        Ok(())
    }

    fn hook_lines(hooks: &[HookView], notes: &[String], scope: &str, now: u64) -> Vec<String> {
        let mut lines = vec![if hooks.is_empty() {
            format!(
                "No hooks for scope `{scope}` (`hooks` in `.connor.jsonc`, root → scope, or in your `~/.connor/settings.jsonc`)."
            )
        } else {
            format!(
                "{} hook(s) for scope `{scope}`, yours first, then root first · last result in this process",
                hooks.len()
            )
        }];
        for hook in hooks {
            lines.push(String::new());
            lines.push(format!(
                "  {:<18} {}",
                hook.event.as_str(),
                hook.command.join(" ")
            ));
            let tools = if hook.tools.is_empty() {
                String::new()
            } else {
                format!(" · tools: {}", hook.tools.join(", "))
            };
            lines.push(format!(
                "      from {} · timeout {}s{tools}",
                hook.folder, hook.timeout_secs
            ));
            lines.push(match &hook.last {
                None => "      last: has not run in this process".to_string(),
                Some(run) => {
                    let result = match run.result {
                        HookResult::Blocked => "blocked",
                        HookResult::Allowed => "allowed",
                        HookResult::Context => "context",
                        HookResult::Failed => "failed",
                        HookResult::Ok => "ok",
                    };
                    let text = if run.text.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", run.text)
                    };
                    format!(
                        "      last: {result} {}{text}",
                        InspectText::ago(run.at_ms, now)
                    )
                }
            });
        }
        lines.extend(notes.iter().map(|n| format!("Note: {n}")));
        lines
    }

    // ----- /spec -----

    /// The component's `.connor.md`, with its C0008 problems first.
    fn show_spec(&mut self, component: Option<&str>) -> Result<(), String> {
        let (folder, file) = self.spec_file(component)?;
        let text = std::fs::read_to_string(self.root.join(&file))
            .map_err(|err| format!("cannot read `{file}`: {err}"))?;
        let mut lines = vec![format!("{file} · `/spec edit` opens it in the editor")];
        let findings = CheckHelpers::spec_findings(&self.root, &folder).unwrap_or_default();
        for d in &findings {
            lines.push(format!(
                "{} line {}: {}",
                d.code,
                d.line.unwrap_or(1),
                d.message
            ));
        }
        lines.push(String::new());
        lines.extend(text.lines().map(str::to_string));
        self.app.overlay = Some(Overlay::new(&format!("Spec · {folder}"), lines));
        Ok(())
    }

    /// Asks the main loop to open the `.connor.md` in the in-app editor.
    fn edit_spec(&mut self, component: Option<&str>) -> Result<(), String> {
        let (folder, file) = self.spec_file(component)?;
        let text = std::fs::read_to_string(self.root.join(&file))
            .map_err(|err| format!("cannot read `{file}`: {err}"))?;
        self.app.overlay = None;
        self.edit = Some(EditRequest {
            target: EditTarget::Spec { folder },
            text,
        });
        Ok(())
    }

    /// The `.connor.md` of `folder` as it is on disk now, for the in-app editor.
    pub(in crate::tui::controller) fn spec_file_text(
        &self,
        folder: &str,
    ) -> Result<String, String> {
        let file = InspectText::spec_path(folder);
        std::fs::read_to_string(self.root.join(&file))
            .map_err(|err| format!("cannot read `{file}`: {err}"))
    }

    /// Writes the edited `.connor.md` and reports its C0008 problems.
    pub(in crate::tui::controller) fn save_spec(
        &mut self,
        folder: &str,
        text: &str,
    ) -> Result<(), String> {
        let file = InspectText::spec_path(folder);
        let path = self.root.join(&file);
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        if old.trim_end() == text.trim_end() {
            self.app
                .transcript
                .notice(format!("`{file}` did not change"));
            return Ok(());
        }
        std::fs::write(&path, format!("{}\n", text.trim_end()))
            .map_err(|err| format!("cannot write `{file}`: {err}"))?;
        let problems = Self::spec_problems(&self.root, folder)?;
        self.app
            .transcript
            .notice(format!("saved `{file}`{problems}"));
        Ok(())
    }

    /// What is wrong with the connor block of a saved `.connor.md`, as the end of a notice.
    pub(super) fn spec_problems(root: &std::path::Path, folder: &str) -> Result<String, String> {
        let findings = CheckHelpers::spec_findings(root, folder).map_err(|err| err.to_string())?;
        if findings.is_empty() {
            return Ok("; its connor block has no problems".to_string());
        }
        let problems: Vec<String> = findings
            .iter()
            .map(|d| format!("{} line {}: {}", d.code, d.line.unwrap_or(1), d.message))
            .collect();
        Ok(format!(
            "; {} problem(s) in its connor block:\n{}",
            problems.len(),
            problems.join("\n")
        ))
    }

    /// The component folder and its `.connor.md` path: the named component, or the one
    /// that holds the scope.
    fn spec_file(&self, component: Option<&str>) -> Result<(String, String), String> {
        let list = CheckHelpers::component_list(&self.root).map_err(|err| err.to_string())?;
        let folder = match component {
            Some(name) => {
                let folder = ScopeHelpers::normalize_rel_folder(name);
                if !list.iter().any(|c| c.folder == folder) {
                    return Err(format!(
                        "no component `{folder}` (no `.connor.jsonc` there); `/components` lists them"
                    ));
                }
                folder
            }
            None => CheckHelpers::holding_component(&list, &self.scope()),
        };
        let summary = list.iter().find(|c| c.folder == folder);
        match summary.and_then(|c| c.spec_file.clone()) {
            Some(file) => Ok((folder, file)),
            None => Err(format!("component `{folder}` has no `.connor.md`")),
        }
    }

    // ----- /components -----

    fn show_components(&mut self) -> Result<(), String> {
        let list = CheckHelpers::component_list(&self.root).map_err(|err| err.to_string())?;
        self.app.overlay = Some(Self::components_view(&list, &self.scope()));
        Ok(())
    }

    fn components_view(list: &[ComponentSummary], scope: &str) -> Overlay {
        if list.is_empty() {
            return Overlay::new(
                COMPONENTS_TITLE,
                vec!["No components: no folder has a `.connor.jsonc`.".to_string()],
            );
        }
        let here = CheckHelpers::holding_component(list, scope);
        let mut lines = vec![
            format!(
                "{} component(s). Enter starts a new thread in one",
                list.len()
            ),
            String::new(),
        ];
        let mut items = Vec::new();
        for c in list {
            items.push(PickItem::new(lines.len(), c.folder.clone()));
            let mark = if c.folder == here { "*" } else { " " };
            let title = c.title.as_deref().unwrap_or("(no title)");
            lines.push(format!("{mark} {:<32} {title}", c.folder));
            let mut about = c.one_liner.clone().unwrap_or_default();
            if c.file_findings > 0 {
                about.push_str(&format!(
                    " · {} finding(s) in its .connor files",
                    c.file_findings
                ));
            }
            if c.spec_file.is_none() {
                about.push_str(" · no .connor.md");
            }
            if !about.trim().is_empty() {
                lines.push(format!("      {}", about.trim_start_matches(" · ")));
            }
        }
        let selected = items.iter().position(|i| i.id == here).unwrap_or(0);
        let mut view =
            Overlay::new(COMPONENTS_TITLE, lines).with_picks(PickKind::Components, items);
        if let Some(picker) = &mut view.picker {
            picker.selected = selected;
        }
        view
    }

    /// Enter in `/components`: a new thread scoped to the component.
    pub(in crate::tui::controller) fn start_in_component(
        &mut self,
        folder: &str,
    ) -> Result<(), String> {
        let start = std::mem::replace(&mut self.defaults.scope, folder.to_string());
        let result = self.new_thread(None);
        self.defaults.scope = start;
        result?;
        self.app
            .transcript
            .notice(format!("new thread scoped to `{folder}`"));
        Ok(())
    }

    // ----- /feedback -----

    fn show_feedback(&mut self) -> Result<(), String> {
        let summary = FeedbackLog::read(&self.root, FEEDBACK_LIMIT)
            .map_err(|err| format!("cannot read the feedback log: {err}"))?;
        let lines = InspectText::feedback(&summary, &FeedbackLog::path(&self.root), Self::now_ms());
        self.app.overlay = Some(Overlay::new("Feedback log", lines));
        Ok(())
    }

    // ----- /goal, /rename -----

    fn goal(&mut self, text: Option<&str>) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("`/goal` needs an open thread")?;
        let Some(text) = text.map(str::trim) else {
            let goal = open.header.goal.trim();
            let shown = if goal.is_empty() { "(none)" } else { goal };
            self.app
                .transcript
                .notice(format!("goal: {shown} · `/goal <text>` changes it"));
            return Ok(());
        };
        let header = ThreadHeader {
            goal: text.to_string(),
            ..open.header.clone()
        };
        self.write_header(header)?;
        self.app.transcript.notice(format!(
            "goal changed to “{text}”; the model sees it from the next call"
        ));
        Ok(())
    }

    fn rename(&mut self, raw: &str) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("`/rename` needs an open thread")?;
        let title = ThreadHeader::clean_title(raw);
        let text = match &title {
            Some(t) => format!("thread title: “{t}”"),
            None => "title removed; lists show the goal".to_string(),
        };
        let header = ThreadHeader {
            title,
            ..open.header.clone()
        };
        self.write_header(header)?;
        self.app.transcript.notice(text);
        Ok(())
    }

    /// Appends the header record and updates the open thread (its goal goes to the model).
    fn write_header(&mut self, header: ThreadHeader) -> Result<(), String> {
        self.store
            .set_header(&header)
            .map_err(|err| err.to_string())?;
        if let Some(open) = &mut self.open {
            if let Some(thread) = open.run.thread_mut() {
                thread.goal.clone_from(&header.goal);
            }
            open.header = header;
        }
        self.refresh_threads();
        Ok(())
    }

    // ----- helpers -----

    fn thread_place(&self) -> ThreadPlace {
        let (id, root) = self.open.as_ref().map_or_else(
            || (String::new(), self.root.clone()),
            |open| (open.header.id.clone(), open.thread_root.clone()),
        );
        ThreadPlace {
            id,
            root,
            scope: self.scope(),
        }
    }

    /// `restart docs` → (`restart`, `docs`).
    fn first_word(arg: Option<&str>) -> (Option<&str>, &str) {
        let Some(arg) = arg.map(str::trim).filter(|a| !a.is_empty()) else {
            return (None, "");
        };
        match arg.split_once(char::is_whitespace) {
            Some((word, rest)) => (Some(word), rest.trim()),
            None => (Some(arg), ""),
        }
    }
}

/// Text helpers of the inspect views.
struct InspectText;

impl InspectText {
    fn spec_path(folder: &str) -> String {
        if folder == "." {
            ".connor.md".to_string()
        } else {
            format!("{folder}/.connor.md")
        }
    }

    /// `12s ago`, `5m ago`, `3h ago`, `2d ago`.
    fn ago(at_ms: u64, now_ms: u64) -> String {
        let secs = now_ms.saturating_sub(at_ms) / 1000;
        match secs {
            0..60 => format!("{secs}s ago"),
            60..3600 => format!("{}m ago", secs / 60),
            3600..86_400 => format!("{}h ago", secs / 3600),
            _ => format!("{}d ago", secs / 86_400),
        }
    }

    fn feedback(summary: &FeedbackSummary, path: &Path, now: u64) -> Vec<String> {
        let mut lines = vec![format!(
            "{} decision(s) in {} (local only){}",
            summary.total,
            path.display(),
            if summary.skipped > 0 {
                format!(" · {} unreadable line(s)", summary.skipped)
            } else {
                String::new()
            }
        )];
        if summary.total == 0 {
            lines.push(String::new());
            lines.push(
                "No decisions yet. Approving an inferred edge, answering a review item or a permission prompt adds one."
                    .to_string(),
            );
            return lines;
        }
        lines.push(String::new());
        lines.push("By source:".to_string());
        for (source, decisions) in &summary.counts {
            let counts: Vec<String> = decisions.iter().map(|(d, n)| format!("{d} {n}")).collect();
            lines.push(format!("  {source:<18} {}", counts.join(" · ")));
        }
        lines.push(String::new());
        lines.push(format!("Latest {}:", summary.records.len()));
        for r in &summary.records {
            let thread = r
                .thread_id
                .as_deref()
                .map_or_default(|t| format!(" · thread {t}"));
            lines.push(format!(
                "  {:<8} {:<18} {:<12} {}",
                Self::ago(r.at_ms, now),
                r.source,
                r.decision,
                Self::subject(&r.subject)
            ));
            lines.push(format!("           scope {}{thread}", r.scope));
        }
        lines
    }

    /// A short line for a record's subject: a path, a command, an edge or a title.
    fn subject(subject: &Value) -> String {
        let text = |key: &str| subject.get(key).and_then(Value::as_str);
        let line = if let Some(argv) = subject.get("argv").and_then(Value::as_array) {
            let words: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
            format!("{} {}", text("kind").unwrap_or("command"), words.join(" "))
        } else if let Some(path) = text("path") {
            format!("{} {path}", text("kind").unwrap_or("write"))
        } else if let (Some(from), Some(to)) = (text("from"), text("to")) {
            format!("{from} → {to} ({})", text("label").unwrap_or(""))
        } else if let Some(title) = text("title") {
            format!("{title}: {}", text("answer").unwrap_or(""))
        } else {
            subject.to_string()
        };
        let line = line.replace('\n', " ");
        if line.chars().count() > 90 {
            format!("{}…", line.chars().take(90).collect::<String>())
        } else {
            line
        }
    }
}

#[cfg(test)]
#[path = "inspect_tests.rs"]
mod tests;
