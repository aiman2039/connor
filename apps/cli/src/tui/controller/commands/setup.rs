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
use crate::analysis::{DEFAULT_WORKERS, MAX_WORKERS};
use crate::init_preview::{
    Applied, AutoPlan, AutoPreview, AutoWork, PlanRun, PreviewOptions, Scanned,
};
use crate::init_run::RunControl;
use crate::tui::init_run::RunBrief;
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::state::{Focus, Overlay};

pub(in crate::tui) const INIT_TITLE: &str = "Init";

/// What a finished `/init` task found.
pub enum InitDone {
    Created {
        file: String,
        content: String,
    },
    Proposal(SpecProposal),
    /// The model starts; the work goes on.
    Started(RunControl),
    Planned(Box<AutoRun>),
    Preview(AutoPreview),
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
    Preview(AutoPreview),
}

/// A scanned `/init --auto --refresh`, with the model that runs it.
pub struct AutoRun {
    label: String,
    plan: Box<AutoPlan>,
    client: Arc<ModelClient>,
    provider: String,
    model: String,
    options: PreviewOptions,
}

impl AutoRun {
    fn start(
        self,
        work: AutoWork,
        stop: tokio::sync::watch::Sender<()>,
        started: impl FnOnce(RunControl),
    ) -> Result<InitDone, String> {
        let Self {
            plan,
            client,
            provider,
            model,
            options,
            ..
        } = self;
        let run = PlanRun {
            client,
            provider,
            model,
            options,
            work,
            stop,
        };
        plan.run(run, started).map(InitDone::Preview)
    }
}

pub struct InitTask {
    result: Receiver<Result<InitDone, String>>,
    /// The only receiver, for a repository preview: dropping it (`/init --stop`, or the end
    /// of the UI) cancels all its requests.
    pub(super) preview: Option<tokio::sync::watch::Receiver<()>>,
    /// What the window says until the run starts, and who does the work.
    text: String,
    pub(super) runs_on: String,
    /// Dropped after `preview`: a paused run then goes on and finds that it is cancelled.
    pub(super) run: Option<RunControl>,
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
            "init"
                if cmd.arg(0) == Some("--auto")
                    && cmd.arg(1).and_then(|a| a.split_whitespace().next())
                        == Some("--refresh") =>
            {
                self.start_auto_refresh(cmd.arg(1).unwrap_or_default())
            }
            "init" if cmd.arg(0) == Some("--stop") => self.stop_init(),
            "init" if cmd.arg(1).is_some() || cmd.arg(0).is_some_and(|a| a.starts_with("--")) => {
                Err("Use /init [component], /init --auto --refresh or /init --stop".into())
            }
            "init" if cmd.arg(0).is_none() && self.show_result() => Ok(()),
            "init" => self.start_init(cmd.arg(0)),
            "terminal-setup" => self.show_terminal_setup(),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// Plain `/init` shows the finished run that waits; `false`: none waits.
    fn show_result(&mut self) -> bool {
        let shows = matches!(self.init, InitState::Preview(_));
        self.show_init_preview();
        shows
    }

