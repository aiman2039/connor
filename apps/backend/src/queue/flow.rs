//! The model asks and the batch submit of an agent thread's review queue (`/bisect`),
//! shared by `connor tui`.

use std::collections::BTreeSet;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ItemState, ProposedItems, ReviewItem, ReviewQueue};
use crate::config::{CompilePromptInput, ConfigHelpers, HarnessConfig};
use crate::error::BackendError;
use crate::feedback::{
    FeedbackDecision, FeedbackEntry, FeedbackLog, FeedbackSubject, ReviewSubject,
};
use crate::llm::{JsonAskInput, ModelClient, StructuredHelpers};
use crate::scope::{
    ComponentStatus, ConnorMetaLock, META_FILE, ScopeHelpers, WriteCheckInput, WriteGateDecision,
};
use crate::spec::{MODEL_REASON, SPEC_FILE, StatementProposal, StatementWriter};

const QUEUE_MAX_TOKENS: u32 = 8_000;

/// The thread a queue belongs to, for prompts.
#[derive(Clone, Copy)]
pub struct QueuePlace<'a> {
    pub root: &'a Path,
    pub scope: &'a str,
    pub goal: &'a str,
}

/// Input for [`QueueFlow::ask_items`].
pub struct AskQueueItemsInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub place: QueuePlace<'a>,
    /// What the items are about (a user request, or the thread's goal).
    pub request: &'a str,
    /// The number of the first new item.
    pub next_index: usize,
}

/// Input for [`QueueFlow::ask_subitems`].
pub struct AskQueueSubitemsInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub place: QueuePlace<'a>,
    pub item: &'a ReviewItem,
    pub question: Option<&'a str>,
}

/// Input for [`QueueFlow::submit`].
pub struct SubmitQueueInput<'a> {
    pub root: &'a Path,
    pub scope: &'a str,
    pub thread_id: &'a str,
    /// Targets the user allowed once for this submit.
    pub allowed: &'a BTreeSet<String>,
    /// The statements the user accepted from a `Confirm`; `None` asks first. An empty
    /// list submits the answers without writing any statement.
    pub statements: Option<&'a [String]>,
    pub queue: &'a mut ReviewQueue,
}

/// A staged answer targets a file outside the thread's scope; nothing was saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedTarget {
    pub target_path: String,
    pub active_scope: String,
    pub reason: String,
}

/// How a submit ended.
#[derive(Debug, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// `saved` answers were submitted; `note` is for the agent.
    Submitted {
        saved: usize,
        note: Option<String>,
    },
    Blocked(BlockedTarget),
    /// The answers would add these statements to the scope's spec; nothing was saved
    /// until the user accepts (or rejects) them.
    Confirm(StatementProposal),
}

/// Fields of a new open item.
struct OpenItem {
    title: String,
    prompt: String,
    options: Vec<String>,
    target_files: Vec<String>,
}

pub struct QueueFlow;

