//! Model group (#266): `/model`, `/effort`, `/status`. Without an open thread, `/model`
//! and `/effort` set what the next new thread starts with.

use connor_backend::agent::{
    CLI_PROVIDER_PREFIX, CliStates, HandoffHelpers, StatusHelpers, StatusInput, ThreadHeader,
    ThreadStatus,
};
use connor_backend::commands::ParsedCommand;
use connor_backend::config::LayeredSettings;
use connor_backend::llm::{
    ApiAccount, LlmError, ModelChoice, ModelSettings, Provider, ProviderInstances, SystemHost,
};
use connor_backend::routes::AgentModels;

use super::Controller;
use crate::tui::state::Overlay;

impl Controller {
    pub(super) fn model_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match (cmd.name(), cmd.arg(0)) {
            ("model", None) => self.show_models(),
            ("model", Some(raw)) => self.switch_model(raw)?,
            ("effort", None) => self.show_effort(),
            ("effort", Some(raw)) => self.set_effort(raw)?,
            ("status", _) => self.show_status()?,
            _ => return Err(Self::not_wired(cmd)),
        }
        Ok(())
    }

    /// The overlay of models by provider (the same list as `GET /api/agent/models`).
    fn show_models(&mut self) {
        let current = self.current_choice();
        let default = ModelChoice::on(
            ApiAccount::of(self.defaults.settings.provider),
            self.defaults.settings.model.clone(),
        );
        let models = AgentModels::new(Some(default), self.models.available())
            .with_api_instances(&self.models.available_instances());
        let mut lines = vec![
            format!("Current: {}", current.label()),
            "Switch with /model <provider/model>; any other model id of a provider works too."
                .to_string(),
        ];
        if let Ok(instances) = ProviderInstances::load()
            && !instances.list().is_empty()
        {
            lines.push(String::new());
            lines.push(
                "CLI instances (/model cli:<id>; a thread with history hands it over)".to_string(),
            );
            for status in instances.statuses(&SystemHost) {
                lines.push(format!(
                    "    cli:{} {}{}",
                    status.id,
                    status.display_name,
                    status
                        .reason
                        .map(|r| format!("  (unavailable: {r})"))
                        .unwrap_or_default()
                ));
            }
        }
        if self.open.is_none() {
            lines.push("No thread is open: the choice is for the next new thread.".to_string());
        }
        for lock in LayeredSettings::locks()
            .into_iter()
            .filter(|l| l.key.starts_with("model."))
        {
            lines.push(format!("{} = {}: {}", lock.key, lock.value, lock.reason));
        }
        let named = self.models.instance_keys().unwrap_or_default();
        let groups = Provider::ALL
            .into_iter()
            .map(|p| {
                (
                    p.as_str().to_string(),
                    models.providers.contains(&p),
                    p.key_var().to_string(),
                )
            })
            .chain(named.into_iter().map(|k| {
                let set = k.key_var.map(|v| format!("{v} or ")).unwrap_or_default();
                let hint = format!("{set}/login {}", k.label);
                (k.label, k.available, hint)
            }));
        let current_label = current.account().label();
        for (group, available, hint) in groups {
            lines.push(String::new());
            if !available {
                lines.push(format!("{group}  (no key; set {hint})"));
                continue;
            }
            lines.push(group.clone());
            for option in models.available.iter().filter(|o| o.provider == group) {
                let current = option.provider == current_label && option.model == current.model;
                let label = option.label.strip_prefix(option.model.as_str());
                lines.push(format!(
                    "  {} {group}/{}{}",
                    if current { "*" } else { " " },
                    option.model,
                    label.unwrap_or_default()
                ));
            }
        }
        self.app.overlay = Some(Overlay::new("Models", lines));
    }

    /// `/model <provider/model>`: the open thread's model (saved on the thread), or the
    /// next new thread's. The provider must have a key.
    pub(super) fn switch_model(&mut self, raw: &str) -> Result<(), String> {
        self.not_running("switch the model")?;
        if let Some(instance) = CliStates::instance_of(raw.trim()) {
            Self::locked(Some(raw.trim()), None, None)?;
            return self.switch_to_instance(instance);
        }
        let choice = ModelChoice::parse(raw, &self.current_choice().account())
            .map_err(|err| err.to_string())?;
        let account = choice.account();
        Self::locked(Some(&account.label()), Some(&choice.model), None)?;
        self.models
            .require_account_key(&account)
            .map_err(|err| Self::key_error(choice.provider, &err))?;
        let label = choice.label();
        if let Some(header) = self.open_header()? {
            let handoff = self.move_thread(ThreadHeader {
                provider: account.label(),
                model: choice.model,
                ..header
            })?;
            self.app.transcript.notice(
                handoff
                    .unwrap_or_else(|| format!("now on {label}; the history goes to it as it is")),
            );
        } else if account.instance.is_some() {
            // The defaults for new threads name a provider only: start the thread now.
            self.new_thread_on(None, None, (account.label(), choice.model, None), None)?;
            self.app
                .transcript
                .notice(format!("this thread runs on {label}"));
        } else {
            let effort = self.defaults.settings.effort.clone();
            self.defaults.settings =
                ModelSettings::new(choice.provider, Some(choice.model), &effort)
                    .map_err(|err| err.to_string())?;
            self.defaults.instance = None;
            self.app
                .transcript
                .notice(format!("new threads start on {label}"));
        }
        self.app.status = self.status();
        Ok(())
    }

    /// `/model cli:<instance>`: the open thread (a new agent session, seeded with the
    /// history handoff) or a new thread runs on the CLI instance from now on.
    /// The `(provider, model)` of a new thread on the CLI instance, after its
    /// availability check.
    pub(in crate::tui::controller) fn cli_thread_model(
        instance: &str,
    ) -> Result<(String, String), String> {
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no CLI instance `{instance}`; `connor providers` lists them")
        })?;
        config
            .launch(&SystemHost)
            .map_err(|reason| format!("CLI instance `{instance}` is unavailable: {reason}"))?;
        let provider = format!("{CLI_PROVIDER_PREFIX}{instance}");
        Ok((provider, config.config.driver.as_str().to_string()))
    }

    fn switch_to_instance(&mut self, instance: &str) -> Result<(), String> {
        let (provider, model) = Self::cli_thread_model(instance)?;
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no CLI instance `{instance}`; `connor providers` lists them")
        })?;
        match self.open_header()? {
            Some(header) => {
                let handoff = self.move_thread(ThreadHeader {
                    provider,
                    model,
                    effort: None,
                    ..header
                })?;
                if let Some(notice) = handoff {
                    self.app.transcript.notice(notice);
                }
            }
            None => self.new_thread_on(None, None, (provider, model, None), None)?,
        }
        self.app.transcript.notice(format!(
            "this thread runs on the CLI instance `{instance}` ({}): its agent asks before writes and commands",
            config.display_name()
        ));
        self.app.status = self.status();
        Ok(())
    }

    fn show_effort(&mut self) {
        let (provider, effort, own) = match &self.open {
            Some(open) => (
                ApiAccount::parse(&open.header.provider).map(|a| a.provider),
                open.header.effort.clone(),
                true,
            ),
            None => (
                Some(self.defaults.settings.provider),
                Some(self.defaults.settings.effort.clone()),
                false,
            ),
        };
        let text = match provider {
            Some(p) if p.supports_effort() => {
                let default = self.models.default_effort();
                match effort {
                    Some(e) if own => format!("effort: {e} (this thread)"),
                    Some(e) if e != default => format!("effort: {e} (for new threads)"),
                    _ => format!("effort: {default} (default)"),
                }
            }
            _ => format!(
                "the {} provider has no reasoning effort setting",
                provider.map_or("thread's", Provider::as_str)
            ),
        };
        let levels = ModelSettings::EFFORTS.join("|");
        self.app
            .transcript
            .notice(format!("{text}; set it with /effort <{levels}>"));
    }

    /// `/effort <level>`: saved on the open thread, or used for the next new thread.
    fn set_effort(&mut self, raw: &str) -> Result<(), String> {
        self.not_running("change the effort")?;
        let provider = self.current_choice().provider;
        let effort = ModelSettings::check_effort(provider, raw).map_err(|err| err.to_string())?;
        Self::locked(None, None, Some(&effort))?;
        if let Some(header) = self.open_header()? {
            self.save_header(ThreadHeader {
                effort: Some(effort.clone()),
                ..header
            })?;
            self.app
                .transcript
                .notice(format!("effort {effort} for this thread"));
        } else {
            self.defaults.settings.effort.clone_from(&effort);
            self.app
                .transcript
                .notice(format!("effort {effort} for new threads"));
        }
        Ok(())
    }

    /// `/status`: the open thread's model, effort, tokens, sandbox and MCP servers. During
    /// a run it reads the thread as last saved.
    fn show_status(&mut self) -> Result<(), String> {
        let lines = match &self.open {
            Some(open) => {
                let loaded;
                let thread = if let Some(thread) = open.run.thread() {
                    thread
                } else {
                    loaded = self
                        .store
                        .load(&open.header.id)
                        .map_err(|err| err.to_string())?
                        .1;
                    &loaded
                };
                let has_key = ApiAccount::parse(&open.header.provider)
                    .is_some_and(|a| self.models.account_has_key(&a));
                let status = StatusHelpers::thread(StatusInput {
                    thread_root: &open.thread_root,
                    header: &open.header,
                    thread,
                    default_effort: self.models.default_effort(),
                    compact_at_tokens: self.compact_at_tokens,
                    has_key,
                });
                StatusLines::thread(&status)
            }
            None => self.draft_status(),
        };
        self.app.overlay = Some(Overlay::new("Status", lines));
        Ok(())
    }

    /// Status before any thread exists: what the next thread starts with.
    fn draft_status(&self) -> Vec<String> {
        let settings = &self.defaults.settings;
        let provider = settings.provider;
        let mut lines = vec![
            "No thread is open; the next new thread starts with:".to_string(),
            String::new(),
            format!("Scope      {}", self.defaults.scope),
            format!("Model      {}/{}", provider.as_str(), settings.model),
        ];
        if provider.supports_effort() {
            lines.push(format!("Effort     {}", settings.effort));
        }
        if !self.models.has_key(provider) {
            lines.push(format!("Key        missing; set {}", provider.key_var()));
        }
        lines
    }

    /// The open thread's provider and model, or the next new thread's.
    fn current_choice(&self) -> ModelChoice {
        let from_header = self.open.as_ref().and_then(|open| {
            let account = ApiAccount::parse(&open.header.provider)?;
            Some(ModelChoice::on(account, open.header.model.clone()))
        });
        from_header.unwrap_or_else(|| {
            let settings = &self.defaults.settings;
            ModelChoice::on(ApiAccount::of(settings.provider), settings.model.clone())
        })
    }

    /// The open thread's header; `None` without a thread. Fails while a permission request
    /// waits (the run would resume on the old client).
    fn open_header(&self) -> Result<Option<ThreadHeader>, String> {
        let Some(open) = &self.open else {
            return Ok(None);
        };
        if open.run.thread().is_some_and(|t| t.pending.is_some()) {
            return Err("answer the permission request first".to_string());
        }
        Ok(Some(open.header.clone()))
    }

    /// Moves the open thread to `header`'s provider and model. Another provider or CLI
    /// instance gets the history handoff (#544); returns its notice.
    fn move_thread(&mut self, header: ThreadHeader) -> Result<Option<String>, String> {
        let from = self.open_header()?.ok_or("open a thread first")?;
        let mut handoff = Ok(None);
        if from.provider != header.provider {
            let root = self.root.clone();
            self.change_thread("switch the model", |thread| {
                handoff = HandoffHelpers::switch(&root, &from, &header, thread);
            })?;
        }
        let notice = handoff.map_err(|err| err.to_string())?;
        self.save_header(header)?;
        Ok(notice)
    }

    /// Saves a changed header of the open thread and rebuilds its client.
    fn save_header(&mut self, header: ThreadHeader) -> Result<(), String> {
        self.store
            .set_header(&header)
            .map_err(|err| err.to_string())?;
        let client = self.client_for(&header);
        if let Some(open) = &mut self.open {
            open.header = header;
            open.client = client;
        }
        self.refresh_threads();
        Ok(())
    }

    /// Fails with the reason when the managed settings lock one of these values.
    fn locked(
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), String> {
        LayeredSettings::model_conflict(provider, model, effort).map_or(Ok(()), Err)
    }

    fn key_error(provider: Provider, err: &LlmError) -> String {
        match err {
            LlmError::MissingKey { var } => format!("no key for {}; set {var}", provider.as_str()),
            other => other.to_string(),
        }
    }
}

