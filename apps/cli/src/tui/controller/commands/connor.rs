//! Connor group (#269): `/requests`, `/check`, `/scope`, `/permissions` (#848).
//!
//! `/requests` and `/check` open windows to pick from: Enter asks what to do with a request
//! or shows the code of a finding. `/check` runs on a background thread, so
//! the input stays free; [`Controller::poll_check`] shows the result.

use std::path::Path;
use std::sync::mpsc::TryRecvError;

use connor_backend::agent::{
    AcceptRequest, ChangeRequest, GrantHelpers, PermissionFile, PermissionStore, PermissionsView,
    RequestStatus, RequestStore, ScopeView,
};
use connor_backend::check::{CheckHelpers, CheckTarget, ComponentFindings};
use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::controller::ShowThread;
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};
use crate::tui::state::{Overlay, PickItem, PickKind};

/// Lines of code shown above and below a finding.
const SNIPPET_CONTEXT: usize = 6;

impl Controller {
    pub(super) fn connor_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        let (action, rest) = Self::split_action(cmd.arg(0));
        match (cmd.name(), action) {
            ("requests", None) => self.show_requests(),
            ("requests", Some("accept")) => self.accept_request(Self::needs(rest, "id")?),
            ("requests", Some("dismiss")) => self.dismiss_request(Self::needs(rest, "id")?),
            ("requests", Some(other)) => Err(format!(
                "unknown `/requests {other}`; use `/requests`, `/requests accept <id>` or `/requests dismiss <id>`"
            )),
            ("check", _) => self.start_check(cmd.arg(0)),
            ("fleet", None) => {
                self.fleet_command();
                Ok(())
            }
            ("fleet", Some("send")) => self.fleet_send(Self::needs(rest, "thread")?),
            ("fleet", Some(other)) => Err(format!(
                "unknown `/fleet {other}`; use `/fleet` or `/fleet send <thread or component> <message>`"
            )),
            ("permissions", _) => self.show_permissions(),
            ("scope", None) => self.show_scope(),
            ("scope", Some("revoke")) => self.revoke_grant(Self::needs(rest, "item")?),
            ("scope", Some(other)) => Err(format!(
                "unknown `/scope {other}`; use `/scope` or `/scope revoke <item>` (the scope widens only through \"allow always\")"
            )),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// `/permissions` (#848): the mode to pick, and the command rules.
    fn show_permissions(&mut self) -> Result<(), String> {
        let store = PermissionStore::user()
            .ok_or("no user home folder: the permissions file cannot be found")?;
        let view = PermissionsView::of(&store);
        let mode = |id: &str, label: &str, about: &str| {
            SheetRow::Item(SheetItem {
                id: id.to_string(),
                label: label.to_string(),
                hint: if view.mode == id { "in use" } else { "" }.to_string(),
                detail: Some((about.to_string(), String::new())),
                ..SheetItem::default()
            })
        };
        let mut rows = vec![
            mode(
                "auto",
                "Run most commands without asking",
                "It asks for package installs and for what your rules say",
            ),
            mode(
                "ask",
                "Ask before every command",
                "Except those your rules allow",
            ),
        ];
        if let Some(why) = &view.mode_overridden {
            rows.push(SheetRow::Head("Cannot be changed here".to_string()));
            rows.push(SheetRow::Text(why.clone()));
        }
        rows.push(SheetRow::Head("Now".to_string()));
        rows.extend(view.lines().into_iter().map(SheetRow::Text));
        let mut sheet = Sheet {
            kind: SheetKind::Permissions,
            title: "Permissions".to_string(),
            subtitle: "for every project on this computer".to_string(),
            rows,
            query: None,
            selected: 0,
            choice: None,
            ask: None,
        };
        sheet.select(&view.mode);
        self.app.overlay = None;
        self.app.sheet = Some(sheet);
        Ok(())
    }

    /// Enter in the permissions list: saves the mode. The rules of the file stay.
    pub(in crate::tui::controller) fn set_permission_mode(
        &mut self,
        mode: &str,
    ) -> Result<(), String> {
        let store = PermissionStore::user()
            .ok_or("no user home folder: the permissions file cannot be found")?;
        if let Some(why) = PermissionsView::of(&store).mode_overridden {
            return Err(why);
        }
        let file = PermissionFile {
            mode: Some(mode.to_string()),
            ..store.load()?
        };
        store.save(&file)?;
        self.app.sheet = None;
        self.app.status = self.status();
        self.app.transcript.notice(if mode == "ask" {
            "Connor asks before every command, except those your rules allow".to_string()
        } else {
            "Connor runs most commands without asking".to_string()
        });
        Ok(())
    }

    /// Enter in a window: acts on the selected row.
    pub(in crate::tui::controller) fn overlay_pick(&mut self) -> Result<(), String> {
        let Some((kind, item)) = self.app.overlay.as_ref().and_then(|v| v.picked()) else {
            return Ok(());
        };
        let PickItem { id, act, .. } = item.clone();
        if let Some(act) = act {
            return self.run_act(act);
        }
        match kind {
            PickKind::Requests => self.request_menu(&id),
            PickKind::Findings => self.show_snippet(&id),
            PickKind::Rewind => self.rewind_to(&id),
            PickKind::Components => self.start_in_component(&id),
            PickKind::TerminalSetup => self.write_terminal_setup(),
            PickKind::ReviewFindings => self.show_review_snippet(&id),
            PickKind::Queue => self.item_menu(&id),
            PickKind::Grants => {
                self.ask_revoke(&id);
                Ok(())
            }
        }
    }

    /// Enter on a change request.
    fn request_menu(&mut self, id: &str) -> Result<(), String> {
        let request = RequestStore::new(&self.root)
            .list(Some(RequestStatus::Open))
            .into_iter()
            .find(|r| r.id == id)
            .ok_or("this request is not open any more")?;
        self.app.choice = Some(Panel::menu(
            request.title.lines().next().unwrap_or_default(),
            vec![format!("For {}", request.component)],
            vec![
                PanelOption::new(
                    "Start a thread for it",
                    PanelAct::Run(format!("requests accept {id}")),
                ),
                PanelOption::new(
                    "Dismiss it",
                    PanelAct::Run(format!("requests dismiss {id}")),
                ),
                PanelOption::new("Leave it", PanelAct::Close),
            ],
        ));
        Ok(())
    }

    /// Enter on an "always" approval in `/scope`: asks before it is forgotten.
    fn ask_revoke(&mut self, number: &str) {
        self.app.choice = Some(Panel::menu(
            "Ask again from now on?",
            vec!["Connor asks the next time this comes up in this thread.".to_string()],
            vec![
                PanelOption::new("Ask again", PanelAct::Run(format!("scope revoke {number}"))),
                PanelOption::new("Keep it allowed", PanelAct::Close),
            ],
        ));
    }

    /// Shows a finished `/check`. Called on every tick.
    pub(in crate::tui::controller) fn poll_check(&mut self) {
        let Some(rx) = &self.check else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the check stopped".to_string()),
        };
        self.check = None;
        let waiting = self
            .app
            .overlay
            .as_ref()
            .is_some_and(|v| v.title == CHECK_TITLE && v.picker.is_none());
        match result {
            Ok(found) if waiting => self.app.overlay = Some(Self::findings_view(&found)),
            Ok(found) => self.app.transcript.notice(format!(
                "connor check `{}`: {} finding(s); `/check {}` shows them",
                found.component,
                found.diagnostics.len(),
                found.component
            )),
            Err(reason) => {
                if waiting {
                    self.app.overlay = None;
                }
                self.app
                    .transcript
                    .notice(format!("connor check failed: {reason}"));
            }
        }
    }