impl QueueFlow {
    /// The system prompt of a queue ask: harness rules, goal, scope and its AGENTS.md chain.
    pub(super) fn system_prompt(place: QueuePlace<'_>, config: &HarnessConfig) -> String {
        let QueuePlace { root, scope, goal } = place;
        let chain = ScopeHelpers::collect_agents_chain(root, scope);
        let pairs: Vec<(String, String)> = chain.into_iter().map(|(p, c, _)| (p, c)).collect();
        ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config,
            goal,
            scope_folder: scope,
            agents_chain: &pairs,
        })
    }

    pub(super) fn items_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "assistantReply": { "type": "string" },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } },
                            "targetFiles": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title", "prompt", "options", "targetFiles"]
                    }
                }
            },
            "required": ["assistantReply", "items"]
        })
    }

    pub(super) fn items_prompt(scope: &str, request: &str) -> String {
        format!(
            "User request in scope '{scope}': {}\nBreak your proposal into 2-4 discrete One-by-One review items so the human can review them one at a time before execution.",
            request.trim()
        )
    }

    /// Review items from the model's reply, numbered from `next_index`.
    pub(super) fn parse_items(value: &Value, next_index: usize) -> ProposedItems {
        let reply = value
            .get("assistantReply")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let items = Self::array(value, "items")
            .iter()
            .enumerate()
            .map(|(offset, item)| {
                Self::open_item(OpenItem {
                    title: format!(
                        "{}. {}",
                        next_index + offset,
                        Self::text(item, "title").unwrap_or("Review item")
                    ),
                    prompt: Self::text(item, "prompt").unwrap_or_default().to_string(),
                    options: Self::options(item, &["Approve", "Revise", "Skip"]),
                    target_files: Self::strings(item, "targetFiles"),
                })
            })
            .collect();
        ProposedItems { reply, items }
    }

    /// The item shown when the model gave none.
    pub(super) fn fallback_item(scope: &str, request: &str, next_index: usize) -> ReviewItem {
        let default_file = if scope == "." {
            META_FILE.to_string()
        } else {
            format!("{scope}/{META_FILE}")
        };
        Self::open_item(OpenItem {
            title: format!("{next_index}. Scoped step for '{scope}'"),
            prompt: format!(
                "Proposed action in '{scope}' for \"{}\": confirm before execution.",
                request.trim()
            ),
            options: vec![
                format!("Approve and lock in {META_FILE}"),
                "Keep in-memory only".to_string(),
                "Split into smaller steps".to_string(),
            ],
            target_files: vec![default_file],
        })
    }

    pub(super) fn subitems_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "subitems": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title", "prompt", "options"]
                    }
                }
            },
            "required": ["subitems"]
        })
    }

    pub(super) fn subitems_prompt(item: &ReviewItem, question: Option<&str>) -> String {
        format!(
            "Stateless side-call: split this single review item into 2 smaller sub-items without changing any other items.\nItem: {} — {}\nUser question: {}",
            item.title,
            item.prompt,
            question.unwrap_or("Break into smaller steps")
        )
    }

    /// Sub-items of `item` from the model's reply; they keep its target files.
    pub(super) fn parse_subitems(value: &Value, item: &ReviewItem) -> Vec<ReviewItem> {
        Self::array(value, "subitems")
            .iter()
            .map(|sub| ReviewItem {
                expanded_detail: Some(
                    "Bisected via stateless side-call (not submitted to main thread)".to_string(),
                ),
                ..Self::open_item(OpenItem {
                    title: Self::text(sub, "title").unwrap_or("Sub-step").to_string(),
                    prompt: Self::text(sub, "prompt").unwrap_or_default().to_string(),
                    options: Self::options(sub, &["Approve", "Skip"]),
                    target_files: item.target_files.clone(),
                })
            })
            .collect()
    }

    /// Asks `client` for review items about `request`; the fallback item when the model
    /// fails or proposes none (the reply then says why).
    pub async fn ask_items(input: AskQueueItemsInput<'_>) -> ProposedItems {
        let AskQueueItemsInput {
            client,
            model,
            place,
            request,
            next_index,
        } = input;
        let system = Self::system_prompt(place, &HarnessConfig::default());
        let scope = place.scope;
        let asked = StructuredHelpers::ask_json(&JsonAskInput {
            client,
            model,
            system: &system,
            user: &Self::items_prompt(scope, request),
            schema: &Self::items_schema(),
            max_tokens: QUEUE_MAX_TOKENS,
        })
        .await;
        let mut proposed = match asked {
            Ok(value) => Self::parse_items(&value, next_index),
            Err(err) => ProposedItems {
                reply: format!("Model unavailable ({err}); default review item shown."),
                items: Vec::new(),
            },
        };
        if proposed.items.is_empty() {
            proposed.items = vec![Self::fallback_item(scope, request, next_index)];
        }
        proposed
    }

    /// Asks `client` to split `item`; empty when the model fails (the caller then splits
    /// it in place).
    pub async fn ask_subitems(input: AskQueueSubitemsInput<'_>) -> Vec<ReviewItem> {
        let AskQueueSubitemsInput {
            client,
            model,
            place,
            item,
            question,
        } = input;
        let system = Self::system_prompt(place, &HarnessConfig::default());
        StructuredHelpers::ask_json(&JsonAskInput {
            client,
            model,
            system: &system,
            user: &Self::subitems_prompt(item, question),
            schema: &Self::subitems_schema(),
            max_tokens: QUEUE_MAX_TOKENS,
        })
        .await
        .map(|value| Self::parse_subitems(&value, item))
        .unwrap_or_default()
    }

    /// Submit Batch: `Blocked` when a staged answer targets a file outside the scope and
    /// is not in `allowed`; `Confirm` with the exact `unverified` lines the answers would
    /// add to the scope's `.connor.md` while the user has not decided; otherwise writes the
    /// accepted statements, logs the answers and locks them. Items already locked are not
    /// saved or logged again. A failed save leaves the queue as it was.
    pub fn submit(input: SubmitQueueInput<'_>) -> Result<SubmitOutcome, BackendError> {
        let SubmitQueueInput {
            root,
            scope,
            thread_id,
            allowed,
            statements,
            queue,
        } = input;
        let gate = TargetGate {
            root,
            scope,
            allowed,
        };
        if let Some(blocked) = gate.blocked_target(queue) {
            return Ok(SubmitOutcome::Blocked(blocked));
        }
        let drafted = Self::drafted(queue);
        let lines = Self::statement_lines(&drafted);
        let accepted: Vec<String> = match statements {
            None => {
                if let Some(proposal) = StatementWriter::preview(root, scope, &lines, MODEL_REASON)?
                {
                    return Ok(SubmitOutcome::Confirm(proposal));
                }
                Vec::new()
            }
            // Only statements these answers propose: a client cannot add others.
            Some(list) => lines
                .into_iter()
                .filter(|line| list.iter().any(|a| Self::same(a, line)))
                .collect(),
        };
        let saved = drafted.len();
        Self::save_specs(root, scope, &drafted, &accepted)?;
        for (item, answer) in &drafted {
            FeedbackLog::record(
                root,
                &FeedbackEntry {
                    decision: FeedbackDecision::from_answer(answer),
                    subject: FeedbackSubject::ReviewItem(ReviewSubject {
                        item_id: item.id.clone(),
                        title: item.title.clone(),
                        prompt: item.prompt.clone(),
                        answer: answer.clone(),
                        comments: item.comments.clone(),
                    }),
                    scope: scope.to_string(),
                    thread_id: Some(thread_id.to_string()),
                    model: None,
                },
            );
        }
        let note = Self::agent_note(scope, &drafted, !accepted.is_empty());
        queue.lock_answered();
        Ok(SubmitOutcome::Submitted { saved, note })
    }

    /// The items with a staged answer that is not yet submitted.
    fn drafted(queue: &ReviewQueue) -> Vec<(ReviewItem, String)> {
        queue
            .items()
            .iter()
            .filter_map(|item| match &item.state {
                ItemState::Drafted { answer, .. } => {
                    Some((item.clone(), answer.as_str().to_string()))
                }
                _ => None,
            })
            .collect()
    }

    /// The statement each answer proposes: `<item title>: <answer>`.
    fn statement_lines(drafted: &[(ReviewItem, String)]) -> Vec<String> {
        drafted
            .iter()
            .map(|(item, answer)| format!("{}: {answer}", item.title))
            .collect()
    }

    /// Equal up to runs of whitespace (the spec keeps statements on one line).
    fn same(a: &str, b: &str) -> bool {
        a.split_whitespace().eq(b.split_whitespace())
    }

    /// The `[context]` note for the agent thread; `None` when nothing was submitted.
    fn agent_note(scope: &str, drafted: &[(ReviewItem, String)], written: bool) -> Option<String> {
        if drafted.is_empty() {
            return None;
        }
        let lines: Vec<String> = drafted
            .iter()
            .map(|(item, answer)| {
                let comments = if item.comments.is_empty() {
                    String::new()
                } else {
                    format!(" [comments: {}]", item.comments.join("; "))
                };
                format!("- {}: {answer}{comments}", item.title)
            })
            .collect();
        let place = if written {
            format!("added as `unverified` statements to the `{SPEC_FILE}` of `{scope}`")
        } else {
            format!("for `{scope}`; not written to its `{SPEC_FILE}`")
        };
        Some(format!("Review answers {place}:\n{}", lines.join("\n")))
    }

    fn open_item(fields: OpenItem) -> ReviewItem {
        let OpenItem {
            title,
            prompt,
            options,
            target_files,
        } = fields;
        ReviewItem {
            id: Uuid::new_v4().to_string(),
            title,
            prompt,
            options,
            state: ItemState::Open,
            comments: Vec::new(),
            expanded_detail: None,
            target_files,
        }
    }

    fn array<'v>(value: &'v Value, key: &str) -> &'v [Value] {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn text<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
        value.get(key).and_then(Value::as_str)
    }

    fn strings(value: &Value, key: &str) -> Vec<String> {
        Self::array(value, key)
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    /// The item's options, or `default` when it has none.
    fn options(value: &Value, default: &[&str]) -> Vec<String> {
        let options = Self::strings(value, "options");
        if options.is_empty() {
            default.iter().map(|o| (*o).to_string()).collect()
        } else {
            options
        }
    }
}

