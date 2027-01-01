//! Setup group (#263 P2): `/init` and custom commands (`.connor/commands/*.md`).
//!
//! `/init` reads the code on a background task ([`Controller::poll_init`] shows the
//! result). A missing `.connor.md` is written at once; for an existing one the thread's
//! model proposes new prose, the window shows the diff and asks whether to write
//! it. A custom command sends its expanded prompt as the user message; its `scope`
//! starts a new thread there, its `model` switches the thread first.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::commands::{CustomCommand, CustomCommands, ParsedCommand};
use connor_backend::init::{
    ApplyProposal, InitTarget, RefreshInput, SpecInitHelpers, SpecProposal,
};
use connor_backend::llm::{JsonAskInput, ModelClient, StructuredHelpers};
use connor_backend::scip::ScipIndex;

use super::Controller;
use crate::init_preview::{AutoPlan, AutoPreview, PlanRun, Scanned};
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::state::{Focus, Overlay};

pub(in crate::tui) const INIT_TITLE: &str = "Init";

const NO_INIT: &str = "Thread changed. Run /init --auto --refresh again.";

/// What a finished `/init` task found.
pub enum InitDone {
    Created { file: String, content: String },
    Proposal(SpecProposal),
    Progress(String),
    Planned(Box<AutoRun>),
    Preview(String, AutoPreview),
}

/// Where `/init` is.
#[derive(Default)]
pub enum InitState {
    #[default]
    Idle,
    /// Its task runs; the result arrives here.
    Asking(InitTask),
    /// The proposal waits for the user, in its window or until `/init` shows it.
    Proposed(SpecProposal),
    /// The scan of `/init --auto --refresh` waits for the user's choice.
    Planned(Box<AutoRun>),
    Preview(String, AutoPreview),
}

/// A scanned `/init --auto --refresh`, with the model that runs it.
pub struct AutoRun {
    owner: String,
    label: String,
    plan: Box<AutoPlan>,
    client: Arc<ModelClient>,
    model: String,
    max_calls: Option<usize>,
}

pub struct InitTask {
    result: Receiver<Result<InitDone, String>>,
    // Closing the UI drops the only receiver and cancels all preview requests.
    _preview: Option<tokio::sync::watch::Receiver<()>>,
}

/// What the background task needs.
struct InitWork {
    root: std::path::PathBuf,
    scip: Arc<ScipIndex>,
    target: InitTarget,
    /// The thread's client and model; needed only when the file exists.
    model: Option<(Arc<ModelClient>, String)>,
}

impl Controller {
    pub(super) fn setup_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "init" if cmd.arg(0) == Some("--auto") && cmd.arg(1) == Some("--stop") => {
                if !matches!(self.init, InitState::Asking(_)) {
                    return Err("No /init is running".into());
                }
                // Dropping the task cancels its requests.
                self.init = InitState::Idle;
                if self.overlay_is(INIT_TITLE) {
                    self.app.overlay = None;
                }
                self.app
                    .transcript
                    .notice("/init stopped. The finished work is saved.".to_string());
                Ok(())
            }
            "init"
                if cmd.arg(0) == Some("--auto")
                    && cmd.arg(1).and_then(|a| a.split_whitespace().next())
                        == Some("--refresh") =>
            {
                self.start_auto_refresh(cmd.arg(1).unwrap_or_default())
            }
            "init" if cmd.arg(1).is_some() || cmd.arg(0).is_some_and(|a| a.starts_with("--")) => {
                Err("Use /init [component] or /init --auto --refresh".into())
            }
            "init" => self.start_init(cmd.arg(0)),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    fn start_auto_refresh(&mut self, options: &str) -> Result<(), String> {
        if matches!(self.init, InitState::Asking(_)) {
            return Err("An /init is already running".into());
        }
        if self.scope() != "." {
            return Err("Open a root thread for /init --auto --refresh".into());
        }
        let owner = self
            .open
            .as_ref()
            .ok_or("Open a root thread first")?
            .header
            .id
            .clone();
        if options.trim() == "--refresh" {
            let window = match &self.init {
                InitState::Preview(id, preview) if id == &owner => Some(Self::auto_window(preview)),
                InitState::Planned(run) if run.owner == owner => Some(Self::plan_window(run)),
                _ => None,
            };
            if let Some((view, panel)) = window {
                self.app.overlay = Some(view);
                self.app.choice = Some(panel);
                return Ok(());
            }
        }
        let mut args = options.split_whitespace().skip(1);
        let mut agent = "thread";
        let mut limit = None;
        let mut component = None;
        while let Some(key) = args.next() {
            match key {
                "--agent" => {
                    agent = args
                        .next()
                        .ok_or("Specify thread, cli:<id> or provider/model")?;
                }
                "--max-calls" => {
                    limit = Some(
                        args.next()
                            .and_then(|n| n.parse::<usize>().ok())
                            .ok_or("Expected a nonnegative call limit")?,
                    );
                }
                "--component" => {
                    let folder = args.next().ok_or("Specify a component folder")?;
                    component = Some(folder.trim_end_matches('/').to_string());
                }
                _ => {
                    return Err(format!(
                        "Unknown option {key}. Use --component, --agent or --max-calls."
                    ));
                }
            }
        }
        let header = self.refresh_agent(agent)?;
        let label = format!("EGM · {} {}", header.provider, header.model);
        let client = if agent == "thread" {
            self.init_model(".connor.md")?.0
        } else {
            self.client_for(&header)?
        };
        let root = self.root.clone();
        let model = header.model;
        let title = label.clone();
        self.auto_task(
            vec![
                title,
                "Scanning the main checkout; no model is asked yet…".into(),
            ],
            move |_, _| {
                Ok(match AutoPlan::scan(&root, component.as_deref())? {
                    Scanned::Setup(preview) => InitDone::Preview(owner, preview),
                    Scanned::Plan(plan) => InitDone::Planned(Box::new(AutoRun {
                        owner,
                        label,
                        plan,
                        client,
                        model,
                        max_calls: limit,
                    })),
                })
            },
        );
        Ok(())
    }