    fn start_auto_refresh(&mut self, line: &str) -> Result<(), String> {
        if let InitState::Asking(task) = &self.init {
            if task.preview.is_none() {
                return Err("An /init is already running".into());
            }
            self.app.overlay = Some(Self::progress_window(task));
            return Ok(());
        }
        // Options start a new run; without them, what waits shows again.
        if line.trim() == "--refresh" {
            self.take_init(|waiting| {
                matches!(waiting, InitState::Preview(_) | InitState::Planned(_))
            });
        }
        let waits = match &self.init {
            InitState::Preview(preview) => Some(Self::auto_window(preview)),
            InitState::Planned(run) => Some(Self::plan_window(run)),
            _ => None,
        };
        if line.trim() == "--refresh"
            && let Some((view, panel)) = waits
        {
            self.app.overlay = Some(view);
            self.app.choice = Some(panel);
            return Ok(());
        }
        if self.open.is_some() && self.scope() != "." {
            return Err("Open a root thread for /init --auto --refresh".into());
        }
        let (agent, options) = Self::auto_options(line)?;
        let (provider, model, effort) = self.refresh_agent(&agent)?;
        let label = Self::runs_on_label(&provider, &model, effort.as_deref());
        let client = if agent == "thread" {
            self.thread_model()?.0
        } else {
            self.client_on(&provider, effort.as_deref())?
        };
        let root = self.root.clone();
        let first = "Scanning the main checkout; no model is asked yet…";
        // With the work chosen there is no question: all of it runs in the background.
        let asks = options.work.is_none();
        self.auto_task(label.clone(), first, move |stop, started| {
            let plan = match AutoPlan::scan(&root, options.component.as_deref())? {
                Scanned::Setup(preview) => return Ok(InitDone::Preview(preview)),
                Scanned::Plan(plan) => plan,
            };
            let run = AutoRun {
                label,
                plan,
                client,
                provider,
                model,
                options,
            };
            match run.options.work {
                Some(work) => run.start(work, stop, started),
                None => Ok(InitDone::Planned(Box::new(run))),
            }
        });
        if !asks {
            self.hide_init();
        }
        Ok(())
    }

