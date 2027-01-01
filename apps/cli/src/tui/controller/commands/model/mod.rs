//! Model group (#266): `/model`, `/effort`, `/window`, `/status`. Without an open thread,
//! `/model`, `/effort` and `/window` set what the next new thread starts with. They save the
//! choice in the user settings file, so the next start of Connor has it too.

use std::sync::Arc;

use connor_backend::agent::{
    CLI_PROVIDER_PREFIX, CliStates, HandoffHelpers, RunLimits, StatusHelpers, StatusInput,
    ThreadHeader, ThreadStatus,
};
use connor_backend::commands::ParsedCommand;
use connor_backend::config::{LayeredSettings, SETTING_KEYS};
use connor_backend::llm::{
    AgentModels, ApiAccount, CatalogCache, DefaultProvider, InstanceStatus, LlmError, ModelChoice,
    ModelClient, ModelSettings, PriceTable, Provider, ProviderInstances, SystemHost,
};

use super::Controller;
use super::account::AfterKey;
use crate::tui::controller::NewThreadModel;
use crate::tui::sheet::{
    Sheet, SheetChoice, SheetHelpers, SheetItem, SheetKind, SheetRow, TYPED_ROW,
};
use crate::tui::state::Overlay;

/// The id of the row of a provider without a key: this and the provider's label.
const KEY_ROW: &str = "key:";

/// The id of the row that opens the models of a provider: this and the provider's label.
const PROVIDER_ROW: &str = "provider:";

/// The model id with which an agent CLI offers its own choice (Claude).
const TOOL_DEFAULT: &str = "default";