/// The write gate a submit checks.
struct TargetGate<'a> {
    root: &'a Path,
    scope: &'a str,
    allowed: &'a BTreeSet<String>,
}

impl TargetGate<'_> {
    /// The first staged answer's target outside the scope that is not allowed.
    fn blocked_target(&self, queue: &ReviewQueue) -> Option<BlockedTarget> {
        let Self {
            root,
            scope,
            allowed,
        } = *self;
        for (item, _) in QueueFlow::drafted(queue) {
            for candidate in item.target_files {
                let decision = ScopeHelpers::check_write_gate(&WriteCheckInput {
                    workspace_root: root,
                    active_scope_folder: scope,
                    candidate_path: &candidate,
                    approved_once_paths: allowed,
                });
                if let WriteGateDecision::RequiresApproval {
                    target_path,
                    active_scope,
                    reason,
                } = decision
                {
                    return Some(BlockedTarget {
                        target_path,
                        active_scope,
                        reason,
                    });
                }
            }
        }
        None
    }
}

impl QueueFlow {
    fn save_specs(
        root: &Path,
        scope: &str,
        drafted: &[(ReviewItem, String)],
        accepted: &[String],
    ) -> Result<(), BackendError> {
        if drafted.is_empty() {
            return Ok(());
        }
        let lock = ConnorMetaLock::acquire(root, scope)?;
        let mut meta = lock.read()?.unwrap_or_default();
        // The accepted answers are `unverified` lines in the spec block, never prose in
        // `.connor.jsonc`.
        StatementWriter::propose(root, scope, accepted, MODEL_REASON)?;
        meta.status = Some(ComponentStatus::Approved);
        lock.save(&meta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{ProposedItems as Proposed, QueueStore, StageInput};

    /// The `unverified` statements of `<folder>/.connor.md` with the model reason.
    fn proposed(root: &Path, folder: &str) -> Vec<String> {
        let Ok(text) = std::fs::read_to_string(root.join(folder).join(".connor.md")) else {
            return Vec::new();
        };
        let spec = crate::spec::SpecParser::parse(&text, folder).unwrap();
        spec.unverified
            .iter()
            .filter(|u| u.reason == MODEL_REASON)
            .map(|u| u.text.clone())
            .collect()
    }

    fn root() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("queue-flow");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir
    }

    fn queue_with(items: Vec<ReviewItem>) -> ReviewQueue {
        let mut queue = ReviewQueue::default();
        queue.add_items(Proposed {
            reply: String::new(),
            items,
        });
        queue
    }

    fn answer(queue: &mut ReviewQueue, n: usize, text: &str) {
        let item_id = queue.items()[n].id.clone();
        queue
            .stage(StageInput {
                item_id,
                answer: Some(text.to_string()),
                comment: None,
            })
            .unwrap();
    }

    /// A submit that accepts every proposed statement after the `Confirm`.
    fn submit(root: &Path, queue: &mut ReviewQueue, allowed: &[&str]) -> SubmitOutcome {
        let allowed: BTreeSet<String> = allowed.iter().map(|s| (*s).to_string()).collect();
        let first = QueueFlow::submit(SubmitQueueInput {
            root,
            scope: "a",
            thread_id: "t1",
            allowed: &allowed,
            statements: None,
            queue: &mut *queue,
        })
        .unwrap();
        let SubmitOutcome::Confirm(proposal) = first else {
            return first;
        };
        assert!(
            proposed(root, "a").is_empty(),
            "nothing written before accepting"
        );
        QueueFlow::submit(SubmitQueueInput {
            root,
            scope: "a",
            thread_id: "t1",
            allowed: &allowed,
            statements: Some(&proposal.statements),
            queue,
        })
        .unwrap()
    }

    #[test]
    fn parsed_items_are_numbered_and_get_default_options() {
        let value = json!({
            "assistantReply": "ok",
            "items": [
                { "title": "One", "prompt": "p", "options": [], "targetFiles": ["a/x"] },
                { "prompt": "q", "options": ["y"], "targetFiles": [] }
            ]
        });
        let proposed = QueueFlow::parse_items(&value, 3);
        assert_eq!(proposed.reply, "ok");
        let titles: Vec<&str> = proposed.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["3. One", "4. Review item"]);
        assert_eq!(proposed.items[0].options, ["Approve", "Revise", "Skip"]);
        assert_eq!(proposed.items[0].target_files, ["a/x"]);
        let fallback = QueueFlow::fallback_item("a", " do it ", 1);
        assert_eq!(fallback.target_files, ["a/.connor.jsonc"]);
        assert!(fallback.prompt.contains("\"do it\""));
    }

