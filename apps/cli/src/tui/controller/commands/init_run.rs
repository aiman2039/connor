//! The run of `/init --auto --refresh` while it goes on: its window, its line above the
//! message, and what the user does with it.

use crossterm::event::Event;

use connor_backend::llm::CostEstimate;

use super::super::Controller;
use super::setup::{INIT_TITLE, InitState};
use crate::analysis::MAX_WORKERS;
use crate::init_run::{Group, RunControl, RunProgress};
use crate::tui::init_run::{Did, RunAct, RunAsk, RunBrief, RunView};
use crate::tui::panel::{AskFor, AskInput, Panel, PanelAct, PanelOption};
use crate::tui::sheet::SheetAsk;
use crate::tui::state::Overlay;

impl Controller {
    pub(super) fn run_window(runs_on: String, run: RunProgress) -> Overlay {
        Overlay {
            init_run: Some(Box::new(RunView::new(runs_on, run))),
            ..Overlay::new(INIT_TITLE, Vec::new())
        }
    }

    fn init_run(&self) -> Option<&RunControl> {
        match &self.init {
            InitState::Asking(task) => task.run.as_ref(),
            _ => None,
        }
    }

    /// Shows the newest progress: in the window when that is open, and for the chat.
    pub(super) fn show_init_run(&mut self) {
        let InitState::Asking(task) = &self.init else {
            return;
        };
        let Some(run) = task.run.as_ref().map(RunControl::poll) else {
            return;
        };
        let brief = RunBrief::of(&run);
        let waited = self.app.init_run.is_some_and(|old| old.waits);
        self.app.init_run = Some(brief);
        if let Some(view) = &mut self.app.overlay
            && view.title == INIT_TITLE
        {
            match &mut view.init_run {
                Some(window) => window.update(&task.runs_on, run),
                None => *view = Self::run_window(task.runs_on.clone(), run),
            }
        } else if brief.waits && !waited {
            let text = match brief.need_you {
                1 => "1 contract needs you".to_string(),
                n => format!("{n} contracts need you"),
            };
            self.app.transcript.notice(format!(
                "/init is done, but {text}: /init shows them, and Space there ends the run."
            ));
        }
    }

    /// The run ended: its line, its menu and its question go away; the caller replaces the
    /// window.
    pub(super) fn end_init_run(&mut self) {
        self.app.init_run = None;
        let is_menu = |panel: &Panel| {
            let acts = |o: &PanelOption| match &o.act {
                PanelAct::InitRun(_) => true,
                PanelAct::Ask(ask) => matches!(ask.to, AskFor::InitRun(_)),
                _ => false,
            };
            panel.options.iter().any(acts)
        };
        if self.app.choice.as_ref().is_some_and(is_menu) {
            self.app.choice = None;
        }
        let asks = |ask: &SheetAsk| matches!(ask.to, AskFor::InitRun(_));
        if let Some(sheet) = self
            .app
            .sheet
            .take_if(|sheet| sheet.ask.as_ref().is_some_and(asks))
        {
            self.app.overlay = sheet.ask.and_then(|ask| ask.under).map(|view| *view);
        }
    }

    /// Contracts that the run wrote so far.
    pub(super) fn init_run_applied(&self) -> usize {
        let Some(run) = self.init_run() else {
            return 0;
        };
        let run = run.poll();
        run.groups().get(&Group::Applied).map_or(0, Vec::len)
    }

    /// A key or the wheel in the window of the run; `false`: it is not for that window.
    pub(in crate::tui) fn init_run_event(&mut self, event: &Event) -> bool {
        let Some(window) = self.init_run_window() else {
            return false;
        };
        match window.handle(event) {
            Did::Nothing => return false,
            Did::Moved => self.app.flash = None,
            Did::Act(act) => self.app.flash = self.init_run_act(act).err(),
        }
        true
    }

