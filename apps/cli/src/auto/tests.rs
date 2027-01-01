//! `connor init --auto` on fixture repos with a scripted model.

use std::cell::RefCell;

use connor_backend::init::SectionHelpers;
use connor_backend::scip::ScipIndex;
use connor_backend::scope::TestRepo;
use serde_json::{Value, json};

use super::{Ask, AutoInit, AutoInput, AutoOutcome, JsonAsker};

/// Answers every component an ask names; records the asks.
#[derive(Default)]
pub(super) struct ScriptedAsker {
    pub(super) asks: RefCell<Vec<Ask>>,
    /// The `rules` answer per component folder.
    pub(super) rules: Vec<(&'static str, Vec<&'static str>)>,
    /// The repair answer per component folder: (folder, lines to add, lines to remove).
    pub(super) repairs: Vec<Repairs>,
}

pub(super) type Repairs = (&'static str, Vec<&'static str>, Vec<&'static str>);

impl ScriptedAsker {
    /// True for an ask of the repair loop (its answers have `add`).
    pub(super) fn is_repair(ask: &Ask) -> bool {
        ask.schema["properties"]["components"]["items"]["properties"]
            .get("add")
            .is_some()
    }

    fn repair(&self, folder: &str) -> Value {
        let (add, remove) = self
            .repairs
            .iter()
            .find(|(f, _, _)| *f == folder)
            .map_or_default(|(_, add, remove)| (add.clone(), remove.clone()));
        json!({ "component": folder, "add": add, "remove": remove })
    }
}

impl ScriptedAsker {
    /// The folders an ask names (`### Component `<folder>``), in order.
    pub(super) fn folders(ask: &Ask) -> Vec<String> {
        ask.user
            .split("### Component `")
            .skip(1)
            .filter_map(|rest| rest.split('`').next())
            .map(str::to_string)
            .collect()
    }

    pub(super) fn answer(folder: &str) -> Value {
        json!({
            "component": folder,
            "purpose": format!("Does {folder}"),
            "overview": format!("{folder} does its work."),
            "invariants": [format!("{folder} keeps its state")],
            "sideEffects": "None.",
            "notes": "- Run the tests."
        })
    }
}

impl JsonAsker for ScriptedAsker {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        self.asks.borrow_mut().push(ask.clone());
        if Self::is_repair(ask) {
            let components: Vec<Value> =
                Self::folders(ask).iter().map(|f| self.repair(f)).collect();
            return Ok(json!({ "components": components }));
        }
        let components: Vec<Value> = Self::folders(ask)
            .iter()
            .map(|f| {
                let mut answer = Self::answer(f);
                if let Some((_, rules)) = self.rules.iter().find(|(folder, _)| folder == f) {
                    answer["rules"] = json!(rules);
                }
                answer
            })
            .collect();
        Ok(json!({ "components": components }))
    }
}

