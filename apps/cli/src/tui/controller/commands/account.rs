//! Account group (#263 P2): providers, login, logout, archive, delete, terminal-setup.
//!
//! `/login` asks for the key in a masked prompt. The typed key lives only in
//! [`SecretInput`] until Enter hands it to the model pool (memory only); the screen shows
//! dots, and the key never reaches the input, the history, the transcript or a file.

use connor_backend::agent::{DeleteInput, ThreadLifecycle, WorktreeHelpers};
use connor_backend::commands::ParsedCommand;
use connor_backend::llm::{ApiAccount, ModelChoice, ProvidersView};

use super::Controller;
use crate::tui::panel::{Panel, PanelAct, PanelOption, ThreadAct};
use crate::tui::state::{Overlay, PickItem, PickKind, SecretPrompt};
use crate::tui::system::terminal_setup::{SetupPlan, TerminalSetupHelpers};

/// The `/login` prompt's provider (or named API instance) and the key typed so far. Not
/// `Debug`, not `Clone`.
pub(in crate::tui::controller) struct SecretInput {
    account: ApiAccount,
    key: String,
    then: Option<AfterKey>,
}

/// What a saved key was asked for.
pub(in crate::tui::controller) enum AfterKey {
    /// This model was picked: the thread moves to it.
    Model(String),
    /// The provider was picked in the model list: the list opens at its models.
    List,
}

impl Controller {
    pub(super) fn account_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "providers" => {
                self.show_providers();
                Ok(())
            }
            "login" => self.login(cmd.arg(0).unwrap_or_default(), None),
            "logout" => self.logout(cmd.arg(0).unwrap_or_default()),
            "archive" => self.archive(cmd.arg(0).unwrap_or_default()),
            "delete" => self.delete_command(cmd.arg(0).unwrap_or_default()),
            "terminal-setup" => self.show_terminal_setup(),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// `/providers`: where each key comes from, the models, the default.
    fn show_providers(&mut self) {
        let view = ProvidersView::new(&self.models, self.default_choice());
        let mut lines = view.lines();
        lines.push(String::new());
        lines.push(
            "/login <provider|provider:instance> sets a key, /logout <…> forgets it".to_string(),
        );
        self.app.overlay = Some(Overlay::new("Providers", lines));
    }

    /// The default model of new threads, when its provider has a key.
    fn default_choice(&self) -> Option<ModelChoice> {
        let settings = &self.defaults.settings;
        self.models
            .has_key(settings.provider)
            .then(|| ModelChoice::on(ApiAccount::of(settings.provider), settings.model.clone()))
    }

    /// `/login <provider>` or `/login <provider>:<instance>`: opens the masked key prompt.
    /// `then` = the model to use once the key is set.
    pub(super) fn login(&mut self, raw: &str, then: Option<AfterKey>) -> Result<(), String> {
        let account = Self::provider_arg(raw)?;
        if account.instance.is_some() {
            // Check the instance before the key is typed.
            let known = self.models.instance_keys().map_err(|err| err.to_string())?;
            if !known.iter().any(|k| k.label == account.label()) {
                return Err(format!(
                    "no API instance `{}` in the providers file; `connor providers` lists them",
                    account.label()
                ));
            }
        }
        self.app.secret = Some(SecretPrompt {
            provider: account.label(),
            len: 0,
        });
        self.secret = Some(SecretInput {
            account,
            key: String::new(),
            then,
        });
        self.app.overlay = None;
        self.app.sheet = None;
        Ok(())
    }

    /// A typed character (`Some`) or Backspace (`None`) in the key prompt.
    pub(in crate::tui::controller) fn secret_type(&mut self, c: Option<char>) {
        let Some(input) = &mut self.secret else {
            return;
        };
        match c {
            Some(c) => input.key.push(c),
            None => {
                input.key.pop();
            }
        }
        let len = input.key.chars().count();
        if let Some(prompt) = &mut self.app.secret {
            prompt.len = len;
        }
    }

    /// Enter in the key prompt: the pool keeps the key; open threads use it at once.
    pub(in crate::tui::controller) fn secret_submit(&mut self) -> Result<(), String> {
        let Some(SecretInput {
            account,
            mut key,
            then,
        }) = self.secret.take()
        else {
            return Ok(());
        };
        self.app.secret = None;
        let saved = self.models.set_account_key(&account, &key);
        // Overwrite the buffer before it is dropped.
        key.replace_range(.., &"\0".repeat(key.len()));
        saved.map_err(|err| err.to_string())?;
        self.refresh_client();
        let name = account.label();
        // A key for the provider the defaults cannot use yet makes it the default: the next
        // new thread starts on it instead of asking again for the default provider's key.
        if account.instance.is_none() && !self.models.has_key(self.defaults.settings.provider) {
            let provider = account.provider;
            let model = provider
                .curated_models()
                .first()
                .copied()
                .unwrap_or_default();
            self.remember_choice(&account, model)?;
            self.app.status = self.status();
            self.app
                .transcript
                .notice(format!("new threads now start on {name}/{model}"));
        }
        self.app.transcript.notice(format!(
            "{name} key set for this Connor process. It is kept in memory only: never written to disk, logged or shown, and gone when Connor stops. /logout {name} forgets it."
        ));
        match then {
            Some(AfterKey::Model(model)) => self.switch_model(&model)?,
            Some(AfterKey::List) => self.show_models_of(&name),
            None => {}
        }
        Ok(())
    }

