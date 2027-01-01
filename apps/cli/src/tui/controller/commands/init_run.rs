//! The run of `/init --auto --refresh` while it goes on: its window, its line above the
//! message, and what the user does with it.

use crossterm::event::Event;

use super::super::Controller;
use super::setup::{INIT_TITLE, InitState};
use crate::analysis::MAX_WORKERS;
use crate::init_run::{RunControl, RunProgress};
use crate::tui::init_run::{Did, RunAct, RunBrief, RunView};
use crate::tui::panel::{Panel, PanelAct, PanelOption};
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
        let Some(run) = task.run.as_ref().map(RunControl::progress) else {
            return;
        };
        self.app.init_run = Some(RunBrief::of(&run));
        if let Some(view) = &mut self.app.overlay
            && view.title == INIT_TITLE
        {
            match &mut view.init_run {
                Some(window) => window.update(run),
                None => *view = Self::run_window(task.runs_on.clone(), run),
            }
        }
    }

    /// The run ended: its line and its menu go away; the caller replaces the window.
    pub(super) fn end_init_run(&mut self) {
        self.app.init_run = None;
        let is_menu = |panel: &Panel| {
            let acts = |o: &PanelOption| matches!(o.act, PanelAct::InitRun(_));
            panel.options.iter().any(acts)
        };
        if self.app.choice.as_ref().is_some_and(is_menu) {
            self.app.choice = None;
        }
    }

    /// A key or the wheel in the window of the run; `false`: it is not for that window.
    pub(in crate::tui) fn init_run_event(&mut self, event: &Event) -> bool {
        let Some(window) = self
            .app
            .overlay
            .as_mut()
            .and_then(|view| view.init_run.as_mut())
        else {
            return false;
        };
        match window.handle(event) {
            Did::Nothing => return false,
            Did::Moved => self.app.flash = None,
            Did::Act(act) => self.app.flash = self.init_run_act(act).err(),
        }
        true
    }

    pub(in crate::tui::controller) fn init_run_act(&mut self, act: RunAct) -> Result<(), String> {
        if act == RunAct::Stop {
            return self.stop_init();
        }
        let run = self.init_run().ok_or("no /init is running")?;
        match act {
            RunAct::Pause => run.toggle_pause(),
            RunAct::MoreWorkers => run.add_workers(1),
            RunAct::FewerWorkers => run.add_workers(-1),
            RunAct::Menu => {
                self.app.choice = Some(Self::run_menu(&run.progress()));
            }
            RunAct::Stop => {}
        }
        self.show_init_run();
        Ok(())
    }

    fn run_menu(run: &RunProgress) -> Panel {
        let option = |label: &str, act, detail: &str| {
            PanelOption::new(label, PanelAct::InitRun(act)).detail(detail)
        };
        let mut options = vec![if run.paused() {
            option("Go on", RunAct::Pause, "sends requests again")
        } else {
            option(
                "Pause",
                RunAct::Pause,
                "open requests end, no new one starts",
            )
        }];
        if run.workers < MAX_WORKERS {
            let detail = format!("{} now, at most {MAX_WORKERS}", run.workers);
            options.push(option("One more worker", RunAct::MoreWorkers, &detail));
        }
        if run.workers > 1 {
            let detail = format!("{} now", run.workers);
            options.push(option("One worker less", RunAct::FewerWorkers, &detail));
        }
        options.push(option(
            "Stop the run",
            RunAct::Stop,
            "the finished work stays saved for the next run",
        ));
        Panel::menu("The run".to_string(), Vec::new(), options)
    }
}