/// Lines of the status overlay.
struct StatusLines;

impl StatusLines {
    fn thread(s: &ThreadStatus) -> Vec<String> {
        let mut lines = vec![
            format!("Thread     {}", s.thread_id),
            format!("Goal       {}", Self::or_none(&s.goal)),
            format!("Scope      {}", s.scope),
            match &s.worktree {
                Some(w) => format!("Worktree   {} (branch {})", w.path, w.branch),
                None => "Worktree   none (main tree)".to_string(),
            },
            String::new(),
            format!("Model      {}/{}", s.provider, s.model),
        ];
        if let Some(var) = &s.missing_key {
            lines.push(format!("Key        missing; set {var}"));
        }
        lines.push(match &s.effort {
            Some(e) if s.effort_set => format!("Effort     {e} (this thread)"),
            Some(e) => format!("Effort     {e} (default)"),
            None => format!("Effort     not used by {}", s.provider),
        });
        let u = s.usage;
        let compact = match s.compact_at_tokens {
            0 => "never compacts automatically".to_string(),
            n => format!("compacts above {}", Self::tokens(n)),
        };
        lines.extend([
            String::new(),
            format!(
                "Context    {} on the last call; {compact}",
                Self::tokens(s.context_tokens)
            ),
            if s.cost.tokens_reported {
                format!(
                    "Tokens     in {} (cache read {}, cache write {}) · out {}",
                    Self::tokens(u.input_tokens),
                    Self::tokens(u.cache_read_tokens),
                    Self::tokens(u.cache_write_tokens),
                    Self::tokens(u.output_tokens)
                )
            } else {
                "Tokens     n/a (the CLI instance reports none)".to_string()
            },
            format!("Cost       {}", s.cost.detail(&s.model)),
            String::new(),
            format!("Sandbox    {}", s.sandbox),
            format!(
                "Turn gate  {}",
                s.turn_gate
                    .reason
                    .as_deref()
                    .map_or_else(|| "on".to_string(), |r| format!("off: {r}"))
            ),
        ]);
        if s.mcp.is_empty() {
            lines.push("MCP        none configured".to_string());
        } else {
            lines.push("MCP".to_string());
            for server in &s.mcp {
                lines.push(format!("  {}  {}", server.name, server.state.as_str()));
            }
        }
        lines.extend(s.notes.iter().map(|n| format!("Note       {n}")));
        lines
    }

    fn or_none(text: &str) -> &str {
        if text.trim().is_empty() {
            "(none)"
        } else {
            text
        }
    }

    /// `1234567` → `1,234,567`.
    fn tokens(n: u64) -> String {
        let digits = n.to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
        }
        out
    }
}

#[cfg(test)]
mod tests;