    /// Esc or Ctrl+C in the key prompt: nothing is kept.
    pub(in crate::tui::controller) fn secret_cancel(&mut self) {
        self.secret = None;
        self.app.secret = None;
        self.app
            .transcript
            .notice("login cancelled; no key was kept".to_string());
    }

    /// `/logout <provider>`: forgets the `/login` key. An environment key stays.
    fn logout(&mut self, raw: &str) -> Result<(), String> {
        let account = Self::provider_arg(raw)?;
        let had = self.models.clear_account_key(&account);
        self.refresh_client();
        let name = account.label();
        let view = ProvidersView::new(&self.models, None);
        let row = view.providers.iter().find(|p| p.provider == name);
        let env = row.is_some_and(|p| p.env_key);
        let var = row.map_or_default(|p| p.key_var.clone());
        let text = match (had, env) {
            (true, true) => format!(
                "{name}: /login key forgotten; {var} from the environment is used again (it cannot be cleared here)"
            ),
            (true, false) => format!("{name}: /login key forgotten; {name} has no key now"),
            (false, true) => format!(
                "{name} has no /login key; its key comes from {var} in the environment, which cannot be cleared here (unset it and restart Connor)"
            ),
            (false, false) => format!("{name} has no key to forget"),
        };
        self.app.transcript.notice(text);
        Ok(())
    }

    /// The open thread's client follows a key change.
    fn refresh_client(&mut self) {
        let client = self.open.as_ref().map(|open| self.client_for(&open.header));
        if let (Some(open), Some(client)) = (&mut self.open, client) {
            open.client = client;
        }
        self.refresh_threads();
    }

    fn provider_arg(raw: &str) -> Result<ApiAccount, String> {
        if raw.split_whitespace().any(|w| w == "--device") {
            return Err("device sign-in is not offered: the OpenAI device flow gives a ChatGPT token for another endpoint, not an API key; use /login openai and paste an API key".to_string());
        }
        ApiAccount::parse(raw).ok_or_else(|| {
            format!(
                "unknown provider `{}`; use anthropic, openai, openrouter or an API instance <provider>:<id>",
                raw.trim()
            )
        })
    }

    /// `/archive [off|show|hide]`.
    fn archive(&mut self, arg: &str) -> Result<(), String> {
        match arg.trim() {
            "" => self.set_archived(&self.account_header()?.id.clone(), true),
            "off" => self.set_archived(&self.account_header()?.id.clone(), false),
            "show" => {
                self.show_archived = true;
                self.refresh_threads();
                self.app.transcript.notice(
                    "the thread list shows archived threads too (marked [archived]); /archive hide hides them".to_string(),
                );
                Ok(())
            }
            "hide" => {
                self.show_archived = false;
                self.refresh_threads();
                self.app
                    .transcript
                    .notice("archived threads are hidden from the thread list".to_string());
                Ok(())
            }
            other => Err(format!(
                "unknown `/archive {other}`; use /archive, /archive off, /archive show or /archive hide"
            )),
        }
    }

    pub(super) fn set_archived(&mut self, id: &str, archived: bool) -> Result<(), String> {
        let header =
            ThreadLifecycle::archive(&self.root, id, archived).map_err(|err| err.to_string())?;
        let here = self.open.as_mut().filter(|o| o.header.id == id);
        let open = here.is_some();
        if let Some(here) = here {
            here.header.archived = header.archived;
        }
        self.refresh_threads();
        let text = match (archived, open) {
            (true, true) => {
                "archived: the thread list hides this thread once you open another one (/archive show lists archived threads); /archive off shows it again"
            }
            (true, false) => "The thread is hidden from the list. /archive show lists it",
            (false, _) => "the thread is in the thread list again",
        };
        if open {
            self.app.transcript.notice(text.to_string());
        } else {
            self.app.flash = Some(text.to_string());
        }
        Ok(())
    }

    /// `/delete [--force]`: the open thread.
    fn delete_command(&mut self, arg: &str) -> Result<(), String> {
        let force = match arg.trim() {
            "" => false,
            "--force" => true,
            other => {
                return Err(format!(
                    "unknown `/delete {other}`; use /delete or /delete --force"
                ));
            }
        };
        let id = self.account_header()?.id.clone();
        self.ask_delete(&id, force)
    }