impl Controller {
    pub(super) fn model_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match (cmd.name(), cmd.arg(0)) {
            ("model", None) => self.show_model_providers(),
            ("model", Some(raw)) => self.switch_model(raw)?,
            ("effort", None) => self.show_effort()?,
            ("effort", Some(raw)) => self.set_effort(raw)?,
            ("window", None) => self.show_window()?,
            ("window", Some(raw)) => self.set_window(raw)?,
            ("status", _) => self.show_status()?,
            _ => return Err(Self::not_wired(cmd)),
        }
        Ok(())
    }

    /// The provider or the CLI instance that the open thread (or the next new one) runs on.
    fn in_use(&self) -> String {
        match (&self.open, &self.defaults.instance) {
            (Some(open), _) => open.header.provider.clone(),
            (None, Some(instance)) => instance.label(),
            (None, None) => self.current_choice().account().label(),
        }
    }

    /// The id of the row in use: `openai/gpt-5`, `cli:codex/<model>`, or `cli:codex` when the
    /// tool chooses the model.
    fn used_row(&self) -> String {
        if let (None, Some(tool @ DefaultProvider::Cli(_))) = (&self.open, &self.defaults.instance)
        {
            let model = self.tool_model.as_ref();
            return model.map_or_else(|| tool.label(), |m| format!("{}/{m}", tool.label()));
        }
        let tool = self.open.as_ref().map(|o| &o.header);
        match tool.filter(|h| CliStates::instance_of(&h.provider).is_some()) {
            Some(header) => match Self::tool_model(header) {
                Some(model) => format!("{}/{model}", header.provider),
                None => header.provider.clone(),
            },
            None => self.current_choice().label(),
        }
    }

    /// The model picked for a thread on a CLI instance; its header holds the driver when none
    /// was. `default` is the tool's own name for its choice.
    fn tool_model(header: &ThreadHeader) -> Option<&str> {
        let instance = CliStates::instance_of(&header.provider)?;
        let instances = ProviderInstances::load().unwrap_or_default();
        let driver = instances.get(instance).map(|c| c.config.driver.as_str());
        let model = header.model.as_str();
        (Some(model) != driver && model != TOOL_DEFAULT).then_some(model)
    }

    /// Each provider and CLI instance that can be used now with its models, the one in use
    /// first; and the rows of what is not set up.
    fn model_blocks(&self) -> (Vec<ModelBlock>, Vec<SheetRow>) {
        let current = self.current_choice();
        let (in_use, used) = (self.in_use(), self.used_row());
        let default = ModelChoice::on(
            ApiAccount::of(self.defaults.settings.provider),
            self.defaults.settings.model.clone(),
        );
        let models = AgentModels::new(Some(default), self.models.available())
            .with_api_instances(&self.models.available_instances())
            .with_lists(&self.lists.saved);
        let named = self.models.instance_keys().unwrap_or_default();
        let (groups, no_key): (Vec<ModelGroup>, Vec<ModelGroup>) = Provider::ALL
            .into_iter()
            .map(|provider| ModelGroup {
                label: provider.as_str().to_string(),
                available: models.providers.contains(&provider),
                provider,
            })
            .chain(named.into_iter().map(|k| ModelGroup {
                label: k.label,
                available: k.available,
                provider: k.provider,
            }))
            .partition(|g| g.available);
        let mut blocks = Vec::new();
        for group in groups {
            let mut listed: Vec<(&str, Option<&str>)> = models
                .available
                .iter()
                .filter(|o| o.provider == group.label)
                .map(|o| (o.model.as_str(), o.name.as_deref()))
                .collect();
            if group.label == in_use && !listed.iter().any(|(m, _)| *m == current.model) {
                listed.insert(0, (&current.model, None));
            }
            blocks.push(ModelBlock {
                title: ModelText::provider(&group.label),
                count: listed.len(),
                unit: "$ in / out per 1M tokens",
                rows: listed
                    .into_iter()
                    .map(|(model, name)| group.item(model, name, &used))
                    .collect(),
                label: group.label,
            });
        }
        let (ready, missing): (Vec<_>, Vec<_>) =
            Self::cli_instances().into_iter().partition(|i| i.available);
        for tool in ready {
            let label = format!("{CLI_PROVIDER_PREFIX}{}", tool.id);
            blocks.push(self.tool_block(label, tool, &used));
        }
        // Stable: the others keep their order.
        blocks.sort_by_key(|block| block.label != in_use);
        let mut rows = Vec::new();
        if !no_key.is_empty() || !missing.is_empty() {
            rows.push(SheetRow::Head("Not set up".to_string()));
        }
        rows.extend(no_key.iter().map(ModelGroup::without_key));
        rows.extend(missing.into_iter().map(ModelText::missing_tool));
        rows.extend(
            LayeredSettings::locks()
                .into_iter()
                .filter(|l| l.key.starts_with("model."))
                .map(|l| SheetRow::Text(format!("{} = {}: {}", l.key, l.value, l.reason))),
        );
        (blocks, rows)
    }

    /// `/model`: a row for each provider and CLI instance.
    pub(super) fn provider_rows(&self) -> Vec<SheetRow> {
        let (blocks, rest) = self.model_blocks();
        let rows = blocks.into_iter().map(|block| {
            let used = SheetHelpers::items(&block.rows).find(|item| !item.value.is_empty());
            let value = used.map_or_else(String::new, |item| item.label.clone());
            // The filter also finds a provider by its models.
            let models = SheetHelpers::items(&block.rows)
                .map(|item| format!("{} {}", item.label, item.words));
            SheetRow::Item(SheetItem {
                id: format!("{PROVIDER_ROW}{}", block.label),
                hint: self.lists.note(&block.label, block.count),
                words: models.collect::<Vec<_>>().join(" "),
                label: block.title,
                value,
                ..SheetItem::default()
            })
        });
        rows.chain(rest).collect()
    }

    /// The models of the provider or CLI instance `label`.
    pub(super) fn model_rows(&self, label: &str) -> Vec<SheetRow> {
        let (blocks, _) = self.model_blocks();
        let Some(block) = blocks.into_iter().find(|block| block.label == label) else {
            return Vec::new();
        };
        let note = self.lists.note(label, block.count);
        let mut rows = vec![SheetRow::Total(note, block.unit.to_string())];
        rows.extend(self.lists.failure(label).map(SheetRow::Text));
        rows.extend(block.rows);
        rows
    }

    /// A CLI instance: its own choice, then each model it offers.
    fn tool_block(&self, label: String, tool: InstanceStatus, used: &str) -> ModelBlock {
        let saved = self.lists.saved.get(&label);
        let mut listed: Vec<(&str, Option<&str>)> = saved
            .into_iter()
            .flat_map(|entry| &entry.models)
            .filter(|m| m.id != TOOL_DEFAULT)
            .map(|m| (m.id.as_str(), m.name.as_deref()))
            .collect();
        let picked = used
            .strip_prefix(label.as_str())
            .and_then(|m| m.strip_prefix('/'));
        if let Some(model) = picked.filter(|m| !listed.iter().any(|(id, _)| id == m)) {
            listed.insert(0, (model, None));
        }
        let count = listed.len();
        let item = |id: String, name: &str, hint: &str, words: String| {
            SheetRow::Item(SheetItem {
                value: if id == used { "in use" } else { "" }.to_string(),
                label: name.to_string(),
                hint: hint.to_string(),
                words,
                no_choice: true,
                id,
                ..SheetItem::default()
            })
        };
        let words = format!("cli {}", tool.display_name);
        let mut rows = vec![item(
            label.clone(),
            "Default",
            "the tool chooses",
            words.clone(),
        )];
        rows.extend(listed.into_iter().map(|(model, name)| {
            // `opus` says little; `openai/gpt-5` says it all.
            let hint = name.filter(|_| !model.contains('/')).unwrap_or_default();
            let words = format!("{words} {}", name.unwrap_or_default());
            item(format!("{label}/{model}"), model, hint, words)
        }));
        ModelBlock {
            label,
            title: tool.display_name,
            count,
            unit: "",
            rows,
        }
    }

    /// `/model`: the providers, at the one in use.
    fn show_model_providers(&mut self) {
        self.load_models(false);
        let in_use = self.in_use();
        let rows = self.provider_rows();
        self.open_model_sheet(SheetKind::Providers, "Model".to_string(), rows);
        if let Some(sheet) = &mut self.app.sheet {
            for prefix in [KEY_ROW, PROVIDER_ROW] {
                sheet.select(&format!("{prefix}{in_use}"));
            }
        }
    }

    /// Esc in the models of a provider.
    pub(super) fn back_to_providers(&mut self) {
        self.show_model_providers();
        if let Some(sheet) = &mut self.app.sheet {
            sheet.select(&format!("{PROVIDER_ROW}{}", self.lists.shown));
        }
    }

    /// The models of the provider (or named instance) `label`, at the one in use, else at the
    /// first; with the effort below them.
    pub(super) fn show_models_of(&mut self, label: &str) {
        self.load_models(false);
        self.lists.shown = label.to_string();
        let rows = self.model_rows(label);
        let title = match CliStates::instance_of(label) {
            Some(instance) => ProviderInstances::load()
                .unwrap_or_default()
                .get(instance)
                .map_or_else(|| instance.to_string(), |c| c.display_name()),
            None => ModelText::provider(label),
        };
        let used = self.used_row();
        self.open_model_sheet(SheetKind::Models, title, rows);
        let choice = match CliStates::instance_of(label) {
            Some(instance) => {
                let offered = self.cli_efforts(instance).unwrap_or_default();
                let current = self.cli_effort(label, instance);
                (!offered.is_empty()).then(|| {
                    let selected = current
                        .and_then(|effort| {
                            offered
                                .iter()
                                .position(|level| level.eq_ignore_ascii_case(&effort))
                        })
                        .unwrap_or(0);
                    SheetChoice {
                        label: "Effort".to_string(),
                        options: offered,
                        selected,
                    }
                })
            }
            None => self.app.status.effort.as_ref().map(|effort| SheetChoice {
                label: "Effort".to_string(),
                options: ModelSettings::EFFORTS
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                selected: ModelSettings::EFFORTS
                    .iter()
                    .position(|e| e == effort)
                    .unwrap_or(0),
            }),
        };
        if let Some(sheet) = &mut self.app.sheet {
            sheet.choice = choice;
            sheet.select(&used);
        }
    }

    /// Enter on a provider. A search that found it by a model goes on in its models.
    fn open_provider(&mut self, label: &str) {
        let sheet = self.app.sheet.as_ref();
        let query = sheet.and_then(|s| s.query.clone()).unwrap_or_default();
        let picked = sheet.and_then(Sheet::picked);
        let name = format!("{label} {}", picked.map_or_else(String::new, |i| i.label));
        let name = name.to_lowercase();
        let by_name = query
            .split_whitespace()
            .all(|word| name.contains(&word.to_lowercase()));
        self.show_models_of(label);
        if let Some(sheet) = self.app.sheet.as_mut().filter(|_| !by_name) {
            sheet.query = Some(query);
            sheet.selected = 0;
        }
    }

    fn open_model_sheet(&mut self, kind: SheetKind, title: String, rows: Vec<SheetRow>) {
        let subtitle = if self.open.is_some() {
            "for this thread, from the next message"
        } else {
            "for the next new thread"
        };
        self.app.overlay = None;
        self.app.sheet = Some(Sheet {
            kind,
            title,
            subtitle: subtitle.to_string(),
            rows,
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        });
    }

    /// Who runs the open thread (or the next new one), its model and its effort:
    /// `OpenRouter`, `openai/gpt-5`, or `Claude (CLI)`, `opus`, `high`. What is not known
    /// or not used is left out.
    pub(in crate::tui::controller) fn runs_on(&self, effort: Option<&str>) -> Vec<String> {
        let settings = &self.defaults.settings;
        let (provider, model) = match (&self.open, &self.defaults.instance) {
            (Some(open), _) => (open.header.provider.clone(), &open.header.model),
            (None, Some(instance)) => (instance.label(), &settings.model),
            (None, None) => (settings.provider.as_str().to_string(), &settings.model),
        };
        if let Some(instance) = CliStates::instance_of(&provider) {
            return self.tool_runs_on(instance);
        }
        let mut parts = vec![ModelText::provider(&provider), model.clone()];
        parts.extend(effort.map(str::to_string));
        parts
    }

    /// The CLI instance, and what its agent said that the session runs on. Before the first
    /// message: the model that was picked, if any.
    fn tool_runs_on(&self, instance: &str) -> Vec<String> {
        let instances = ProviderInstances::load().unwrap_or_default();
        let config = instances.get(instance);
        let name = config.map_or_else(|| instance.to_string(), |c| c.display_name());
        let header = self.open.as_ref().map(|o| &o.header);
        let said = header
            .and_then(|h| CliStates::new(&self.root).load(&h.id))
            .filter(|record| record.instance == instance)
            .and_then(|record| record.model)
            .unwrap_or_default();
        let picked = header
            .and_then(|h| {
                let own = (h.model == TOOL_DEFAULT).then_some(TOOL_DEFAULT);
                Self::tool_model(h).or(own)
            })
            .map(str::to_string)
            .or_else(|| self.tool_model.clone().filter(|_| header.is_none()));
        // Another model was picked since: the agent takes it with the next message.
        let old = picked.is_some() && said.model != picked;
        let model = picked
            .or(said.model)
            .or_else(|| config?.config.model.clone());
        let named = |value: String, what: &str| match value.as_str() {
            "default" => format!("default {what}"),
            _ => value,
        };
        let mut parts = vec![name];
        if let Some(model) = model {
            parts.push(named(model, "model"));
            // `/effort` on the thread shows at once; else what the agent reported.
            let picked_effort = header.and_then(|h| h.effort.clone());
            let effort = picked_effort.or_else(|| said.effort.filter(|_| !old));
            parts.extend(effort.map(|effort| named(effort, "effort")));
        }
        parts
    }

    /// The effort levels the CLI instance offers: the open thread's agent report (for its
    /// model), else the instance's saved probe list; `None` when not known yet.
    fn cli_efforts(&self, instance: &str) -> Option<Vec<String>> {
        let label = format!("{CLI_PROVIDER_PREFIX}{instance}");
        if let Some(model) = self
            .open
            .as_ref()
            .filter(|o| o.header.provider == label)
            .and_then(|o| CliStates::new(&self.root).load(&o.header.id))
            .filter(|record| record.instance == instance)
            .and_then(|record| record.model)
        {
            return Some(model.efforts);
        }
        CatalogCache::new(&self.root)
            .read()
            .get(&label)
            .map(|entry| entry.efforts.clone())
    }

    /// The instance's display name, e.g. `Codex (CLI)`.
    fn cli_name(instance: &str) -> String {
        ProviderInstances::load()
            .unwrap_or_default()
            .get(instance)
            .map_or_else(|| instance.to_string(), |config| config.display_name())
    }

    /// The effort the open CLI thread uses: the level `/effort` set, else what its agent
    /// reported for the session; for the next new thread, what `/effort` chose.
    fn cli_effort(&self, label: &str, instance: &str) -> Option<String> {
        let Some(open) = self.open.as_ref().filter(|o| o.header.provider == label) else {
            return matches!(
                &self.defaults.instance,
                Some(DefaultProvider::Cli(id)) if id == instance
            )
            .then(|| self.tool_effort.clone())
            .flatten();
        };
        open.header.effort.clone().or_else(|| {
            CliStates::new(&self.root)
                .load(&open.header.id)
                .filter(|record| record.instance == instance)
                .and_then(|record| record.model)
                .and_then(|model| model.effort)
        })
    }

    /// `/effort` on a CLI thread: a level its agent offers, applied from the next message.
    fn set_cli_effort(
        &mut self,
        instance: &str,
        header: Option<ThreadHeader>,
        raw: &str,
    ) -> Result<(), String> {
        let name = Self::cli_name(instance);
        let model = header.as_ref().map_or_default(|h| h.model.clone());
        let for_model = if model.is_empty() {
            String::new()
        } else {
            format!(" for `{model}`")
        };
        let Some(offered) = self.cli_efforts(instance) else {
            return Err(format!(
                "{name} has not reported its effort levels yet; send a message or open /model first"
            ));
        };
        if offered.is_empty() {
            return Err(format!(
                "{name} has no effort setting{for_model}: its agent CLI offers no effort selector"
            ));
        }
        let raw = raw.trim();
        let Some(effort) = offered
            .iter()
            .find(|level| level.eq_ignore_ascii_case(raw))
            .cloned()
        else {
            return Err(format!(
                "{name} offers effort {} (not `{raw}`)",
                offered.join(", ")
            ));
        };
        Self::locked(None, None, Some(&effort))?;
        let notice = match header {
            Some(header) => {
                self.save_header(ThreadHeader {
                    effort: Some(effort.clone()),
                    ..header
                })?;
                format!("effort {effort} for this thread, from the next message")
            }
            None => {
                if let Some(starting) = &mut self.starting {
                    starting.effort = Some(effort.clone());
                    format!("effort {effort} for this thread, from the next message")
                } else {
                    self.tool_effort = Some(effort.clone());
                    format!("effort {effort} for new threads")
                }
            }
        };
        self.app.transcript.notice(notice);
        self.app.status = self.status();
        Ok(())
    }

    fn cli_instances() -> Vec<InstanceStatus> {
        ProviderInstances::load().map_or_else(|_| Vec::new(), |i| i.statuses(&SystemHost))
    }

    /// Enter in the model list: the model, and the effort when it changed. A provider
    /// without a key asks for it first.
    pub(in crate::tui::controller) fn pick_model(
        &mut self,
        id: &str,
        effort: Option<&str>,
    ) -> Result<(), String> {
        if let Some(account) = id.strip_prefix(KEY_ROW) {
            return self.login(account, Some(AfterKey::List));
        }
        if let Some(label) = id.strip_prefix(PROVIDER_ROW) {
            self.open_provider(label);
            return Ok(());
        }
        // What the user typed is an id of the provider on screen.
        let typed = id
            .strip_prefix(TYPED_ROW)
            .map(|model| format!("{}/{model}", self.lists.shown));
        let id = typed.as_deref().unwrap_or(id);
        let cli = CliStates::instance_of(id).is_some();
        if !cli {
            let account = ModelChoice::parse(id, &self.current_choice().account())
                .map_err(|err| err.to_string())?
                .account();
            if !self.models.account_has_key(&account) {
                return self.login(&account.label(), Some(AfterKey::Model(id.to_string())));
            }
        }
        let before = match &self.open {
            Some(open) if let Some(instance) = CliStates::instance_of(&open.header.provider) => {
                let label = open.header.provider.clone();
                self.cli_effort(&label, instance)
            }
            _ => self.app.status.effort.clone(),
        };
        let same = match &self.open {
            Some(_) if cli => self.used_row() == id,
            Some(open) => format!("{}/{}", open.header.provider, open.header.model) == id,
            None => self.used_row() == id,
        };
        if !same {
            self.switch_model(id)?;
        }
        // Another provider can have no effort setting.
        let cli_now = self
            .open
            .as_ref()
            .is_some_and(|o| CliStates::instance_of(&o.header.provider).is_some())
            || (self.starting.is_some()
                && matches!(self.defaults.instance, Some(DefaultProvider::Cli(_))));
        let changed = effort.filter(|e| before.as_deref() != Some(*e));
        if let Some(effort) = changed.filter(|_| self.app.status.effort.is_some() || cli_now) {
            self.set_effort(effort)?;
        }
        self.app.sheet = None;
        Ok(())
    }

    /// `/model <provider/model>`: the open thread's model (saved on the thread), or the
    /// next new thread's. The provider must have a key.
    pub(super) fn switch_model(&mut self, raw: &str) -> Result<(), String> {
        self.not_running("switch the model")?;
        if let Some(tool) = CliStates::instance_of(raw.trim()) {
            let (instance, model) = match tool.split_once('/') {
                Some((instance, model)) => (instance, Some(model).filter(|m| !m.is_empty())),
                None => (tool, None),
            };
            let provider = format!("{CLI_PROVIDER_PREFIX}{instance}");
            Self::locked(Some(&provider), model, None)?;
            return self.switch_to_instance(instance, model);
        }
        let choice = ModelChoice::parse(raw, &self.current_choice().account())
            .map_err(|err| err.to_string())?;
        let account = choice.account();
        Self::locked(Some(&account.label()), Some(&choice.model), None)?;
        self.models
            .require_account_key(&account)
            .map_err(|err| Self::key_error(choice.provider, &err))?;
        let label = choice.label();
        let model = choice.model.clone();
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
            self.new_thread_on(None, None, (account.label(), choice.model, None), None)?;
            self.app
                .transcript
                .notice(format!("this thread runs on {label}"));
        } else {
            self.app
                .transcript
                .notice(format!("new threads start on {label}"));
        }
        // The pick is also what new threads start on, now and after a restart.
        self.remember_choice(&account, &model)?;
        self.save_defaults(&[
            ("model.provider", Some(&account.label())),
            ("model.name", Some(&model)),
        ]);
        self.app.status = self.status();
        Ok(())
    }

    /// The model that new threads of this process start on.
    pub(super) fn remember_choice(
        &mut self,
        account: &ApiAccount,
        model: &str,
    ) -> Result<(), String> {
        let effort = self.defaults.settings.effort.clone();
        self.defaults.settings =
            ModelSettings::new(account.provider, Some(model.to_string()), &effort)
                .map_err(|err| err.to_string())?;
        let named = account.instance.is_some();
        self.defaults.instance = named.then(|| DefaultProvider::Api(account.clone()));
        self.tool_model = None;
        Ok(())
    }

    /// New threads start on this CLI instance, now and after a restart.
    fn remember_tool(&mut self, instance: &str, picked: Option<&str>) {
        let model = picked.filter(|m| *m != TOOL_DEFAULT);
        let tool = DefaultProvider::Cli(instance.to_string());
        self.save_defaults(&[
            ("model.provider", Some(&tool.label())),
            ("model.name", model),
        ]);
        self.defaults.instance = Some(tool);
        self.tool_model = model.map(str::to_string);
        self.tool_effort = None;
    }

    /// Saves `values` in the user settings file for the next start. The choice holds in this
    /// process also when that fails; a notice says so, or what wins over the file.
    fn save_defaults(&mut self, values: &[(&str, Option<&str>)]) {
        let Some(home) = &self.settings_home else {
            return;
        };
        let env = |name: &str| std::env::var(name).ok();
        let saved = LayeredSettings::save_user(home, values)
            .and_then(|()| LayeredSettings::load(Some(home), &self.root));
        let notice = match saved {
            Err(err) => Some(format!("not saved for the next start: {err}")),
            Ok(settings) => SETTING_KEYS.iter().find_map(|key| {
                let (_, wanted) = values.iter().find(|(name, _)| *name == key.key)?;
                let next = settings.resolve(key, &env);
                (next.value.as_deref() != *wanted).then(|| {
                    format!(
                        "the next start still uses {} = {} from {}",
                        key.key,
                        next.shown(),
                        next.origin.source
                    )
                })
            }),
        };
        if let Some(notice) = notice {
            self.app.transcript.notice(notice);
        }
    }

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

    /// `/model cli:<instance>[/<model>]`: the open thread (a new agent session, seeded with
    /// the history handoff) or a new thread runs on the CLI instance from now on. On the
    /// same instance the session goes on with the other model.
    fn switch_to_instance(&mut self, instance: &str, picked: Option<&str>) -> Result<(), String> {
        let (provider, driver) = Self::cli_thread_model(instance)?;
        let model = picked.map_or(driver, str::to_string);
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no CLI instance `{instance}`; `connor providers` lists them")
        })?;
        match self.open_header()? {
            Some(header) if header.provider == provider => {
                self.switch_tool_model(header, picked, model)?;
                self.remember_tool(instance, picked);
                return Ok(());
            }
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
            "this thread runs on the CLI instance `{instance}` ({}{}): its agent asks before writes and commands",
            config.display_name(),
            picked.map_or_else(String::new, |m| format!(", {m}"))
        ));
        self.remember_tool(instance, picked);
        self.app.status = self.status();
        Ok(())
    }

    /// Another model of the CLI instance the thread is on. `model` is the driver when the
    /// tool chooses: a session that goes on then needs the tool's own name for that.
    fn switch_tool_model(
        &mut self,
        header: ThreadHeader,
        picked: Option<&str>,
        model: String,
    ) -> Result<(), String> {
        let saved = self.lists.saved.get(&header.provider);
        let by_name = saved.is_some_and(|e| e.models.iter().any(|m| m.id == TOOL_DEFAULT));
        let had = Self::tool_model(&header).map(str::to_string);
        let (model, notice) = match (picked, had) {
            (Some(model), _) => (
                model.to_string(),
                format!("now on {model}, from the next message"),
            ),
            (None, Some(_)) if by_name => (
                TOOL_DEFAULT.to_string(),
                "the tool chooses the model, from the next message".to_string(),
            ),
            (None, Some(had)) => (
                model,
                format!("the tool chooses the model; its session can stay on {had}"),
            ),
            (None, None) => (model, "the tool chooses the model".to_string()),
        };
        self.move_thread(ThreadHeader { model, ..header })?;
        self.app.transcript.notice(notice);
        self.app.status = self.status();
        Ok(())
    }

    /// `/effort`: the models of the provider in use, which sets the effort with ← →.
    fn show_effort(&mut self) -> Result<(), String> {
        if let Some(header) = self.open_header()?
            && let Some(instance) = CliStates::instance_of(&header.provider)
        {
            let name = Self::cli_name(instance);
            let Some(offered) = self.cli_efforts(instance) else {
                return Err(format!(
                    "{name} has not reported its effort levels yet; send a message or open /model first"
                ));
            };
            if offered.is_empty() {
                return Err(format!(
                    "{name} has no effort setting for `{}`: its agent CLI offers no effort selector",
                    header.model
                ));
            }
            self.show_models_of(&header.provider);
            return Ok(());
        }
        if self.open.is_none()
            && let Some(DefaultProvider::Cli(instance)) = self.defaults.instance.clone()
        {
            let name = Self::cli_name(&instance);
            let Some(offered) = self.cli_efforts(&instance) else {
                return Err(format!(
                    "{name} has not reported its effort levels yet; send a message or open /model first"
                ));
            };
            if offered.is_empty() {
                return Err(format!(
                    "{name} has no effort setting: its agent CLI offers no effort selector"
                ));
            }
            self.show_models_of(&format!("{CLI_PROVIDER_PREFIX}{instance}"));
            return Ok(());
        }
        if self.app.status.effort.is_none() {
            return Err(format!("{} has no effort setting", self.app.status.model));
        }
        self.show_models_of(&self.in_use());
        Ok(())
    }

    /// `/effort <level>`: saved on the open thread, or used for the next new thread.
    fn set_effort(&mut self, raw: &str) -> Result<(), String> {
        self.not_running("change the effort")?;
        if let Some(header) = self.open_header()? {
            if let Some(instance) = CliStates::instance_of(&header.provider).map(str::to_string) {
                return self.set_cli_effort(&instance, Some(header), raw);
            }
        } else if let Some(DefaultProvider::Cli(instance)) = self.defaults.instance.clone() {
            return self.set_cli_effort(&instance, None, raw);
        }
        let provider = self.current_choice().provider;
        let effort = ModelSettings::check_effort(provider, raw).map_err(|err| err.to_string())?;
        Self::locked(None, None, Some(&effort))?;
        if let Some(header) = self.open_header()? {
            self.save_header(ThreadHeader {
                effort: Some(effort.clone()),
                ..header
            })?;
            // The effort in this thread is also what new threads start on.
            self.defaults.settings.effort.clone_from(&effort);
            self.app
                .transcript
                .notice(format!("effort {effort} for this thread and new threads"));
        } else {
            self.defaults.settings.effort.clone_from(&effort);
            self.app
                .transcript
                .notice(format!("effort {effort} for new threads"));
        }
        self.save_defaults(&[("model.effort", Some(&effort))]);
        self.app.status = self.status();
        Ok(())
    }

    /// `true` when the open thread, or the next new thread, runs on an agent CLI.
    fn cli_chosen(&self) -> bool {
        match &self.open {
            Some(open) => CliStates::instance_of(&open.header.provider).is_some(),
            None => matches!(self.defaults.instance, Some(DefaultProvider::Cli(_))),
        }
    }

    /// The context window of the model in use, when its catalog gives one.
    fn model_context_limit(&self) -> Option<u64> {
        if self.cli_chosen() {
            return None;
        }
        let account = self.current_choice().account();
        let label = account.label();
        let cache;
        let entry = if let Some(entry) = self.lists.saved.get(&label) {
            entry
        } else {
            cache = CatalogCache::new(&self.root).read();
            cache.get(&label)?
        };
        let model = self.current_choice().model;
        entry
            .models
            .iter()
            .find(|m| m.id == model)
            .and_then(|m| m.context)
    }

    /// The context window the next run uses: the user's value, limited by the model; by
    /// default the model's own limit (0, never compact, when it is unknown).
    pub(in crate::tui::controller) fn effective_compact_at(&self) -> u64 {
        let limit = self.model_context_limit();
        match (self.compact_at, limit) {
            (Some(tokens), Some(limit)) => tokens.min(limit),
            (Some(tokens), None) => tokens,
            (None, limit) => limit.unwrap_or(0),
        }
    }

    /// `/window`: Connor's context window and the selected model's limit.
    fn show_window(&mut self) -> Result<(), String> {
        if self.cli_chosen() {
            return Err("a CLI instance sets its own context window".to_string());
        }
        let compact = self.effective_compact_at();
        let default = if self.compact_at.is_none() {
            "; the model's limit, /window sets your own"
        } else {
            ""
        };
        let text = match self.model_context_limit() {
            Some(limit) => format!(
                "context window {} (model limit {}{default})",
                StatusLines::tokens(compact),
                StatusLines::tokens(limit)
            ),
            None => format!(
                "context window {} (model limit unknown{default})",
                StatusLines::tokens(compact)
            ),
        };
        self.app.transcript.notice(text);
        Ok(())
    }

    /// `/window <tokens|max>`: saved for this process and the next start; limited by the
    /// selected model's context window.
    fn set_window(&mut self, raw: &str) -> Result<(), String> {
        self.not_running("change the context window")?;
        if self.cli_chosen() {
            return Err("a CLI instance sets its own context window".to_string());
        }
        let limit = self.model_context_limit();
        let tokens = if raw.eq_ignore_ascii_case("max") {
            limit.ok_or_else(|| {
                "the model's context limit is unknown; give a token count".to_string()
            })?
        } else {
            RunLimits::parse_context_window(raw)?
        };
        if let Some(limit) = limit
            && tokens > limit
        {
            return Err(format!(
                "context window {} is above the model's limit {}",
                StatusLines::tokens(tokens),
                StatusLines::tokens(limit)
            ));
        }
        self.compact_at = Some(tokens);
        let compact = self.effective_compact_at();
        self.bridge.set_compact_at(compact);
        self.threads.set_compact_at(compact);
        let notice = if tokens == 0 {
            "automatic compaction off".to_string()
        } else {
            match limit {
                Some(limit) => format!(
                    "context window set to {} (model limit {})",
                    StatusLines::tokens(tokens),
                    StatusLines::tokens(limit)
                ),
                None => format!("context window set to {}", StatusLines::tokens(tokens)),
            }
        };
        self.app.transcript.notice(notice);
        self.save_defaults(&[("context.window", Some(&tokens.to_string()))]);
        self.app.status = self.status();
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
                    compact_at_tokens: self.effective_compact_at(),
                    has_key,
                });
                StatusLines::thread(&status, &self.runs_on(status.effort.as_deref()))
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
    pub(super) fn refresh_agent(&self, raw: &str) -> Result<NewThreadModel, String> {
        if raw == "thread" {
            return self.chosen_model();
        }
        let effort = self.open.as_ref().and_then(|o| o.header.effort.clone());
        if CliStates::instance_of(raw).is_some() {
            Self::locked(Some(raw), None, None)?;
            return Ok((raw.to_string(), String::new(), effort));
        }
        let choice =
            ModelChoice::parse(raw, &self.current_choice().account()).map_err(|e| e.to_string())?;
        let provider = choice.account().label();
        Self::locked(Some(&provider), Some(&choice.model), None)?;
        Ok((provider, choice.model, effort))
    }

    /// Provider, model and effort of the open thread, else of the next new one.
    fn chosen_model(&self) -> Result<NewThreadModel, String> {
        match &self.open {
            Some(open) => Ok((
                open.header.provider.clone(),
                open.header.model.clone(),
                open.header.effort.clone(),
            )),
            None => self.new_thread_model().map(|(model, _)| model),
        }
    }

    /// The client and the model of the open thread, else of the next new one: for a model
    /// call that belongs to no thread.
    pub(super) fn thread_model(&self) -> Result<(Arc<ModelClient>, String), String> {
        let (provider, model, effort) = self.chosen_model()?;
        let client = match &self.open {
            Some(open) => open.client.clone(),
            None => self.client_on(&provider, effort.as_deref()),
        };
        let client = client.map_err(|reason| format!("cannot call the model: {reason}"))?;
        Ok((client, model))
    }

    fn current_choice(&self) -> ModelChoice {
        let from_header = self.open.as_ref().and_then(|open| {
            let account = ApiAccount::parse(&open.header.provider)?;
            Some(ModelChoice::on(account, open.header.model.clone()))
        });
        from_header.unwrap_or_else(|| {
            let settings = &self.defaults.settings;
            let account = match &self.defaults.instance {
                Some(DefaultProvider::Api(account)) => account.clone(),
                _ => ApiAccount::of(settings.provider),
            };
            ModelChoice::on(account, settings.model.clone())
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

/// The models of one provider or CLI instance.
struct ModelBlock {
    label: String,
    title: String,
    /// The models; a CLI's "Default" is not one.
    count: usize,
    /// What the hints of the rows are.
    unit: &'static str,
    rows: Vec<SheetRow>,
}

/// A provider, or a named instance of one, in the model list.
struct ModelGroup {
    /// `openrouter:work`
    label: String,
    available: bool,
    provider: Provider,
}

impl ModelGroup {
    fn item(&self, model: &str, name: Option<&str>, used: &str) -> SheetRow {
        let id = format!("{}/{model}", self.label);
        SheetRow::Item(SheetItem {
            value: if id == used { "in use" } else { "" }.to_string(),
            id,
            label: model.to_string(),
            hint: ModelText::price(model),
            words: format!("{} {}", self.label, name.unwrap_or_default()),
            no_choice: !self.provider.supports_effort(),
            ..SheetItem::default()
        })
    }

    /// One row for all its models; Enter asks for the key.
    fn without_key(&self) -> SheetRow {
        let models = self.provider.curated_models();
        SheetRow::Item(SheetItem {
            id: format!("{KEY_ROW}{}", self.label),
            label: ModelText::provider(&self.label),
            hint: "Enter adds a key".to_string(),
            words: format!("{} {}", self.label, models.join(" ")),
            dim: true,
            no_choice: !self.provider.supports_effort(),
            ..SheetItem::default()
        })
    }
}

struct ModelText;

impl ModelText {
    /// `$4 / $20`: a million tokens in and out; empty when no price is known.
    fn price(model: &str) -> String {
        let dollars = |usd: f64| {
            if usd.fract() == 0.0 {
                format!("${usd:.0}")
            } else {
                format!("${usd:.2}")
            }
        };
        let price = PriceTable::current().price(model);
        price.map_or_else(String::new, |p| {
            format!("{} / {:>6}", dollars(p.input), dollars(p.output))
        })
    }

    /// A CLI instance that is not ready.
    fn missing_tool(tool: InstanceStatus) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: format!("{CLI_PROVIDER_PREFIX}{}", tool.id),
            hint: "Enter says why".to_string(),
            label: tool.display_name,
            words: "cli".to_string(),
            dim: true,
            no_choice: true,
            ..SheetItem::default()
        })
    }

    /// `openrouter:work` as people write it.
    fn provider(label: &str) -> String {
        let (name, instance) = label.split_once(':').unwrap_or((label, ""));
        let name = match name {
            "anthropic" => "Anthropic",
            "openai" => "OpenAI",
            "openrouter" => "OpenRouter",
            other => other,
        };
        if instance.is_empty() {
            name.to_string()
        } else {
            format!("{name}, {instance}")
        }
    }
}