    // ----- /requests -----

    fn show_requests(&mut self) -> Result<(), String> {
        let requests = RequestStore::new(&self.root).list(Some(RequestStatus::Open));
        self.app.overlay = Some(Self::requests_view(&requests, self.current_thread()));
        Ok(())
    }

    fn requests_view(requests: &[ChangeRequest], thread: Option<&str>) -> Overlay {
        if requests.is_empty() {
            return Overlay::new(REQUESTS_TITLE, vec!["No open change requests.".to_string()]);
        }
        let mut lines = vec![
            format!(
                "{} open. Threads asked for these changes in parts they may not edit.",
                requests.len()
            ),
            String::new(),
        ];
        let mut items = Vec::new();
        for r in requests {
            items.push(PickItem::new(lines.len(), r.id.clone()));
            let title = r.title.lines().next().unwrap_or_default();
            lines.push(format!("{}  {title}", r.component));
            let from = if Some(r.from_thread.as_str()) == thread {
                "this thread".to_string()
            } else {
                format!("thread {}", r.from_thread)
            };
            lines.push(format!(
                "      from {from} in {}, id {}",
                r.from_scope, r.id
            ));
        }
        Overlay::new(REQUESTS_TITLE, lines).with_picks(PickKind::Requests, items)
    }

    /// Opens the request as a new thread scoped to its component and switches to it.
    fn accept_request(&mut self, id: &str) -> Result<(), String> {
        self.not_running("accept a change request")?;
        let accepted = RequestStore::new(&self.root)
            .accept(AcceptRequest {
                id,
                provider: self.defaults.settings.provider.as_str().to_string(),
                model: self.defaults.settings.model.clone(),
                worktree: self.defaults.worktree,
            })
            .map_err(|err| err.to_string())?;
        let lock = self.lock_thread(&accepted.header.id)?;
        self.show(ShowThread {
            lock,
            header: accepted.header,
            thread: accepted.thread,
            saved: 0,
        })?;
        self.app.transcript.notice(format!(
            "opened change request `{}` as this thread, scoped to `{}`; its details go with your first message",
            accepted.request.id, accepted.request.component
        ));
        Ok(())
    }