    #[test]
    fn submit_saves_only_staged_answers_and_locks_them() {
        let root = root();
        std::fs::write(root.join("a/.connor.jsonc"), r#"{ "title": "A" }"#).unwrap();
        let mut queue = queue_with(vec![
            QueueFlow::fallback_item("a", "x", 1),
            QueueFlow::fallback_item("a", "y", 2),
            QueueFlow::fallback_item("a", "z", 3),
        ]);
        answer(&mut queue, 0, "strict");
        answer(&mut queue, 2, "skip");

        let first = submit(&root, &mut queue, &[]);
        let SubmitOutcome::Submitted { saved, note } = first else {
            panic!("blocked: {first:?}");
        };
        assert_eq!(saved, 2);
        let note = note.unwrap();
        assert!(note.contains("1. Scoped step for 'a': strict"), "{note}");
        assert!(note.contains("`a`"), "{note}");
        assert!(
            !note.contains("2. Scoped"),
            "an open item is not in the note: {note}"
        );
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert!(
            meta.spec.is_empty(),
            "no prose in .connor.jsonc: {:?}",
            meta.spec
        );
        let lines = proposed(&root, "a");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].ends_with(": strict"), "{lines:?}");
        assert_eq!(meta.status, Some(ComponentStatus::Approved));
        let states: Vec<&str> = queue.items().iter().map(|i| i.state.label()).collect();
        assert_eq!(states, ["locked", "unanswered", "locked"]);