/// Lines of the status overlay.
pub(in crate::tui::controller) struct StatusLines;

impl StatusLines {
    fn thread(s: &ThreadStatus, runs_on: &[String]) -> Vec<String> {
        let cli = CliStates::instance_of(&s.provider).is_some();
        let mut lines = vec![
            format!("Thread     {}", s.thread_id),
            format!("Goal       {}", Self::or_none(&s.goal)),
            format!("Scope      {}", s.scope),
            match &s.worktree {
                Some(w) => format!("Worktree   {} (branch {})", w.path, w.branch),
                None => "Worktree   none (main tree)".to_string(),
            },
            String::new(),
            if cli {
                format!("Model      {}", runs_on.join(" → "))
            } else {
                format!("Model      {}/{}", s.provider, s.model)
            },
        ];
        if let Some(var) = &s.missing_key {
            lines.push(format!("Key        missing; set {var}"));
        }
        // An agent CLI has its own effort; the model line has it.
        if !cli {
            lines.push(match &s.effort {
                Some(e) if s.effort_set => format!("Effort     {e} (this thread)"),
                Some(e) => format!("Effort     {e} (default)"),
                None => format!("Effort     not used by {}", s.provider),
            });
        }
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
            match s.speed.per_second() {
                Some(speed) => format!("Speed      {speed:.1} output tokens per second on average"),
                None => "Speed      n/a (no timed model call yet)".to_string(),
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
    pub(in crate::tui::controller) fn tokens(n: u64) -> String {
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
