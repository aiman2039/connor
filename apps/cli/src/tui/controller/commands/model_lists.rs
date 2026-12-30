//! The full model lists behind `/model`: what each provider and each agent CLI offers. The
//! saved list shows at once; one older than a day is read again in the background.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use connor_backend::acp::client::CliModelProbe;
use connor_backend::agent::CLI_PROVIDER_PREFIX;
use connor_backend::llm::{
    ApiAccount, CatalogCache, CatalogEntry, CatalogModel, ModelCatalog, ProviderInstances,
    SystemHost,
};

use super::Controller;
use crate::tui::sheet::SheetKind;

/// A provider's label (`openrouter:work`, `cli:codex`) and what it answered: its models and,
/// for an agent CLI, the effort levels its session offers.
type Answer = (String, Result<(Vec<CatalogModel>, Vec<String>), String>);

pub(in crate::tui::controller) struct ModelLists {
    /// Providers and agent CLIs may be asked.
    ask: bool,
    /// The last list of each provider, by label.
    pub(super) saved: BTreeMap<String, CatalogEntry>,
    loading: BTreeSet<String>,
    failed: BTreeMap<String, String>,
    /// The provider whose models are on screen, by label.
    pub(super) shown: String,
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
}

impl ModelLists {
    pub(in crate::tui::controller) fn new(ask: bool) -> Self {
        let (tx, rx) = channel();
        Self {
            ask,
            saved: BTreeMap::new(),
            loading: BTreeSet::new(),
            failed: BTreeMap::new(),
            shown: String::new(),
            tx,
            rx,
        }
    }

    /// Marks `label` as asked now; `false` when it needs no question.
    fn begin(&mut self, label: &str, again: bool) -> bool {
        let now = CatalogCache::now_ms();
        let saved = self.saved.get(label);
        let fresh = saved.is_some_and(|entry| CatalogCache::fresh(entry, now));
        if (fresh && !again) || !self.loading.insert(label.to_string()) {
            return false;
        }
        self.failed.remove(label);
        true
    }

    /// What there is to say of a list with `count` models.
    pub(super) fn note(&self, label: &str, count: usize) -> String {
        if self.loading.contains(label) {
            return "loading models…".to_string();
        }
        match count {
            0 => String::new(),
            1 => "1 model".to_string(),
            n => format!("{n} models"),
        }
    }

    /// Why the last question to `label` failed, in one line.
    pub(super) fn failure(&self, label: &str) -> Option<String> {
        let reason = self.failed.get(label)?.lines().next().unwrap_or_default();
        let short: String = reason.chars().take(160).collect();
        Some(format!("The full list did not load: {short}"))
    }
}

impl Controller {
    /// Reads the saved lists, and asks for each one that is missing or old (`again`: for all).
    pub(super) fn load_models(&mut self, again: bool) {
        let cache = CatalogCache::new(&self.root);
        self.lists.saved = cache.read();
        if !self.lists.ask {
            return;
        }
        let own = self.models.available().into_iter().map(ApiAccount::of);
        for account in own.chain(self.models.available_instances()) {
            let label = account.label();
            let Ok(client) = self.models.account_client(&account, None) else {
                continue;
            };
            if !self.lists.begin(&label, again) {
                continue;
            }
            let tx = self.lists.tx.clone();
            self.bridge.handle().spawn(async move {
                let answer = match ModelCatalog::fetch(&client).await {
                    Some(answer) => answer
                        .map(|models| (models, Vec::new()))
                        .map_err(|err| err.to_string()),
                    None => Ok((Vec::new(), Vec::new())),
                };
                let _ = tx.send((label, answer));
            });
        }
        let instances = ProviderInstances::load().unwrap_or_default();
        for instance in instances.list() {
            if instance.config.driver.api_provider().is_some() {
                continue;
            }
            // One that is not ready is listed with its reason.
            let Ok(launch) = instance.launch(&SystemHost) else {
                continue;
            };
            let label = format!("{CLI_PROVIDER_PREFIX}{}", instance.id);
            if !self.lists.begin(&label, again) {
                continue;
            }
            let dir = cache.probe_dir();
            let tx = self.lists.tx.clone();
            self.bridge.handle().spawn(async move {
                let answer = match dir {
                    Ok(dir) => CliModelProbe::run_efforts(&launch, &dir)
                        .await
                        .map_err(|err| err.to_string()),
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send((label, answer));
            });
        }
    }

    /// Ctrl+R in the model list.
    pub(in crate::tui::controller) fn reload_models(&mut self) {
        if self.model_list_open() {
            self.load_models(true);
            self.refresh_models();
        }
    }

    /// Each tick: saves the lists that arrived and shows them in the open model list.
    pub(in crate::tui::controller) fn poll_models(&mut self) {
        let answers: Vec<Answer> = self.lists.rx.try_iter().collect();
        if answers.is_empty() {
            return;
        }
        let cache = CatalogCache::new(&self.root);
        for (label, answer) in answers {
            self.lists.loading.remove(&label);
            match answer {
                Ok((models, efforts)) => {
                    let entry = CatalogEntry {
                        fetched_ms: CatalogCache::now_ms(),
                        models,
                        efforts,
                    };
                    // Not saved: the next `/model` asks again.
                    let _ = cache.save(&label, entry.clone());
                    self.lists.saved.insert(label, entry);
                }
                // The last list stays.
                Err(reason) => {
                    self.lists.failed.insert(label, reason);
                }
            }
        }
        if self.model_list_open() {
            self.refresh_models();
        }
    }

    fn model_list_open(&self) -> bool {
        let sheet = self.app.sheet.as_ref();
        sheet.is_some_and(|s| matches!(s.kind, SheetKind::Providers | SheetKind::Models))
    }

    /// New rows; the filter, the effort and the selected model stay.
    fn refresh_models(&mut self) {
        let kind = self.app.sheet.as_ref().map(|sheet| sheet.kind);
        let rows = match kind {
            Some(SheetKind::Models) => self.model_rows(&self.lists.shown),
            _ => self.provider_rows(),
        };
        if let Some(sheet) = &mut self.app.sheet {
            let picked = sheet.picked().map(|item| item.id);
            sheet.rows = rows;
            sheet.move_by(0);
            if let Some(id) = picked {
                sheet.select(&id);
            }
        }
    }
}