    /// Runs `work` in the background and shows its progress in the window.
    fn auto_task(
        &mut self,
        lines: Vec<String>,
        work: impl FnOnce(
            tokio::sync::watch::Sender<()>,
            &(dyn Fn(String) + Sync),
        ) -> Result<InitDone, String>
        + Send
        + 'static,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop, lifetime) = tokio::sync::watch::channel(());
        self.bridge.handle().spawn_blocking(move || {
            let result = work(stop, &|line| {
                let _ = tx.send(Ok(InitDone::Progress(line)));
            });
            let _ = tx.send(result);
        });
        self.init = InitState::Asking(InitTask {
            result: rx,
            _preview: Some(lifetime),
        });
        self.app.overlay = Some(Overlay::new(INIT_TITLE, lines));
    }

    /// The choice under the scan: the changed components, or all.
    pub(in crate::tui::controller) fn run_init_plan(&mut self, all: bool) -> Result<(), String> {
        let run = match std::mem::take(&mut self.init) {
            InitState::Planned(run) => *run,
            other => {
                self.init = other;
                return Ok(());
            }
        };
        let AutoRun {
            owner,
            label,
            plan,
            client,
            model,
            max_calls,
        } = run;
        if !self.owns_init(&owner) {
            return Err(NO_INIT.into());
        }
        let lines = vec![label.clone(), "Starting…".into()];
        self.auto_task(lines, move |stop, progress| {
            let input = PlanRun {
                client,
                model,
                max_calls,
                all,
                stop,
            };
            plan.run(input, |line| progress(format!("{label}\n{line}")))
                .map(|preview| InitDone::Preview(owner, preview))
        });
        Ok(())
    }

    fn owns_init(&self, owner: &str) -> bool {
        self.scope() == "."
            && self
                .open
                .as_ref()
                .is_some_and(|open| open.header.id == owner)
    }

    fn plan_window(run: &AutoRun) -> (Overlay, Panel) {
        let AutoRun { label, plan, .. } = run;
        let mut lines = vec![label.clone()];
        lines.extend(plan.summary().lines().map(str::to_owned));
        let mut options = Vec::new();
        for (name, work, all) in [
            ("Run the changed components", &plan.changed, false),
            ("Review all components", &plan.all, true),
        ] {
            if work.requests > 0 {
                options.push(
                    PanelOption::new(name, PanelAct::RunInit(all))
                        .detail(format!("~{} requests", work.requests)),
                );
            }
        }
        options.push(PanelOption::new("Cancel", PanelAct::DropProposal));
        let panel = Panel::menu("What must the model do?".to_string(), Vec::new(), options);
        (Overlay::new(INIT_TITLE, lines), panel.of_window())
    }

    /// The components of the preview, to apply one of them.
    pub(in crate::tui::controller) fn pick_init_component(&mut self) {
        let InitState::Preview(_, preview) = &self.init else {
            return;
        };
        let (view, _) = Self::auto_window(preview);
        let options = preview
            .components()
            .into_iter()
            .map(|folder| PanelOption::new(folder.clone(), PanelAct::ApplyInit(folder)))
            .chain([PanelOption::new("Drop changes", PanelAct::DropProposal)])
            .collect();
        self.app.overlay = Some(view);
        self.app.choice = Some(
            Panel::menu("Apply which component?".to_string(), Vec::new(), options).of_window(),
        );
    }

