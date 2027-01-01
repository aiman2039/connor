//! `/model`, `/effort` and `/status` through the controller, with a scripted client.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::ThreadStore;
use connor_backend::config::{LayeredSettings, SETTING_KEYS};
use connor_backend::llm::{
    CatalogCache, CatalogEntry, CatalogModel, ContentBlock, Message, ModelClient, ModelPool,
    ModelResponse, ModelSettings, Provider, Role, ScriptedClient, StopReason, Usage,
};

use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::Action;
use crate::tui::sheet::{SheetHelpers, SheetItem};
use crate::tui::transcript::Entry;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-model-test");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    dir.canonical()
}

/// Two replies, each reporting token use.
fn controller(root: &Path) -> Controller {
    Controller::new(ControllerInput {
        compact_at: Some(150_000),
        ..controller_input(root)
    })
}

fn controller_input(root: &Path) -> ControllerInput {
    let reply = |text: &str| ModelResponse {
        message: Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        },
        stop: StopReason::EndTurn,
        usage: Usage {
            input_tokens: 1_000,
            output_tokens: 20,
            cache_read_tokens: 5,
            cache_write_tokens: 0,
        },
        notices: Vec::new(),
    };
    let client = ModelClient::Scripted(ScriptedClient::new(vec![reply("one"), reply("two")]));
    ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(client)),
        max_steps: 10,
        compact_at: None,
    }
}

fn submit(c: &mut Controller, line: &str) {
    c.app.input.restore(line.to_string());
    c.dispatch(Action::Send);
}

async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