    fn dismiss_request(&mut self, id: &str) -> Result<(), String> {
        let request = RequestStore::new(&self.root)
            .dismiss(id)
            .map_err(|err| err.to_string())?;
        self.app.transcript.notice(format!(
            "dismissed change request `{}` for `{}`",
            request.id, request.component
        ));
        if self
            .app
            .overlay
            .as_ref()
            .is_some_and(|v| v.title == REQUESTS_TITLE)
        {
            let selected = self
                .app
                .overlay
                .as_ref()
                .and_then(|v| v.picker.as_ref())
                .map_or(0, |p| p.selected);
            self.show_requests()?;
            if let Some(picker) = self.app.overlay.as_mut().and_then(|v| v.picker.as_mut()) {
                picker.selected = selected.min(picker.items.len().saturating_sub(1));
            }
        }
        Ok(())
    }

    // ----- /check -----

    /// Starts `connor check` (all stages) on a background thread; the overlay says it runs.
    fn start_check(&mut self, component: Option<&str>) -> Result<(), String> {
        if self.check.is_some() {
            return Err("a check is already running".to_string());
        }
        let target = match component {
            Some(name) => CheckTarget::Named(name.to_string()),
            None => CheckTarget::Holding(self.scope()),
        };
        let what = match &target {
            CheckTarget::Named(name) => format!("component `{name}`"),
            CheckTarget::Holding(scope) => format!("the component that holds `{scope}`"),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let root = self.root.clone();
        let scip = self.scip.clone();
        std::thread::spawn(move || {
            let result =
                CheckHelpers::run_component(&root, &scip, &target).map_err(|err| err.to_string());
            let _ = tx.send(result);
        });
        self.check = Some(rx);
        self.app.overlay = Some(Overlay::new(
            CHECK_TITLE,
            vec![
                format!("Running connor check (all stages) for {what}…"),
                "The first run builds the code index and can take a while. Esc closes this; the result shows when it is done.".to_string(),
            ],
        ));
        Ok(())
    }

    fn findings_view(found: &ComponentFindings) -> Overlay {
        let index: Vec<String> = found
            .index
            .iter()
            .map(|i| {
                let how = if i.from_cache { "cached" } else { "built" };
                format!("{} {how} in {} ms", i.indexer, i.built_ms)
            })
            .collect();
        let mut lines = vec![format!(
            "connor check · component `{}` · {} finding(s){}",
            found.component,
            found.diagnostics.len(),
            if index.is_empty() {
                String::new()
            } else {
                format!(" · index: {}", index.join(", "))
            }
        )];
        lines.push(CheckHelpers::claims_summary(&found.claims));
        if found.diagnostics.is_empty() {
            lines.push(String::new());
            lines.push("No findings.".to_string());
            return Overlay::new(CHECK_TITLE, lines);
        }
        lines.push("Enter shows the code around a problem.".to_string());
        lines.push(String::new());
        let mut items = Vec::new();
        for d in &found.diagnostics {
            let at = d
                .line
                .map_or_else(|| d.file.clone(), |line| format!("{}:{line}", d.file));
            items.push(PickItem::new(
                lines.len(),
                format!("{}:{}", d.file, d.line.unwrap_or(1)),
            ));
            lines.push(format!("{} {at}", d.code));
            lines.push(format!("      {}", d.message));
            if let Some(help) = &d.help {
                lines.push(format!("      help: {help}"));
            }
        }
        Overlay::new(CHECK_TITLE, lines).with_picks(PickKind::Findings, items)
    }

    /// `file:line` → the code around it, the line marked.
    fn show_snippet(&mut self, at: &str) -> Result<(), String> {
        let (file, line) = at
            .rsplit_once(':')
            .and_then(|(f, l)| Some((f, l.parse::<usize>().ok()?)))
            .ok_or_else(|| format!("cannot read the location `{at}`"))?;
        let view = Self::snippet_view(&self.root, file, line)?;
        self.app.overlay = Some(view.over(self.app.overlay.take()));
        Ok(())
    }

    pub(in crate::tui::controller) fn snippet_view(
        root: &Path,
        file: &str,
        line: usize,
    ) -> Result<Overlay, String> {
        if file.split('/').any(|part| part == "..") {
            return Err(format!("`{file}` is outside the repo"));
        }
        let text = std::fs::read_to_string(root.join(file))
            .map_err(|err| format!("cannot read `{file}`: {err}"))?;
        let first = line.saturating_sub(SNIPPET_CONTEXT).max(1);
        let lines = text
            .lines()
            .enumerate()
            .map(|(at, code)| (at + 1, code))
            .skip(first - 1)
            .take(SNIPPET_CONTEXT * 2 + 1)
            .map(|(n, code)| {
                let mark = if n == line { '>' } else { ' ' };
                format!("{mark}{n:>5}  {code}")
            })
            .collect();
        Ok(Overlay::new(&format!("{file}:{line}"), lines))
    }

    // ----- /scope -----

    fn show_scope(&mut self) -> Result<(), String> {
        let view = self.scope_view()?;
        self.app.overlay = Some(Self::scope_overlay(&view));
        Ok(())
    }

    fn scope_view(&self) -> Result<ScopeView, String> {
        let thread = self
            .open
            .as_ref()
            .ok_or("`/scope` needs an open thread")?
            .run
            .thread()
            .ok_or("the scope shows when the run ends")?;
        Ok(GrantHelpers::scope_view(&self.root, thread))
    }

    fn scope_overlay(view: &ScopeView) -> Overlay {
        let mut lines = vec![format!("Scope: {}", view.scope)];
        if let Some(base) = &view.base_scope {
            lines.push(format!(
                "  (started as `{base}`; \"allow always\" on writes widened it)"
            ));
        }
        lines.push(String::new());
        lines.push("Components, root → scope:".to_string());
        for link in &view.chain {
            let about = link
                .one_liner
                .as_deref()
                .or(link.title.as_deref())
                .unwrap_or("");
            lines.push(format!("  {:<28} {about}", link.folder));
        }
        lines.push(String::new());
        lines.push("Writes without asking:".to_string());
        lines.extend(view.writable.iter().map(|w| format!("  {w}")));
        lines.push(String::new());
        let mut items = Vec::new();
        if view.grants.is_empty() {
            lines.push("Allowed always: nothing yet".to_string());
        } else {
            lines.push("Allowed always in this thread:".to_string());
            for (at, grant) in view.grants.iter().enumerate() {
                items.push(PickItem::new(lines.len(), (at + 1).to_string()));
                lines.push(format!(
                    "{:>2}. {:<12} {}",
                    at + 1,
                    grant.kind.as_str(),
                    grant.label
                ));
            }
        }
        Overlay::new("Scope", lines).with_picks(PickKind::Grants, items)
    }

    /// `item` = the grant's number in `/scope`, its label, or its value.
    fn revoke_grant(&mut self, item: &str) -> Result<(), String> {
        self.not_running("revoke an approval")?;
        let open = self.open.as_mut().ok_or("`/scope` needs an open thread")?;
        let thread = open.run.thread_mut().ok_or("a run is in progress")?;
        let grants = GrantHelpers::list(thread);
        let grant = item
            .parse::<usize>()
            .ok()
            .and_then(|n| grants.get(n.wrapping_sub(1)))
            .or_else(|| grants.iter().find(|g| g.label == item || g.value == item))
            .ok_or_else(|| format!("no remembered approval `{item}`; `/scope` lists them"))?
            .clone();
        GrantHelpers::revoke(thread, grant.kind, &grant.value).map_err(|err| err.to_string())?;
        open.saved = self
            .store
            .save(thread, open.saved)
            .map_err(|err| err.to_string())?;
        self.app.status.scope = self.scope();
        self.app.transcript.notice(format!(
            "revoked {} `{}`; scope is `{}`",
            grant.kind.as_str(),
            grant.label,
            self.app.status.scope
        ));
        self.show_scope()
    }

    // ----- helpers -----

    fn current_thread(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.header.id.as_str())
    }