        // Nothing new: no save, no log, no note.
        let again = submit(&root, &mut queue, &[]);
        assert_eq!(
            again,
            SubmitOutcome::Submitted {
                saved: 0,
                note: None
            }
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rejected_confirm_submits_without_writing_statements() {
        let root = root();
        let mut queue = queue_with(vec![QueueFlow::fallback_item("a", "x", 1)]);
        answer(&mut queue, 0, "strict");
        let only_foreign = ["Something the model never proposed".to_string()];
        for accepted in [&[][..], &only_foreign[..]] {
            let mut copy = queue.clone();
            let outcome = QueueFlow::submit(SubmitQueueInput {
                root: &root,
                scope: "a",
                thread_id: "t1",
                allowed: &BTreeSet::new(),
                statements: Some(accepted),
                queue: &mut copy,
            })
            .unwrap();
            let SubmitOutcome::Submitted { saved, note } = outcome else {
                panic!("{outcome:?}");
            };
            assert_eq!(saved, 1);
            assert!(note.unwrap().contains("not written"));
            assert_eq!(copy.items()[0].state.label(), "locked");
            assert!(proposed(&root, "a").is_empty(), "{accepted:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_target_outside_the_scope_blocks_until_allowed() {
        let root = root();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a/.connor.jsonc"), r#"{ "title": "A" }"#).unwrap();
        let mut item = QueueFlow::fallback_item("a", "x", 1);
        item.target_files = vec!["b/file.rs".to_string()];
        let mut queue = queue_with(vec![item]);
        answer(&mut queue, 0, "yes");

        let blocked = submit(&root, &mut queue, &[]);
        let SubmitOutcome::Blocked(blocked) = blocked else {
            panic!("not blocked: {blocked:?}");
        };
        assert_eq!(blocked.target_path, "b/file.rs");
        assert_eq!(
            queue.items()[0].state.label(),
            "answered",
            "nothing changed"
        );
        assert!(
            proposed(&root, "a").is_empty(),
            "nothing saved while blocked"
        );

        let SubmitOutcome::Submitted { saved, .. } = submit(&root, &mut queue, &["b/file.rs"])
        else {
            panic!("still blocked");
        };
        assert_eq!(saved, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_spec_save_keeps_the_answers_staged() {
        use std::os::unix::fs::PermissionsExt;
        let root = root();
        std::fs::write(root.join("a/.connor.jsonc"), r#"{ "title": "A" }"#).unwrap();
        let mut item = QueueFlow::fallback_item("a", "x", 1);
        item.target_files = Vec::new();
        let store = QueueStore::new(&root);
        store
            .update::<_, BackendError>("t1", |q| {
                q.add_items(Proposed {
                    reply: String::new(),
                    items: vec![item],
                });
                answer(q, 0, "yes");
                Ok(())
            })
            .unwrap();

        let accept = ["1. Scoped step for 'a': yes".to_string()];
        let dir = root.join("a");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed = store.update::<_, BackendError>("t1", |queue| {
            QueueFlow::submit(SubmitQueueInput {
                root: &root,
                scope: "a",
                thread_id: "t1",
                allowed: &BTreeSet::new(),
                statements: Some(&accept),
                queue,
            })
            .map(|_| ())
        });
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(failed.is_err(), "the save error reaches the caller");
        let queue = store.load("t1").unwrap();
        assert_eq!(queue.items()[0].state.label(), "answered", "not locked");
        store
            .update::<_, BackendError>("t1", |queue| {
                QueueFlow::submit(SubmitQueueInput {
                    root: &root,
                    scope: "a",
                    thread_id: "t1",
                    allowed: &BTreeSet::new(),
                    statements: Some(&accept),
                    queue,
                })
                .map(|_| ())
            })
            .unwrap();
        assert_eq!(proposed(&root, "a").len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