fn last_notice(c: &Controller) -> String {
    c.app
        .transcript
        .entries
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::Notice(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The rows of the model list.
fn rows(c: &Controller) -> Vec<SheetItem> {
    let sheet = c.app.sheet.as_ref().unwrap();
    SheetHelpers::items(&sheet.rows).cloned().collect()
}

fn overlay(c: &Controller) -> (String, String) {
    let overlay = c.app.overlay.as_ref().unwrap();
    (overlay.title.clone(), overlay.lines.join("\n"))
}

/// The effort the open model list shows; closes it.
fn effort(c: &mut Controller) -> String {
    let choice = c.app.sheet.take().unwrap().choice.unwrap();
    choice.options[choice.selected].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn model_before_a_thread_sets_the_next_thread() {
    let root = repo();
    let mut c = controller(&root);

    submit(&mut c, "/model");
    assert_eq!(
        c.app.sheet.as_ref().unwrap().subtitle,
        "for the next new thread"
    );
    // The providers first, the one in use with its model; Enter opens its models.
    let providers = rows(&c);
    let ids: Vec<&str> = providers.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids[..3],
        [
            "provider:anthropic",
            "provider:openai",
            "provider:openrouter"
        ]
    );
    assert_eq!(providers[0].value, "claude-opus-5-5");
    assert_eq!(providers[1].hint, "3 models");
    c.dispatch(Action::SheetPick);
    let listed = rows(&c);
    let used: Vec<&str> = listed
        .iter()
        .filter(|r| r.value == "in use")
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(used, ["anthropic/claude-opus-5-5"]);
    assert!(
        listed.iter().all(|r| r.id.starts_with("anthropic/")),
        "{listed:?}"
    );
    // Esc goes back to the providers, at the same one; again, it closes.
    c.dispatch(Action::SheetClose);
    let picked = c.app.sheet.as_ref().unwrap().picked().unwrap();
    assert_eq!(picked.id, "provider:anthropic");
    c.dispatch(Action::SheetClose);
    assert_eq!(c.app.sheet, None);
    c.app.sheet = None;

    submit(&mut c, "/model openai/gpt-5-mini");
    assert_eq!(c.app.flash, None);
    assert_eq!(c.app.status.model, "gpt-5-mini");
    assert!(last_notice(&c).contains("new threads start on openai/gpt-5-mini"));

    submit(&mut c, "hello");
    settle(&mut c).await;
    let headers = ThreadStore::new(&root).list().unwrap();
    assert_eq!(
        (headers[0].provider.as_str(), headers[0].model.as_str()),
        ("openai", "gpt-5-mini")
    );
}

/// The models that can be used come first; a provider without a key is one row that asks
/// for the key and then shows its models.
#[tokio::test(flavor = "multi_thread")]
async fn a_provider_without_a_key_is_one_row_below_the_models() {
    let root = repo();
    let mut c = controller(&root);
    let pool = ModelPool::offline();
    let client = ModelClient::Scripted(ScriptedClient::new(Vec::new()));
    pool.insert(Provider::Anthropic, Arc::new(client));
    c.models = Arc::new(pool);
    submit(&mut c, "/model");
    let listed = rows(&c);
    assert_eq!(listed[0].id, "provider:anthropic");
    let openai: Vec<_> = listed.iter().filter(|r| r.id.contains("openai")).collect();
    assert_eq!(openai.len(), 1, "{listed:?}");
    assert_eq!(openai[0].id, "key:openai");
    assert_eq!(openai[0].hint, "Enter adds a key");

    // The filter finds it by a model's name.
    "gpt-5-mini"
        .chars()
        .for_each(|ch| c.dispatch(Action::SheetType(ch)));
    c.dispatch(Action::SheetPick);
    assert_eq!(c.app.secret.as_ref().unwrap().provider, "openai");
    "sk-test"
        .chars()
        .for_each(|ch| c.dispatch(Action::SecretType(ch)));
    c.dispatch(Action::SecretSubmit);
    let picked = c.app.sheet.as_ref().unwrap().picked().unwrap();
    assert_eq!(picked.id, "openai/gpt-5");
    assert!(picked.no_choice, "OpenAI has no effort setting");
    assert_eq!(
        c.app.status.model, "claude-opus-5-5",
        "nothing is chosen yet"
    );
}

/// Every model of the provider's own list is in the picker, after the curated ones, and found
/// by the provider's name for it.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_has_every_model_the_provider_offers() {
    let root = repo();
    let models = vec![CatalogModel {
        id: "moonshot/k9".into(),
        name: Some("Kimi K9".into()),
        context: None,
    }];
    let fetched_ms = CatalogCache::now_ms();
    let entry = CatalogEntry {
        fetched_ms,
        models,
        efforts: Vec::new(),
    };
    CatalogCache::new(&root).save("openrouter", entry).unwrap();
    let mut c = controller(&root);
    submit(&mut c, "/model");
    let search = |c: &mut Controller, text: &str| {
        text.chars()
            .for_each(|ch| c.dispatch(Action::SheetType(ch)));
    };
    // A model's name finds its provider, and the search goes on in its models.
    search(&mut c, "kimi");
    c.dispatch(Action::SheetPick);
    let sheet = c.app.sheet.as_ref().unwrap();
    assert_eq!(sheet.title, "OpenRouter");
    assert_eq!(sheet.query.as_deref(), Some("kimi"));
    let listed = rows(&c);
    let at = |id: &str| listed.iter().position(|r| r.id == id);
    assert!(at("openrouter/moonshot/k9") > at("openrouter/openai/gpt-5-nano"));
    c.dispatch(Action::SheetPick);
    assert_eq!(c.app.status.model, "moonshot/k9");

    // The provider's own name does not filter its models; an id that is not listed is one of
    // this provider.
    submit(&mut c, "/model");
    search(&mut c, "openai");
    c.dispatch(Action::SheetPick);
    let sheet = c.app.sheet.as_ref().unwrap();
    assert_eq!(
        (sheet.title.as_str(), sheet.query.as_deref()),
        ("OpenAI", Some(""))
    );
    search(&mut c, "x-new");
    c.dispatch(Action::SheetPick);
    assert_eq!(c.app.status.model, "x-new");
    assert!(last_notice(&c).contains("openai/x-new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn model_switches_and_saves_the_open_thread() {
    let root = repo();
    let mut c = controller(&root);
    submit(&mut c, "hello");
    settle(&mut c).await;
    let id = c.app.status.thread_id.clone().unwrap();

    submit(&mut c, "/model openrouter/anthropic/claude-sonnet-5-5");
    assert_eq!(c.app.flash, None);
    assert_eq!(c.app.status.model, "anthropic/claude-sonnet-5-5");
    // Another provider: the notice says what goes over (#544); the short history fits.
    let notice = last_notice(&c);
    assert!(
        notice.starts_with("Moved from anthropic/claude-opus-5-5 to openrouter/")
            && notice.contains("goes over in full"),
        "{notice}"
    );
    // A bare id keeps the provider.
    submit(&mut c, "/model google/gemini-2.5-pro");
    assert_eq!(c.app.status.model, "google/gemini-2.5-pro");
    let (header, _, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert_eq!(
        (header.provider.as_str(), header.model.as_str()),
        ("openrouter", "google/gemini-2.5-pro")
    );

    // The list starts on the thread's model.
    submit(&mut c, "/model");
    c.dispatch(Action::SheetPick);
    let picked = c.app.sheet.take().unwrap().picked().unwrap();
    assert_eq!(
        (picked.id.as_str(), picked.value.as_str()),
        ("openrouter/google/gemini-2.5-pro", "in use")
    );

    // Two words are two arguments: the catalog refuses them and keeps the input.
    submit(&mut c, "/model gpt 5");
    assert!(c.app.flash.as_deref().unwrap().contains("at most 1"));
    assert_eq!(c.app.input.text(), "/model gpt 5");

    // The next turn runs on the saved thread with the new model.
    c.app.input.take();
    submit(&mut c, "again");
    settle(&mut c).await;
    assert!(
        c.app
            .transcript
            .entries
            .contains(&Entry::Assistant("two".into()))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn effort_is_shown_set_per_thread_and_checked() {
    let root = repo();
    let mut c = controller(&root);

    submit(&mut c, "/effort");
    assert_eq!(effort(&mut c), "high");
    submit(&mut c, "/effort low");
    assert!(last_notice(&c).contains("effort low for new threads"));
    submit(&mut c, "/effort");
    assert_eq!(effort(&mut c), "low");

    submit(&mut c, "hello");
    settle(&mut c).await;
    let id = c.app.status.thread_id.clone().unwrap();
    let store = ThreadStore::new(&root);
    assert_eq!(store.header(&id).unwrap().effort.as_deref(), Some("low"));

    submit(&mut c, "/effort MAX");
    assert!(last_notice(&c).contains("effort max for this thread"));
    assert_eq!(store.header(&id).unwrap().effort.as_deref(), Some("max"));
    submit(&mut c, "/effort");
    assert_eq!(effort(&mut c), "max");

    // ←→ in the model list changes it; Enter keeps the choice.
    submit(&mut c, "/model");
    c.dispatch(Action::SheetPick);
    c.dispatch(Action::SheetLeft);
    c.dispatch(Action::SheetPick);
    let saved = store.header(&id).unwrap().effort;
    assert!(
        saved.is_some() && saved.as_deref() != Some("max"),
        "{saved:?}"
    );

    submit(&mut c, "/effort turbo");
    let flash = c.app.flash.clone().unwrap();
    assert!(flash.contains("not one of low, medium, high"), "{flash}");

    // OpenAI has no effort setting.
    c.app.input.take();
    submit(&mut c, "/model openai/gpt-5");
    submit(&mut c, "/effort low");
    let flash = c.app.flash.clone().unwrap();
    assert!(
        flash.contains("openai provider has no reasoning effort"),
        "{flash}"
    );
    c.app.input.take();
    submit(&mut c, "/effort");
    let flash = c.app.flash.clone().unwrap();
    assert!(flash.contains("has no effort setting"), "{flash}");
}

#[tokio::test(flavor = "multi_thread")]
async fn status_shows_the_thread_and_works_during_a_run() {
    let root = repo();
    let mut c = controller(&root);

    submit(&mut c, "/status");
    let (title, text) = overlay(&c);
    assert_eq!(title, "Status");
    assert!(text.contains("No thread is open"), "{text}");
    assert!(
        text.contains("Model      anthropic/claude-opus-5-5"),
        "{text}"
    );

    submit(&mut c, "hello");
    settle(&mut c).await;
    submit(&mut c, "/usage");
    let (_, text) = overlay(&c);
    let id = c.app.status.thread_id.clone().unwrap();
    assert!(text.contains(&format!("Thread     {id}")), "{text}");
    assert!(text.contains("Scope      a"), "{text}");
    assert!(text.contains("Worktree   none (main tree)"), "{text}");
    assert!(text.contains("Effort     high (default)"), "{text}");
    assert!(text.contains("compacts above 150,000"), "{text}");
    assert!(
        text.contains("Tokens     in 1,000 (cache read 5, cache write 0) · out 20"),
        "{text}"
    );
    assert!(
        text.contains("Cost       <$0.01 est. (price: built-in 2026-11-10"),
        "{text}"
    );
    assert!(text.contains("MCP        none configured"), "{text}");

    // During a run: `/cost` (read-only) opens, `/model x` waits for the run.
    submit(&mut c, "again");
    assert!(c.app.status.running);
    submit(&mut c, "/cost");
    assert_eq!(overlay(&c).0, "Status");
    submit(&mut c, "/model openai/gpt-5");
    assert!(c.app.flash.as_deref().unwrap().contains("during a run"));
    c.app.input.take();
    settle(&mut c).await;

    // Totals add up over both calls and survive a reload.
    submit(&mut c, "/status");
    let (_, text) = overlay(&c);
    assert!(text.contains("in 2,000 (cache read 10"), "{text}");
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert_eq!(thread.usage.output_tokens, 40);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_context_window_is_limited_by_the_models_context() {
    let root = repo();
    let model = ModelSettings::new(Provider::Anthropic, None, "high")
        .unwrap()
        .model;
    CatalogCache::new(&root)
        .save(
            "anthropic",
            CatalogEntry {
                fetched_ms: CatalogCache::now_ms(),
                models: vec![CatalogModel {
                    id: model,
                    name: None,
                    context: Some(128_000),
                }],
                efforts: Vec::new(),
            },
        )
        .unwrap();
    let mut c = controller(&root);
    submit(&mut c, "/window");
    assert_eq!(
        last_notice(&c),
        "context window 128,000 (model limit 128,000)"
    );
    submit(&mut c, "/window 200k");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap_or_default()
            .contains("context window 200,000 is above the model's limit 128,000"),
        "{:?}",
        c.app.flash
    );
    submit(&mut c, "/window 100k");
    assert_eq!(
        last_notice(&c),
        "context window set to 100,000 (model limit 128,000)"
    );
    assert_eq!(c.compact_at, Some(100_000));
    assert_eq!(c.app.status.compact_at, 100_000);
    submit(&mut c, "/window max");
    assert_eq!(c.compact_at, Some(128_000));
    assert_eq!(c.app.status.compact_at, 128_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_window_set_the_model_limit_is_the_window() {
    let root = repo();
    let model = ModelSettings::new(Provider::Anthropic, None, "high")
        .unwrap()
        .model;
    let c = Controller::new(ControllerInput {
        compact_at: None,
        ..controller_input(&root)
    });
    // Unknown limit: compaction off.
    assert_eq!(c.effective_compact_at(), 0);
    assert_eq!(c.app.status.compact_at, 0);
    // Known limit: the model's window.
    CatalogCache::new(&root)
        .save(
            "anthropic",
            CatalogEntry {
                fetched_ms: CatalogCache::now_ms(),
                models: vec![CatalogModel {
                    id: model,
                    name: None,
                    context: Some(128_000),
                }],
                efforts: Vec::new(),
            },
        )
        .unwrap();
    let mut c = Controller::new(ControllerInput {
        compact_at: None,
        ..controller_input(&root)
    });
    assert_eq!(c.effective_compact_at(), 128_000);
    assert_eq!(c.app.status.compact_at, 128_000);
    // The user's own value wins, limited by the model.
    submit(&mut c, "/window 100k");
    assert_eq!(c.compact_at, Some(100_000));
    assert_eq!(c.app.status.compact_at, 100_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pick_is_saved_for_the_next_start() {
    let root = repo();
    let home = connor_backend::scope::TestRepo::new("tui-model-home");
    let saved = |name: &str| {
        let settings = LayeredSettings::load(Some(&home), &root).unwrap();
        let key = SETTING_KEYS.iter().find(|k| k.key == name).unwrap();
        settings.resolve(key, &|_| None).value
    };
    let mut c = controller(&root);
    c.settings_home = Some(home.to_path_buf());

    // Before a thread, and in an open one.
    submit(&mut c, "/effort low");
    assert_eq!(saved("model.effort").as_deref(), Some("low"));
    assert_eq!(saved("model.provider"), None);
    submit(&mut c, "/model openai/gpt-5-mini");
    assert_eq!(saved("model.provider").as_deref(), Some("openai"));
    assert_eq!(saved("model.name").as_deref(), Some("gpt-5-mini"));
    submit(&mut c, "hello");
    settle(&mut c).await;
    submit(&mut c, "/model anthropic/claude-sonnet-5-5");
    assert_eq!(saved("model.provider").as_deref(), Some("anthropic"));
    assert_eq!(saved("model.name").as_deref(), Some("claude-sonnet-5-5"));

    // What wins over the user file is named.
    let local = root.join(".connor/settings.local.jsonc");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(&local, r#"{ "model": { "effort": "high" } }"#).unwrap();
    submit(&mut c, "/effort max");
    let notice = last_notice(&c);
    assert!(
        notice.contains("still uses model.effort = high from")
            && notice.contains("settings.local.jsonc"),
        "{notice}"
    );
}