    /// `anthropic → claude-opus-5-6 → high`, without what is not known.
    pub(super) fn runs_on_label(provider: &str, model: &str, effort: Option<&str>) -> String {
        [Some(provider), Some(model), effort]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" → ")
    }

    /// Runs `work` in the background and shows its progress in the window.
    fn auto_task(
        &mut self,
        runs_on: String,
        text: &str,
        work: impl FnOnce(
            tokio::sync::watch::Sender<()>,
            &dyn Fn(RunControl),
        ) -> Result<InitDone, String>
        + Send
        + 'static,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (stop, lifetime) = tokio::sync::watch::channel(());
        self.bridge.handle().spawn_blocking(move || {
            let result = work(stop, &|run| {
                let _ = tx.send(Ok(InitDone::Started(run)));
            });
            let _ = tx.send(result);
        });
        let task = InitTask {
            result: rx,
            preview: Some(lifetime),
            text: text.to_string(),
            runs_on,
            run: None,
        };
        self.app.overlay = Some(Self::progress_window(&task));
        self.set_init_aside();
        // A new run of the repository replaces what the last one left.
        self.init_aside
            .retain(|waiting| matches!(waiting, InitState::Proposed(_)));
        self.init = InitState::Asking(task);
    }

    /// The work goes on behind the chat.
    fn hide_init(&mut self) {
        self.app.overlay = None;
        self.app.transcript.notice(
            "/init works in the background. Go on with your work: a notice comes when it is done. /init shows it, /init --stop ends it."
                .to_string(),
        );
    }

    /// The choice under the scan: what the model works on.
    pub(in crate::tui::controller) fn run_init_plan(&mut self, work: AutoWork) {
        match std::mem::take(&mut self.init) {
            InitState::Planned(run) => {
                self.auto_task(run.label.clone(), "Starting…", move |stop, started| {
                    run.start(work, stop, started)
                });
                self.hide_init();
            }
            other => self.init = other,
        }
    }

    fn plan_window(run: &AutoRun) -> (Overlay, Panel) {
        let AutoRun { label, plan, .. } = run;
        let mut lines = vec![label.clone()];
        lines.extend(plan.summary().lines().map(str::to_owned));
        let mut options = Vec::new();
        for (name, asks, work) in [
            ("Run in the background", &plan.changed, AutoWork::Changed),
            ("Only the new components", &plan.new, AutoWork::New),
            ("All, also the unchanged ones", &plan.all, AutoWork::All),
        ] {
            if asks.requests > 0 {
                options.push(
                    PanelOption::new(name, PanelAct::RunInit(work))
                        .detail(format!("~{} requests", asks.requests)),
                );
            }
        }
        options.push(
            PanelOption::new(
                "Set the options",
                PanelAct::Draft(format!(
                    "/init --auto --refresh --workers {DEFAULT_WORKERS} --max-calls 200"
                )),
            )
            .detail("workers, call limit, one component, repair rounds, model"),
        );
        options.push(PanelOption::new("Cancel", PanelAct::DropProposal));
        let panel = Panel::menu("What must the model do?".to_string(), Vec::new(), options);
        (Overlay::new(INIT_TITLE, lines), panel.of_window())
    }

    /// The components of the preview, to apply one of them.
    pub(in crate::tui::controller) fn pick_init_component(&mut self) {
        let InitState::Preview(preview) = &self.init else {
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

    /// Shows the whole preview again: after Esc in the list of components or a failed write.
    pub(in crate::tui::controller) fn show_init_preview(&mut self) {
        if let InitState::Preview(preview) = &self.init {
            let (view, panel) = Self::auto_window(preview);
            self.app.overlay = Some(view);
            self.app.choice = Some(panel);
        }
    }

    /// Writes one component's contract and shows what is left.
    pub(in crate::tui::controller) fn apply_init_component(
        &mut self,
        folder: &str,
    ) -> Result<(), String> {
        let mut preview = match std::mem::take(&mut self.init) {
            InitState::Preview(preview) => preview,
            other => {
                self.init = other;
                return Ok(());
            }
        };
        let done = preview.apply_one(folder);
        if preview.diff().is_empty() {
            self.app.overlay = None;
        } else {
            let (view, panel) = Self::auto_window(&preview);
            self.app.overlay = Some(view);
            self.app.choice = Some(panel);
            self.init = InitState::Preview(preview);
        }
        done?;
        self.app
            .transcript
            .notice(format!("/init wrote the contract of {folder}."));
        Ok(())
    }

    /// The agent and the options after `--refresh`.
    fn auto_options(line: &str) -> Result<(String, PreviewOptions), String> {
        let mut agent = "thread".to_string();
        let mut options = PreviewOptions::default();
        let mut args = line.split_whitespace().skip(1);
        while let Some(key) = args.next() {
            let mut number = |what: &str| {
                args.next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .ok_or_else(|| format!("{key} needs {what}"))
            };
            match key {
                "--all" => options.work = Some(AutoWork::All),
                "--new" => options.work = Some(AutoWork::New),
                "--workers" => {
                    let what = format!("a number from 1 to {MAX_WORKERS}");
                    options.workers = number(&what)?;
                    if !(1..=MAX_WORKERS).contains(&options.workers) {
                        return Err(format!("{key} needs {what}"));
                    }
                }
                "--max-calls" => options.max_calls = Some(number("a call limit")?),
                "--max-rounds" => options.max_rounds = number("a number of repair rounds")?,
                "--component" => {
                    let folder = args.next().ok_or("--component needs a folder")?;
                    options.component = Some(folder.trim_end_matches('/').to_string());
                }
                "--agent" => {
                    agent = args
                        .next()
                        .ok_or("Specify thread, cli:<id> or provider/model")?
                        .to_string();
                }
                _ => {
                    return Err(format!(
                        "Unknown option {key}. Use --all, --new, --component, --workers, --max-calls, --max-rounds or --agent."
                    ));
                }
            }
        }
        Ok((agent, options))
    }

    fn progress_window(task: &InitTask) -> Overlay {
        if let Some(run) = &task.run {
            return Self::run_window(task.runs_on.clone(), run.poll());
        }
        let lines = [
            &task.runs_on,
            &task.text,
            "",
            "No file changes before you apply the result.",
            "Esc goes back to the chat, and the work goes on.",
            "/init --stop ends it; the next run asks only what is left.",
        ];
        Overlay::new(INIT_TITLE, lines.map(str::to_owned).to_vec())
    }

    /// `/init --stop`: the open model requests end, and no more start. Finished analyses
    /// stay saved for the next run.
    pub(super) fn stop_init(&mut self) -> Result<(), String> {
        match &self.init {
            InitState::Asking(task) if task.preview.is_some() => {}
            InitState::Asking(_) => {
                return Err("/init of one component cannot stop; it ends by itself".into());
            }
            _ => return Err("no /init is running".into()),
        }
        let applied = self.init_run_applied();
        // Drops the receiver that keeps the requests alive.
        self.init = InitState::Idle;
        self.app.init_run = None;
        if self.overlay_is(INIT_TITLE) {
            self.app.overlay = None;
        }
        let written = match applied {
            0 => "Nothing was written".to_string(),
            1 => "The applied contract stays".to_string(),
            n => format!("The {n} applied contracts stay"),
        };
        self.app.transcript.notice(format!(
            "/init stopped. {written}; the next run uses the finished analyses."
        ));
        Ok(())
    }

    fn auto_window(preview: &AutoPreview) -> (Overlay, Panel) {
        let mut lines = Vec::new();
        if !preview.setup {
            lines.extend(preview.headline().lines().map(str::to_owned));
            lines.push(String::new());
        }
        lines.extend(preview.summary.lines().map(str::to_owned));
        lines.extend(preview.diff().lines().map(str::to_string));
        let view = Overlay {
            diff: true,
            ..Overlay::new(INIT_TITLE, lines)
        };
        let (all, open) = preview.counts();
        let detail = match open {
            _ if preview.setup => String::new(),
            0 => format!("{all} contracts"),
            n => format!("{all} contracts; you accept the open points of {n}"),
        };
        let mut options =
            vec![PanelOption::new("Apply all", PanelAct::WriteProposal).detail(detail)];
        if open > 0 && open < all {
            let detail = format!("{}; the next run works on the others again", all - open);
            options.push(
                PanelOption::new(
                    "Apply only those without open points",
                    PanelAct::WritePassed,
                )
                .detail(detail),
            );
        }
        if !preview.setup && preview.components().len() > 1 {
            options.push(PanelOption::new("Apply one component…", PanelAct::PickInit));
        }
        options.push(PanelOption::new("Drop changes", PanelAct::DropProposal));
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
        if let InitState::Asking(task) = &self.init {
            if component.is_none() && task.preview.is_some() {
                self.app.overlay = Some(Self::progress_window(task));
                return Ok(());
            }
            return Err("an /init is already running".to_string());
        }
        let target = SpecInitHelpers::target(&self.root, &self.scope(), component)
            .map_err(|err| err.to_string())?;
        let waits = self.take_init(
            |waiting| matches!(waiting, InitState::Proposed(p) if p.file == target.file),
        );
        if waits && let InitState::Proposed(proposal) = &self.init {
            let (view, ask) = Self::proposal_window(proposal);
            self.app.overlay = Some(view);
            self.app.choice = Some(ask);
            return Ok(());
        }
        let model = match &target.existing {
            None => None,
            Some(_) => Some(self.thread_model()?),
        };
        let what = if model.is_some() {
            format!(
                "Asking the model to improve `{}`… Nothing is written before you confirm.",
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
        self.set_init_aside();
        self.init = InitState::Asking(InitTask {
            result: rx,
            preview: None,
            text: String::new(),
            runs_on: String::new(),
            run: None,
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

    /// Keeps the proposal or preview that waits, before another `/init` takes its place.
    fn set_init_aside(&mut self) {
        let again = match &self.init {
            InitState::Idle | InitState::Asking(_) => return,
            InitState::Proposed(proposal) => {
                format!(
                    "The /init proposal for `{}` still waits: the same /init shows it",
                    proposal.file
                )
            }
            InitState::Planned(_) | InitState::Preview(_) => {
                "The /init result still waits: /init --auto --refresh shows it".to_string()
            }
        };
        self.app.transcript.notice(again);
        self.init_aside.push(std::mem::take(&mut self.init));
    }

    /// Makes what `wanted` names the current `/init`, also when it was set aside. `false`
    /// when nothing like it waits.
    fn take_init(&mut self, wanted: impl Fn(&InitState) -> bool) -> bool {
        if wanted(&self.init) {
            return true;
        }
        let Some(at) = self.init_aside.iter().position(wanted) else {
            return false;
        };
        let found = self.init_aside.remove(at);
        let current = std::mem::replace(&mut self.init, found);
        if !matches!(current, InitState::Idle) {
            self.init_aside.push(current);
        }
        true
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
        if let InitState::Preview(preview) = &self.init {
            self.app.init_run = Some(RunBrief::done(preview.counts()));
        }
        let InitState::Asking(task) = &mut self.init else {
            if !matches!(self.init, InitState::Preview(_)) {
                self.app.init_run = None;
            }
            return;
        };
        let result = loop {
            match task.result.try_recv() {
                Ok(Ok(InitDone::Started(run))) => task.run = Some(run),
                Ok(result) => break result,
                Err(TryRecvError::Empty) => {
                    self.show_init_run();
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    break Err("the /init task stopped".to_string());
                }
            }
        };
        self.init = InitState::Idle;
        self.end_init_run();
        let waiting = matches!(self.app.focus(), Focus::Overlay) && self.overlay_is(INIT_TITLE);
        match result {
            Ok(InitDone::Started(_)) => {}
            Ok(InitDone::Planned(run)) => {
                if waiting {
                    let (view, panel) = Self::plan_window(&run);
                    self.app.overlay = Some(view);
                    self.app.choice = Some(panel.unasked());
                } else {
                    self.app.transcript.notice(
                        "The /init scan is ready: /init --auto --refresh shows it.".to_string(),
                    );
                }
                self.init = InitState::Planned(run);
            }
            Ok(InitDone::Preview(preview)) => {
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
                    self.app.transcript.notice(format!(
                        "/init is done. {} /init shows the result: Apply all writes it.",
                        preview.headline()
                    ));
                }
                self.init = InitState::Preview(preview);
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
            InitState::Preview(mut preview) => {
                let follow = if preview.setup {
                    " Repeat /init --auto --refresh to analyze the new components."
                } else {
                    ""
                };
                let Applied { files, stale } = match preview.apply() {
                    Ok(applied) => applied,
                    Err(err) => {
                        self.init = InitState::Preview(preview);
                        self.show_init_preview();
                        return Err(err);
                    }
                };
                self.app.init_run = None;
                let kept = match stale.as_slice() {
                    [] => String::new(),
                    files => format!(
                        " These changed since the run started and stay as they are: {}. The next run works on them.",
                        files.join(", ")
                    ),
                };
                self.app.transcript.notice(format!(
                    "/init wrote {files} files in the main checkout.{kept}{follow}"
                ));
                return Ok(());
            }
            InitState::Proposed(proposal) => proposal,
            other => {
                self.init = other;
                return Ok(());
            }
        };
        let apply = ApplyProposal {
            component: proposal.component.clone(),
            base: proposal.base.clone(),
            content: proposal.content.clone(),
        };
        let file = match SpecInitHelpers::apply(&self.root, &apply) {
            Ok(file) => file,
            Err(err) => {
                let (view, ask) = Self::proposal_window(&proposal);
                self.app.overlay = Some(view);
                self.app.choice = Some(ask);
                self.init = InitState::Proposed(proposal);
                return Err(format!("/init did not write: {err}"));
            }
        };
        self.app.transcript.notice(format!("/init wrote `{file}`"));
        Ok(())
    }

    /// "Apply only those without open points" under the result of a run.
    pub(in crate::tui::controller) fn write_passed(&mut self) -> Result<(), String> {
        if let InitState::Preview(preview) = &mut self.init {
            preview.drop_open();
        }
        self.write_proposal()
    }

    /// Esc under the `/init` proposal drops it. The result of a run stays: it took long.
    pub(in crate::tui::controller) fn leave_proposal(&mut self) {
        if matches!(self.init, InitState::Preview(_)) {
            self.app
                .transcript
                .notice("The /init result waits: /init shows it again.".to_string());
        } else {
            self.drop_proposal();
        }
    }

    /// "Drop it" under the `/init` proposal.
    pub(in crate::tui::controller) fn drop_proposal(&mut self) {
        if matches!(
            self.init,
            InitState::Proposed(_) | InitState::Planned(_) | InitState::Preview(..)
        ) {
            self.init = InitState::Idle;
            self.app.init_run = None;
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