    fn init_run_window(&mut self) -> Option<&mut RunView> {
        self.app.overlay.as_mut()?.init_run.as_deref_mut()
    }

    pub(in crate::tui::controller) fn init_run_act(&mut self, act: RunAct) -> Result<(), String> {
        match &act {
            RunAct::Stop => return self.stop_init(),
            RunAct::Details => {
                if let Some(window) = self.init_run_window() {
                    window.details = true;
                }
                return Ok(());
            }
            _ => {}
        }
        let run = self.init_run().ok_or("no /init is running")?;
        let mut done = Ok(());
        match act {
            RunAct::Pause => run.toggle_pause(),
            RunAct::MoreWorkers => run.add_workers(1),
            RunAct::FewerWorkers => run.add_workers(-1),
            RunAct::First(folder) => run.first(&folder),
            RunAct::Again(folder) => run.again(&folder),
            RunAct::Skip(folder) => run.skip(&folder),
            RunAct::Finish => run.finish(),
            RunAct::Apply(folder) => done = run.apply(&folder),
            RunAct::ApplyAll => {
                let now = run.poll();
                let ready = now.groups().remove(&Group::Ready).unwrap_or_default();
                done = ready.into_iter().try_for_each(|folder| run.apply(folder));
            }
            RunAct::Menu => self.app.choice = Some(Self::run_menu(&run.poll())),
            RunAct::Component(folder) => {
                self.app.choice = Some(Self::component_menu(&run.poll(), &folder));
            }
            RunAct::Stop | RunAct::Details => {}
        }
        self.show_init_run();
        done
    }

    /// The words the user wrote for the run.
    pub(in crate::tui::controller) fn init_run_words(
        &mut self,
        ask: RunAsk,
        text: &str,
    ) -> Result<(), String> {
        let run = self.init_run().ok_or("the /init run ended")?;
        let none = matches!(text, "-" | "none");
        match ask {
            RunAsk::Note(folder) => run.note(&folder, text),
            RunAsk::Calls => {
                let most = text.parse::<usize>().ok();
                if most.is_none() && !none {
                    return Err("Write a number, or - for no limit".into());
                }
                run.limit_calls(most);
            }
            RunAsk::Cost => {
                let dollars = text.trim_start_matches('$').parse::<f64>().ok();
                let most = dollars.filter(|usd| usd.is_finite() && *usd > 0.0);
                if most.is_none() && !none {
                    return Err("Write dollars, for example 40, or - for no limit".into());
                }
                run.limit_cost(most.map(|usd| (usd * 1_000_000.0).round() as u64));
            }
            RunAsk::Model => {
                let (provider, model, effort) = self.refresh_agent(text)?;
                let client = if text == "thread" {
                    self.thread_model()?.0
                } else {
                    self.client_on(&provider, effort.as_deref())?
                };
                let runs_on = Self::runs_on_label(&provider, &model, effort.as_deref());
                if let InitState::Asking(task) = &mut self.init
                    && let Some(run) = &task.run
                {
                    run.use_model(client, provider, model);
                    task.runs_on = runs_on;
                }
            }
        }
        Ok(())
    }

    fn option(label: &str, act: RunAct, detail: &str) -> PanelOption {
        PanelOption::new(label, PanelAct::InitRun(act)).detail(detail)
    }

    fn question(label: &str, ask: RunAsk, empty: &str, details: &str) -> PanelOption {
        let title = match &ask {
            RunAsk::Note(folder) => format!("A note about {folder}"),
            _ => label.trim_end_matches('…').to_string(),
        };
        PanelOption::new(
            label,
            PanelAct::Ask(AskInput {
                to: AskFor::InitRun(ask),
                title,
                empty: empty.to_string(),
                details: details.to_string(),
            }),
        )
    }