    /// Writes one component's contract and shows what is left.
    pub(in crate::tui::controller) fn apply_init_component(
        &mut self,
        folder: &str,
    ) -> Result<(), String> {
        let InitState::Preview(id, mut preview) = std::mem::take(&mut self.init) else {
            return Ok(());
        };
        if !self.owns_init(&id) {
            return Err(NO_INIT.into());
        }
        let done = preview.apply_one(folder);
        if preview.diff().is_empty() {
            self.app.overlay = None;
        } else {
            let (view, panel) = Self::auto_window(&preview);
            self.app.overlay = Some(view);
            self.app.choice = Some(panel);
            self.init = InitState::Preview(id, preview);
        }
        done?;
        self.app
            .transcript
            .notice(format!("/init wrote the contract of {folder}."));
        Ok(())
    }

    fn auto_window(preview: &AutoPreview) -> (Overlay, Panel) {
        let mut lines = preview
            .summary
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        lines.extend(preview.diff().lines().map(str::to_string));
        let view = Overlay {
            diff: true,
            ..Overlay::new(INIT_TITLE, lines)
        };
        let mut options = vec![
            PanelOption::new("Drop changes", PanelAct::DropProposal),
            PanelOption::new("Apply changes", PanelAct::WriteProposal),
        ];
        if !preview.setup && preview.components().len() > 1 {
            options.push(PanelOption::new("Apply one component…", PanelAct::PickInit));
        }
        let panel = Panel::menu(
            "Apply these changes to the main checkout?".to_string(),
            vec![],
            options,
        )
        .of_window();
        (view, panel)
    }

    // ----- /init -----