    /// `accept abc` → (`accept`, `abc`).
    pub(super) fn split_action(arg: Option<&str>) -> (Option<&str>, &str) {
        let Some(arg) = arg.map(str::trim).filter(|a| !a.is_empty()) else {
            return (None, "");
        };
        match arg.split_once(char::is_whitespace) {
            Some((action, rest)) => (Some(action), rest.trim()),
            None => (Some(arg), ""),
        }
    }

    pub(super) fn needs<'a>(value: &'a str, name: &str) -> Result<&'a str, String> {
        if value.is_empty() {
            Err(format!("needs <{name}>"))
        } else {
            Ok(value)
        }
    }
}

const REQUESTS_TITLE: &str = "Change requests";
const CHECK_TITLE: &str = "connor check";

#[cfg(test)]
impl Controller {
    /// Runs one command line of this group, as Enter would.
    fn connor_command_line(&mut self, line: &str) -> Result<(), String> {
        match connor_backend::commands::CommandHelpers::parse(
            line,
            connor_backend::commands::Surface::Tui,
        ) {
            Ok(connor_backend::commands::CommandLine::Command(cmd)) => self.run_command(&cmd),
            other => Err(format!("not a command: {other:?}")),
        }
    }
}

#[cfg(test)]
#[path = "connor_tests.rs"]
mod tests;