    fn component_menu(run: &RunProgress, folder: &str) -> Panel {
        let name = folder.to_string();
        let group = run.group(folder);
        let row = run.row(folder);
        let skipped = row.is_some_and(|row| row.out);
        let reviewed = row.is_some_and(crate::init_run::Row::has_contract) && !skipped;
        let mut options = Vec::new();
        if group == Group::Ready {
            options.push(Self::option(
                "Apply it now",
                RunAct::Apply(name.clone()),
                "writes this contract; the run goes on",
            ));
        }
        if matches!(group, Group::NeedsYou | Group::Skipped) && reviewed {
            options.push(Self::option(
                "Try again",
                RunAct::Again(name.clone()),
                "a new review, and a correction if needed",
            ));
        }
        if matches!(group, Group::Waiting | Group::Working)
            && row.is_some_and(|row| !row.first && !row.again)
        {
            options.push(Self::option(
                "Do it next",
                RunAct::First(name.clone()),
                "before the others of the same step",
            ));
        }
        if !skipped && (group != Group::Skipped || reviewed) {
            let (label, details) = match group {
                Group::Waiting | Group::Working => (
                    "Add a note for the model…",
                    "The next requests for this component have it.",
                ),
                _ => (
                    "Try again with a note…",
                    "The review and the correction follow it: what is right, or what to change.",
                ),
            };
            let ask = RunAsk::Note(name.clone());
            options.push(Self::question(label, ask, "Write the note", details));
        }
        if !matches!(group, Group::Skipped | Group::Applied) {
            options.push(Self::option(
                "Skip it",
                RunAct::Skip(name),
                "its contract stays as it was; the next run asks again",
            ));
        }
        options.push(Self::option("Show its details", RunAct::Details, ""));
        Panel::menu(folder.to_string(), Vec::new(), options)
    }

    fn run_menu(run: &RunProgress) -> Panel {
        let option = Self::option;
        let mut options = vec![if run.waits() {
            option(
                "End the run and show the preview",
                RunAct::Finish,
                "what needs you stays as it is",
            )
        } else if run.paused() {
            option("Go on", RunAct::Pause, "sends requests again")
        } else {
            let detail = "open requests end, no new one starts";
            option("Pause", RunAct::Pause, detail)
        }];
        let ready = run.groups().get(&Group::Ready).map_or(0, Vec::len);
        if ready > 0 {
            let detail = format!("{ready} now; the run goes on");
            let label = "Apply all that are ready";
            options.push(option(label, RunAct::ApplyAll, &detail));
        }
        if run.workers < MAX_WORKERS {
            let detail = format!("{} now, at most {MAX_WORKERS}", run.workers);
            options.push(option("One more worker", RunAct::MoreWorkers, &detail));
        }
        if run.workers > 1 {
            let detail = format!("{} now", run.workers);
            options.push(option("One worker less", RunAct::FewerWorkers, &detail));
        }
        let sent = run.sent();
        let calls = run
            .max_calls
            .map_or_else(|| "no limit now".to_string(), |n| format!("{n} now"));
        options.push(
            Self::question(
                "Limit the requests…",
                RunAsk::Calls,
                "Write a number, or - for no limit",
                &format!("{sent} are sent, and they count. At the limit the run ends."),
            )
            .detail(calls),
        );
        if run.has_cost() {
            let cost = run.max_cost.map_or_else(
                || "no limit now".to_string(),
                |most| format!("{} now", CostEstimate::dollars(most)),
            );
            options.push(
                Self::question(
                    "Limit the cost…",
                    RunAsk::Cost,
                    "Write dollars, or - for no limit",
                    "The run pauses at this estimated cost. Open requests can go a little past it.",
                )
                .detail(cost),
            );
        }
        options.push(Self::question(
            "Change the model…",
            RunAsk::Model,
            "Write provider/model, cli:<id> or thread",
            "For the next requests. Open requests end on the old model.",
        ));
        options.push(option(
            "Stop the run",
            RunAct::Stop,
            "the finished work stays saved for the next run",
        ));
        Panel::menu("The run".to_string(), Vec::new(), options)
    }
}