pub(super) fn fixture(files: &[(&str, &str)]) -> TestRepo {
    let dir = TestRepo::new("init-auto");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

pub(super) fn run(dir: &TestRepo, dry_run: bool, component: Option<&str>) -> (AutoOutcome, usize) {
    let asker = ScriptedAsker::default();
    let scip = ScipIndex::new();
    let outcome = AutoInit::run(
        &AutoInput {
            root: dir,
            scip: &scip,
            dry_run,
            component,
            only_new: false,
            max_rounds: super::DEFAULT_ROUNDS,
        },
        &asker,
    )
    .unwrap();
    let asks = asker.asks.borrow().len();
    (outcome, asks)
}

pub(super) fn read(dir: &TestRepo, path: &str) -> String {
    std::fs::read_to_string(dir.join(path)).unwrap()
}

/// A large component: its current `.connor.md` alone passes the size of a shared ask.
fn large_spec() -> String {
    format!(
        "# C\n\n{}\n\n```connor\ncomponent lib/c\npurpose \"c\"\n```\n",
        "Long notes. ".repeat(400)
    )
}

#[test]
fn resumed_parent_sees_the_saved_child_contract() {
    let dir = fixture(&[(".connor.jsonc", "{}"), ("nested/leaf/.connor.jsonc", "{}")]);
    let (child, _) = run(&dir, false, Some("nested/leaf"));
    assert_eq!(child.populate.filled, ["nested/leaf"]);
    let asker = ScriptedAsker::default();
    let scip = ScipIndex::new();
    let resumed = AutoInit::run(
        &AutoInput {
            root: &dir,
            scip: &scip,
            dry_run: true,
            component: None,
            only_new: false,
            max_rounds: 0,
        },
        &asker,
    )
    .unwrap();
    assert_eq!(resumed.populate.filled, ["."]);
    assert!(
        asker
            .asks
            .borrow()
            .iter()
            .any(|ask| ask.user.contains("nested/leaf does its work.")
                && ask.user.contains("nested/leaf keeps its state"))
    );
}

#[test]
fn fills_every_component_leaves_first_and_a_second_run_changes_nothing() {
    let large = large_spec();
    let dir = fixture(&[
        ("app/package.json", r#"{ "description": "The app" }"#),
        ("lib/a/package.json", "{}"),
        ("lib/b/package.json", "{}"),
        ("lib/c/.connor.jsonc", r#"{ "title": "C" }"#),
        ("lib/c/.connor.md", &large),
        ("lib/c/package.json", "{}"),
    ]);
    let asker = ScriptedAsker::default();
    let scip = ScipIndex::new();
    let outcome = AutoInit::run(
        &AutoInput {
            root: &dir,
            scip: &scip,
            dry_run: false,
            component: None,
            only_new: false,
            max_rounds: super::DEFAULT_ROUNDS,
        },
        &asker,
    )
    .unwrap();
    // Leaves first; the small siblings share one ask, the large one is asked alone.
    let asks: Vec<Vec<String>> = asker
        .asks
        .borrow()
        .iter()
        .map(ScriptedAsker::folders)
        .collect();
    assert_eq!(
        asks,
        [
            vec!["lib/a", "lib/b"],
            vec!["lib/c"],
            vec!["app"],
            vec!["."]
        ]
    );
    assert_eq!(
        outcome.populate.filled,
        ["lib/a", "lib/b", "lib/c", "app", "."]
    );
    assert_eq!(outcome.populate.statements, 5);
    assert!(
        outcome.populate.skipped.is_empty(),
        "{:?}",
        outcome.populate.skipped
    );
    for folder in ["lib/a", "lib/b", "lib/c", "app"] {
        let text = read(&dir, &format!("{folder}/.connor.md"));
        assert!(SectionHelpers::is_filled(&text), "{text}");
        assert!(
            text.contains(&format!(
                "unverified \"{folder} keeps its state\" reason \"proposed by model\""
            )),
            "{text}"
        );
    }
    // The placeholder purpose is replaced; a written one stays.
    assert!(read(&dir, "lib/a/.connor.md").contains("purpose \"Does lib/a\""));
    assert!(read(&dir, "app/.connor.md").contains("purpose \"The app\""));
    assert!(read(&dir, "lib/c/.connor.md").contains("purpose \"c\""));
    assert!(outcome.findings.is_empty(), "{:?}", outcome.findings);
    // Clean: exit 0, and nothing for the repair loop to do.
    assert!(!outcome.failed());
    assert_eq!(outcome.repair.rounds, 0);
    assert!(!outcome.draft.diff().contains("allow "));

    let before: Vec<String> = ["lib/a", "lib/c", "app"]
        .iter()
        .map(|f| read(&dir, &format!("{f}/.connor.md")))
        .collect();
    let (again, asks) = run(&dir, false, None);
    assert_eq!(asks, 0);
    assert!(
        again.draft.changed().is_empty(),
        "{:?}",
        again.draft.changed()
    );
    assert!(again.created.is_empty());
    let after: Vec<String> = ["lib/a", "lib/c", "app"]
        .iter()
        .map(|f| read(&dir, &format!("{f}/.connor.md")))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn a_dry_run_writes_nothing_and_prints_the_diff() {
    let spec = "# A\n\n```connor\ncomponent a\npurpose \"TODO: one line\"\n```\n";
    let dir = fixture(&[
        (".connor.jsonc", r#"{ "title": "R" }"#),
        (
            ".connor.md",
            "# R\n\n```connor\ncomponent .\npurpose \"r\"\n```\n",
        ),
        ("AGENTS.md", "# Agents\n"),
        ("a/.connor.jsonc", r#"{ "title": "A" }"#),
        ("a/.connor.md", spec),
        ("b/.connor.jsonc", r#"{ "title": "B" }"#),
        (
            "b/.connor.md",
            "# B\n\n```connor\ncomponent b\npurpose \"b\"\n```\n",
        ),
    ]);
    let (outcome, asks) = run(&dir, true, Some("a"));
    assert_eq!(asks, 1);
    assert_eq!(outcome.populate.filled, ["a"]);
    assert_eq!(read(&dir, "a/.connor.md"), spec);
    assert_eq!(outcome.draft.changed(), ["a/.connor.md"]);
    let diff = outcome.draft.diff();
    assert!(
        diff.starts_with("--- a/a/.connor.md\n+++ b/a/.connor.md\n"),
        "{diff}"
    );
    assert!(diff.contains("+## Overview"), "{diff}");
    assert!(diff.contains("+purpose \"Does a\""), "{diff}");
    assert!(outcome.findings.is_empty(), "{:?}", outcome.findings);
}

/// A contract that has every section but no purpose yet: the sections are replaced, the
/// owner's text stays once, and an answer without a purpose changes nothing.
#[test]
fn a_contract_without_a_purpose_gets_one_and_its_text_does_not_double() {
    struct NoPurpose;
    impl JsonAsker for NoPurpose {
        fn ask(&self, ask: &Ask) -> Result<Value, String> {
            let item = &ask.schema["properties"]["components"]["items"];
            assert!(
                item["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("purpose"))
            );
            let mut answer = ScriptedAsker::answer("a");
            answer.as_object_mut().unwrap().remove("purpose");
            Ok(json!({ "components": [answer] }))
        }
    }
    let dir = fixture(&[
        (".connor.jsonc", r#"{ "title": "R" }"#),
        ("a/.connor.jsonc", r#"{ "title": "A" }"#),
        (
            "a/.connor.md",
            "# A\n\n```connor\ncomponent a\npurpose \"TODO: one line\"\n```\n",
        ),
    ]);
    run(&dir, false, Some("a"));
    let filled = read(&dir, "a/.connor.md");
    let old = filled
        .replace("purpose \"Does a\"", "purpose \"TODO: one line\"")
        .replace("# A\n", "# A\n\nThe owner's words.\n");
    assert_ne!(old, filled);
    std::fs::write(dir.join("a/.connor.md"), &old).unwrap();

    let scip = ScipIndex::new();
    let input = AutoInput {
        root: &dir,
        scip: &scip,
        dry_run: false,
        component: Some("a"),
        only_new: false,
        max_rounds: 0,
    };
    let outcome = AutoInit::run(&input, &NoPurpose).unwrap();
    assert_eq!(outcome.populate.skipped, ["a: the model gave no purpose"]);
    assert_eq!(read(&dir, "a/.connor.md"), old);

    let (outcome, _) = run(&dir, false, Some("a"));
    assert_eq!(outcome.populate.filled, ["a"]);
    let text = read(&dir, "a/.connor.md");
    for once in [
        "The owner's words.",
        "## Overview",
        "a does its work.",
        "## Notes for agents",
    ] {
        assert_eq!(text.matches(once).count(), 1, "{once}\n{text}");
    }
    assert!(text.contains("purpose \"Does a\""), "{text}");
}

#[test]
fn an_unusable_answer_leaves_the_spec_as_it_is() {
    struct Empty;
    impl JsonAsker for Empty {
        fn ask(&self, ask: &Ask) -> Result<Value, String> {
            let folders = ScriptedAsker::folders(ask);
            Ok(json!({ "components": [
                { "component": folders[0], "overview": "", "invariants": [], "sideEffects": "", "notes": "" }
            ] }))
        }
    }
    let spec = "# A\n\n```connor\ncomponent a\npurpose \"a\"\n```\n";
    let dir = fixture(&[
        (".connor.jsonc", r#"{ "title": "R" }"#),
        ("a/.connor.jsonc", r#"{ "title": "A" }"#),
        ("a/.connor.md", spec),
    ]);
    let scip = ScipIndex::new();
    let outcome = AutoInit::run(
        &AutoInput {
            root: &dir,
            scip: &scip,
            dry_run: false,
            component: Some("a"),
            only_new: false,
            max_rounds: super::DEFAULT_ROUNDS,
        },
        &Empty,
    )
    .unwrap();
    assert!(outcome.populate.filled.is_empty());
    assert_eq!(
        outcome.populate.skipped,
        ["a: the model's text is not usable: the model gave no overview"]
    );
    assert_eq!(read(&dir, "a/.connor.md"), spec);
}