    /// Checks that the thread can be deleted, then asks.
    pub(super) fn ask_delete(&mut self, id: &str, force: bool) -> Result<(), String> {
        self.not_busy(id)?;
        let header = self.store.header(id).map_err(|err| err.to_string())?;
        if let connor_backend::agent::ThreadOrigin::Delegated { parent, .. } = &header.origin {
            return Err(format!(
                "this thread was delegated by `{parent}` and shares its worktree; delete the parent thread (it deletes its delegated threads too), or /archive this one"
            ));
        }
        let mut lines = vec!["Its conversation is deleted. This cannot be undone.".to_string()];
        if let Some(worktree) = &header.worktree {
            let exists = WorktreeHelpers::exists(&self.root, worktree);
            let uncommitted = if exists {
                WorktreeHelpers::uncommitted(&self.root, worktree).map_err(|err| err.to_string())?
            } else {
                0
            };
            if uncommitted > 0 && !force {
                return Err(format!(
                    "{uncommitted} file(s) of this thread are not committed; commit them, or `/delete --force` deletes them too"
                ));
            }
            if exists {
                lines.push(format!("The worktree folder {} is removed.", worktree.path));
            }
            if uncommitted > 0 {
                lines.push(format!("Its {uncommitted} uncommitted file(s) are lost."));
            }
            lines.push(format!(
                "Branch `{}` is kept: merge it or delete it with git.",
                worktree.branch
            ));
        }
        let mut options = vec![PanelOption::new("Keep it", PanelAct::Close)];
        if !header.archived {
            options.push(PanelOption::new(
                "Hide it from the list instead",
                PanelAct::Thread(id.to_string(), ThreadAct::Archive),
            ));
        }
        options.push(PanelOption::new(
            "Delete it for good",
            PanelAct::Delete(id.to_string(), force),
        ));
        let row = self.app.threads.iter().find(|r| r.id == id);
        let name = row.map_or_else(|| id.to_string(), |r| r.label.clone());
        self.app.choice = Some(Panel::confirm(
            format!("Delete \u{201c}{name}\u{201d}?"),
            lines,
            options,
        ));
        Ok(())
    }

    /// No run holds the thread `id`.
    fn not_busy(&self, id: &str) -> Result<(), String> {
        if self.open.as_ref().is_some_and(|o| o.header.id == id) {
            self.not_running("delete the thread")
        } else if self.threads.is_running(id) {
            Err("this thread works in the background; stop it first".to_string())
        } else {
            Ok(())
        }
    }

    /// "Delete it for good". Deleting the open thread leaves none open.
    pub(in crate::tui::controller) fn delete_thread(
        &mut self,
        id: &str,
        force: bool,
    ) -> Result<(), String> {
        self.app.overlay = None;
        self.not_busy(id)?;
        // Another process may run it: the lock says so. The open thread has its lock here.
        let lock = self.lock_thread(id)?;
        let deleted = ThreadLifecycle::delete(DeleteInput {
            root: &self.root,
            id,
            force,
        })
        .map_err(|err| err.to_string())?;
        drop(lock);
        if self.open.as_ref().is_some_and(|o| o.header.id == id) {
            self.close_thread();
        } else {
            self.refresh_threads();
        }
        self.app.transcript.notice(deleted.notice());
        Ok(())
    }

    /// `/terminal-setup`: the setting for this terminal, and a confirm to write it.
    fn show_terminal_setup(&mut self) -> Result<(), String> {
        let plan = Self::terminal_plan()?;
        let writable = plan.write.as_ref().is_some_and(|w| w.already.is_none());
        let SetupPlan { lines, .. } = plan;
        let items = writable.then(|| PickItem::new(0, String::new()));
        let view = Overlay::new("Terminal setup", lines);
        let items = items.into_iter().collect();
        self.app.overlay = Some(view.with_picks(PickKind::TerminalSetup, items));
        Ok(())
    }

    /// Enter in the terminal setup view: adds the lines (backup first).
    pub(in crate::tui::controller) fn write_terminal_setup(&mut self) -> Result<(), String> {
        self.app.overlay = None;
        let write = Self::terminal_plan()?
            .write
            .ok_or("this terminal has no config file Connor can change")?;
        let applied = TerminalSetupHelpers::apply(&write)?;
        let backup = applied
            .backup
            .map_or_else(String::new, |b| format!(" (backup: {})", b.display()));
        self.app.transcript.notice(format!(
            "Added the Shift+Enter mapping to {}{backup}. Restart the terminal or reload its config.",
            applied.path.display()
        ));
        Ok(())
    }

    fn terminal_plan() -> Result<SetupPlan, String> {
        let var = |name: &str| std::env::var(name).ok();
        let home = var("HOME")
            .filter(|h| !h.trim().is_empty())
            .ok_or("HOME is not set, so the terminal config cannot be found")?;
        let kind = TerminalSetupHelpers::detect(&var);
        Ok(TerminalSetupHelpers::plan(
            kind,
            std::path::Path::new(&home),
            &var,
        ))
    }

    fn account_header(&self) -> Result<&connor_backend::agent::ThreadHeader, String> {
        self.open
            .as_ref()
            .map(|o| &o.header)
            .ok_or_else(|| "open a thread first".to_string())
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