    fn start_init(&mut self, component: Option<&str>) -> Result<(), String> {
        if matches!(self.init, InitState::Asking(_)) {
            return Err("an /init is already running".to_string());
        }
        let target = SpecInitHelpers::target(&self.root, &self.scope(), component)
            .map_err(|err| err.to_string())?;
        if let InitState::Proposed(proposal) = &self.init
            && proposal.file == target.file
        {
            let (view, ask) = Self::proposal_window(proposal);
            self.app.overlay = Some(view);
            self.app.choice = Some(ask);
            return Ok(());
        }
        let model = match &target.existing {
            None => None,
            Some(_) => Some(self.init_model(&target.file)?),
        };
        let what = if model.is_some() {
            format!(
                "Asking the thread's model to improve `{}`… Nothing is written before you confirm.",
                target.file
            )
        } else {
            format!(
                "`{}` does not exist: drafting it from the code as `connor init` does…",
                target.file
            )
        };
        let work = InitWork {
            root: self.root.clone(),
            scip: self.scip.clone(),
            target,
            model,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let _ = tx.send(Self::init_work(work).await);
        });
        self.init = InitState::Asking(InitTask {
            result: rx,
            _preview: None,
        });
        self.app.overlay = Some(Overlay::new(
            INIT_TITLE,
            vec![
                what,
                "The first run builds the code index and can take a while.".to_string(),
            ],
        ));
        Ok(())
    }

    /// The open thread's client and model (a refresh asks it).
    fn init_model(&self, file: &str) -> Result<(Arc<ModelClient>, String), String> {
        let open = self.open.as_ref().ok_or_else(|| {
            format!("`{file}` exists; open or start a thread so its model can propose new text")
        })?;
        let client = open
            .client
            .clone()
            .map_err(|reason| format!("cannot call the model: {reason}"))?;
        Ok((client, open.header.model.clone()))
    }

    async fn init_work(work: InitWork) -> Result<InitDone, String> {
        let InitWork {
            root,
            scip,
            target,
            model,
        } = work;
        let folder = target.component.clone();
        let blocking_root = root.clone();
        let uses = tokio::task::spawn_blocking(move || {
            SpecInitHelpers::real_uses(&blocking_root, &scip, &folder)
        })
        .await
        .map_err(|err| format!("the /init task stopped: {err}"))?
        .map_err(|err| err.to_string())?;
        let Some((client, model)) = model else {
            let content =
                SpecInitHelpers::create(&root, &target, &uses).map_err(|err| err.to_string())?;
            return Ok(InitDone::Created {
                file: target.file,
                content,
            });
        };
        let input = RefreshInput {
            workspace_root: &root,
            target: &target,
            uses: &uses,
        };
        let ask = SpecInitHelpers::refresh_ask(&input).map_err(|err| err.to_string())?;
        let answer = StructuredHelpers::ask_json(&JsonAskInput {
            client: &client,
            model: &model,
            system: &ask.system,
            user: &ask.user,
            schema: &ask.schema,
            max_tokens: 0,
        })
        .await
        .map_err(|err| format!("the model did not answer: {err}"))?;
        SpecInitHelpers::proposal(&input, &answer)
            .map(InitDone::Proposal)
            .map_err(|err| err.to_string())
    }

    /// Shows a finished `/init`: in its window while that is still open, else as a notice,
    /// so it never takes the keys from what the user does now. Called on every tick.
    pub(in crate::tui::controller) fn poll_init(&mut self) {
        let InitState::Asking(rx) = &self.init else {
            return;
        };
        let result = match rx.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the /init task stopped".to_string()),
        };
        if let Ok(InitDone::Progress(line)) = &result {
            if self.overlay_is(INIT_TITLE) {
                self.app.overlay = Some(Overlay::new(
                    INIT_TITLE,
                    line.lines()
                        .chain(["Preview only · No files applied · Stop: /init --auto --stop"])
                        .map(str::to_owned)
                        .collect(),
                ));
            }
            return;
        }
        self.init = InitState::Idle;
        let waiting = matches!(self.app.focus(), Focus::Overlay) && self.overlay_is(INIT_TITLE);
        match result {
            Ok(InitDone::Progress(_)) => {}
            Ok(InitDone::Planned(run)) => {
                if !self.owns_init(&run.owner) {
                    self.app
                        .transcript
                        .notice("Thread changed. Discarded the /init scan.".to_string());
                    return;
                }
                if waiting {
                    let (view, panel) = Self::plan_window(&run);
                    self.app.overlay = Some(view);
                    self.app.choice = Some(panel.unasked());
                } else {
                    self.app
                        .transcript
                        .notice("Run /init --auto --refresh again to see the plan.".to_string());
                }
                self.init = InitState::Planned(run);
            }
            Ok(InitDone::Preview(id, preview)) => {
                if self.open.as_ref().is_none_or(|open| open.header.id != id) {
                    self.app
                        .transcript
                        .notice("Thread changed. Discarded /init preview.".to_string());
                    return;
                }
                if preview.diff().is_empty() {
                    if waiting {
                        self.app.overlay = None;
                    }
                    self.app
                        .transcript
                        .notice(format!("{} · No changes.", preview.summary));
                    return;
                }
                if waiting {
                    let (view, panel) = Self::auto_window(&preview);
                    self.app.overlay = Some(view);
                    self.app.choice = Some(panel.unasked());
                } else {
                    self.app
                        .transcript
                        .notice("Run /init --auto --refresh again to see the preview.".to_string());
                }
                self.init = InitState::Preview(id, preview);
            }
            Ok(InitDone::Created { file, content }) => {
                self.app
                    .transcript
                    .notice(format!("/init wrote `{file}` (`connor init` draft)"));
                let mut lines = vec![format!("Wrote `{file}`:"), String::new()];
                lines.extend(content.lines().map(str::to_string));
                if waiting {
                    self.app.overlay = Some(Overlay::new(INIT_TITLE, lines));
                }
            }
            Ok(InitDone::Proposal(proposal)) if proposal.diff.is_empty() => {
                if waiting {
                    self.app.overlay = None;
                }
                self.app.transcript.notice(format!(
                    "/init: the model proposes no change to `{}`",
                    proposal.file
                ));
            }
            Ok(InitDone::Proposal(proposal)) => {
                if waiting {
                    let (view, ask) = Self::proposal_window(&proposal);
                    self.app.overlay = Some(view);
                    self.app.choice = Some(ask.unasked());
                } else {
                    self.app.transcript.notice(format!(
                        "/init has a proposal for `{}`. Nothing is written yet: the same /init shows it",
                        proposal.file
                    ));
                }
                self.init = InitState::Proposed(proposal);
            }
            Err(reason) => {
                if waiting {
                    self.app.overlay = Some(Overlay::new(
                        INIT_TITLE,
                        vec!["Stopped · No preview applied".into(), reason.clone()],
                    ));
                }
                self.app
                    .transcript
                    .notice(format!("/init failed: {reason}"));
            }
        }
    }

    /// The proposal's diff, and the question under it.
    fn proposal_window(proposal: &SpecProposal) -> (Overlay, Panel) {
        let ask = Panel::menu(
            format!("Write this to {}?", proposal.file),
            Vec::new(),
            vec![
                PanelOption::new("Write it", PanelAct::WriteProposal),
                PanelOption::new("Drop it", PanelAct::DropProposal),
            ],
        );
        (Self::proposal_view(proposal), ask.of_window())
    }

    fn proposal_view(proposal: &SpecProposal) -> Overlay {
        let mut lines = vec![
            format!(
                "Proposed `{}`. The ```connor block stays as it is{}.",
                proposal.file,
                if proposal.added_uses.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; missing real `uses` added: {}",
                        proposal.added_uses.join(", ")
                    )
                }
            ),
            String::new(),
        ];
        lines.extend(proposal.diff.lines().map(str::to_string));
        Overlay {
            diff: true,
            ..Overlay::new(INIT_TITLE, lines)
        }
    }

    /// "Write it" under the `/init` proposal.
    pub(in crate::tui::controller) fn write_proposal(&mut self) -> Result<(), String> {
        let proposal = match std::mem::take(&mut self.init) {
            InitState::Preview(id, preview) => {
                if self.scope() != "." || self.open.as_ref().is_none_or(|open| open.header.id != id)
                {
                    return Err("Thread changed. Run /init --auto --refresh again.".into());
                }
                let follow = if preview.setup {
                    " Repeat /init --auto --refresh to analyze the new components."
                } else {
                    ""
                };
                let count = preview.apply()?;
                self.app.transcript.notice(format!(
                    "/init wrote {count} files in the main checkout.{follow}"
                ));
                return Ok(());
            }
            InitState::Proposed(proposal) => proposal,
            other => {
                self.init = other;
                return Ok(());
            }
        };
        let SpecProposal {
            component,
            base,
            content,
            ..
        } = proposal;
        let file = SpecInitHelpers::apply(
            &self.root,
            &ApplyProposal {
                component,
                base,
                content,
            },
        )
        .map_err(|err| format!("/init did not write: {err}"))?;
        self.app.transcript.notice(format!("/init wrote `{file}`"));
        Ok(())
    }

    /// "Drop it", or Esc, under the `/init` proposal.
    pub(in crate::tui::controller) fn drop_proposal(&mut self) {
        if matches!(
            self.init,
            InitState::Proposed(_) | InitState::Planned(_) | InitState::Preview(..)
        ) {
            self.init = InitState::Idle;
        }
    }

    // ----- custom commands -----

    /// Reads the custom commands of the current scope again.
    pub(in crate::tui::controller) fn reload_custom(&mut self) {
        self.app.custom = CustomCommands::load(&self.root, &self.scope());
    }

    /// The input as a custom command line, read from disk now.
    pub(in crate::tui::controller) fn custom_line(&mut self) -> Option<(CustomCommand, String)> {
        let text = self.app.input.text();
        if !text.trim_start().starts_with('/') {
            return None;
        }
        self.reload_custom();
        self.app
            .custom
            .parse(self.app.input.text())
            .map(|(cmd, args)| (cmd.clone(), args))
    }

    /// Enter on a custom command line. An error keeps the input.
    pub(in crate::tui::controller) fn submit_custom(
        &mut self,
        (cmd, args): (CustomCommand, String),
    ) -> Result<(), String> {
        let typed = self.app.input.take();
        self.remember(&typed);
        self.app.popup = crate::tui::state::Popup::default();
        if let Err(reason) = self.run_custom(&cmd, &args) {
            self.app.input.restore(typed);
            self.app.flash = Some(reason);
        }
        Ok(())
    }

    fn run_custom(&mut self, cmd: &CustomCommand, args: &str) -> Result<(), String> {
        let name = &cmd.name;
        if self.app.status.running {
            return Err(format!(
                "a run is in progress; `/{name}` waits for it (or press Esc to cancel it)"
            ));
        }
        let prompt = CustomCommands::expand(&cmd.template, args);
        if let Some(scope) = cmd.scope.as_deref().filter(|s| *s != self.scope()) {
            if !self.root.join(scope).is_dir() {
                return Err(format!(
                    "`/{name}`: its scope `{scope}` is not a folder ({})",
                    cmd.source
                ));
            }
            self.start_in_component(scope)?;
            self.app.transcript.notice(format!(
                "`/{name}` runs in a new thread scoped to `{scope}` (its `scope` in {})",
                cmd.source
            ));
        }
        if self.open.is_none() {
            // A new thread clears the transcript; start it before the notes below.
            self.new_thread(None)?;
        }
        if let Some(model) = &cmd.model {
            self.switch_model(model)?;
            self.app.transcript.notice(format!(
                "`/{name}` set the model to {model} (its `model`); it stays for this thread"
            ));
        }
        self.app
            .transcript
            .notice(format!("/{name} (custom command from {})", cmd.source));
        self.send(prompt)
    }
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
