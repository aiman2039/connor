//! Range analysis and contract reviews with a scripted model.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use connor_backend::scope::TestRepo;
use serde_json::{Value, json};

use super::{Analysis, Trouble, Workers};
use crate::auto::{Ask, Draft, JsonAsker};
use crate::contracts::{Contracts, Evidence};

/// Answers each request with a function and keeps the requests.
struct Script<F> {
    answer: F,
    asked: Mutex<Vec<String>>,
}

impl<F: Fn(&Ask) -> Result<Value, String>> Script<F> {
    fn new(answer: F) -> Self {
        Self {
            answer,
            asked: Mutex::default(),
        }
    }

    fn count(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl<F: Fn(&Ask) -> Result<Value, String>> JsonAsker for Script<F> {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        self.asked.lock().unwrap().push(ask.user.clone());
        (self.answer)(ask)
    }
}

fn contracts(parts: &[(&str, &[&str])]) -> Contracts {
    let parts: BTreeMap<String, Evidence> = parts
        .iter()
        .map(|(folder, chunks)| {
            let part = Evidence {
                chunks: chunks.iter().map(ToString::to_string).collect(),
                body: format!("Files: {}\n", chunks.len()),
            };
            ((*folder).to_string(), part)
        })
        .collect();
    Contracts::of_parts(parts)
}

fn analysis<'a>(
    dir: &'a TestRepo,
    contracts: &'a Contracts,
    source: &'a (dyn JsonAsker + Sync),
) -> Analysis<'a> {
    Analysis {
        source,
        contracts,
        root: dir,
        remaining: 100.into(),
        tokens: usize::MAX.into(),
        rounds: 1,
        workers: Workers::new(2).into(),
        dry_run: false,
        legacy: false,
        strict: false,
        only: None,
        trouble: Trouble::default(),
        watch: None,
    }
}

fn note(range: &str) -> Value {
    json!({"range": range, "facts": format!("facts of {range}"), "uncertainty": "none"})
}

const SPEC: &str = "# A\n\nRetries twice.\n\n```connor\ncomponent a\n```\n";

fn spec(dir: &TestRepo, folder: &str) {
    std::fs::create_dir_all(dir.join(folder)).unwrap();
    std::fs::write(dir.join(Draft::spec_path(folder)), SPEC).unwrap();
}

#[test]
fn workers_bound_nested_requests_and_run_them_together() {
    let workers = Workers::new(3);
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let request = |_: &usize| {
        workers.run(|| {
            let count = now.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(count, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            now.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(())
    };
    let items: Vec<usize> = (0..4).collect();
    Analysis::parallel(3, &items, |_| Analysis::parallel(3, &items, request)).unwrap();
    assert_eq!(most.into_inner(), 3);
}

#[test]
fn a_bad_range_is_asked_alone_and_then_marked_as_a_gap() {
    let dir = TestRepo::new("analysis-gap");
    let contracts = contracts(&[("a", &["a.rs:1-1\none", "b.rs:1-1\ntwo", "c.rs:1-1\nthree"])]);
    let model = Script::new(|ask| {
        Ok(if ask.user.contains("--- SOURCE RANGE ---") {
            json!({"ranges": [note("c.rs:1-1"), note("a.rs:1-1"), note("wrong")]})
        } else {
            json!({"range": "b.rs:1-1", "facts": "", "uncertainty": ""})
        })
    });
    let run = analysis(&dir, &contracts, &model);
    let text = run.evidence("a").unwrap();
    assert!(text.contains("facts of a.rs:1-1") && text.contains("facts of c.rs:1-1"));
    assert!(text.contains("Not analyzed."));
    assert_eq!(
        run.gaps(),
        ["b.rs:1-1: missing or invalid analysis; retry: invalid analysis: no `facts`"]
    );
    assert_eq!(model.count(), 3);

    // The next run asks only for the gap.
    let next = Script::new(|_| Ok(note("b.rs:1-1")));
    let run = analysis(&dir, &contracts, &next);
    assert!(!run.evidence("a").unwrap().contains("Not analyzed."));
    assert_eq!((next.count(), run.gaps().len()), (1, 0));
}

#[test]
fn a_used_up_budget_stops_every_later_request() {
    let dir = TestRepo::new("analysis-stop");
    let contracts = contracts(&[("a", &["a.rs:1-1\none"])]);
    let model = Script::new(|_| Ok(note("a.rs:1-1")));
    let mut run = analysis(&dir, &contracts, &model);
    run.remaining = 0.into();
    assert!(run.evidence("a").is_err());
    assert!(run.stopped().unwrap().contains("--max-calls"));
    assert_eq!(model.count(), 0);
}

#[test]
fn rejected_prose_is_corrected_and_only_changes_are_reviewed_again() {
    let dir = TestRepo::new("analysis-correct");
    spec(&dir, "a");
    let parts = contracts(&[("a", &["a/x.rs:1-1\nretry(1)"])]);
    let model = Script::new(|ask| {
        Ok(if ask.schema["properties"].get("edits").is_some() {
            json!({"edits": [{"old": "Retries twice.", "new": "Retries once."}]})
        } else if ask.user.contains("Retries twice.") {
            json!({"issues": ["HIGH a/x.rs: it retries once"]})
        } else {
            json!({"issues": []})
        })
    });
    let mut draft = Draft::new(&dir, true);
    let done = analysis(&dir, &parts, &model)
        .verify_saved(&mut draft, &BTreeSet::new())
        .unwrap();
    assert_eq!(done.corrected, ["a"]);
    assert!(done.drift.is_empty() && done.held.is_empty());
    assert_eq!(model.count(), 3);
    assert_eq!(
        draft.read("a/.connor.md").unwrap(),
        SPEC.replace("twice", "once")
    );

    // An edit above the range moves its lines only: nothing is asked.
    let moved = contracts(&[("a", &["a/x.rs:9-9\nretry(1)"])]);
    let again = analysis(&dir, &moved, &model)
        .verify_saved(&mut draft, &BTreeSet::new())
        .unwrap();
    assert!(again.drift.is_empty());
    assert_eq!(model.count(), 3);
}

#[test]
fn a_correction_that_a_passed_range_contradicts_is_not_kept() {
    let dir = TestRepo::new("analysis-correct-all");
    spec(&dir, "a");
    // Nine ranges are two review requests; only the first one rejects the old text.
    let chunks: Vec<String> = (1..=9).map(|i| format!("a/{i}.rs:1-1\ncode{i}")).collect();
    let chunks: Vec<&str> = chunks.iter().map(String::as_str).collect();
    let parts = contracts(&[("a", &chunks)]);
    let model = Script::new(|ask| {
        Ok(if ask.schema["properties"].get("edits").is_some() {
            json!({"edits": [{"old": "Retries twice.", "new": "Retries once."}]})
        } else if ask.user.contains("Retries twice.") == ask.user.contains("code1") {
            json!({"issues": ["HIGH wrong"]})
        } else {
            json!({"issues": []})
        })
    });
    let mut draft = Draft::new(&dir, true);
    let done = analysis(&dir, &parts, &model)
        .verify_saved(&mut draft, &BTreeSet::new())
        .unwrap();
    assert!(done.corrected.is_empty() && draft.changed().is_empty());
    assert_eq!(done.held, BTreeSet::from(["a".to_string()]));
    // Two reviews, the correction, and both reviews again.
    assert_eq!(model.count(), 5);
}

#[test]
fn an_uncorrected_contract_is_drift_and_the_others_still_pass() {
    let dir = TestRepo::new("analysis-drift");
    for folder in ["a", "b"] {
        spec(&dir, folder);
    }
    let parts = contracts(&[("a", &["a/x.rs:1-1\none"]), ("b", &["b/x.rs:1-1\ntwo"])]);
    let model = Script::new(|ask| {
        Ok(if ask.schema["properties"].get("edits").is_some() {
            json!({"edits": []})
        } else if ask.user.contains("a/x.rs") {
            json!({"issues": ["LOW small", "HIGH wrong"]})
        } else {
            json!({"issues": []})
        })
    });
    let mut draft = Draft::new(&dir, true);
    let done = analysis(&dir, &parts, &model)
        .verify_saved(&mut draft, &BTreeSet::new())
        .unwrap();
    assert!(done.drift[0].contains("HIGH wrong"), "{:?}", done.drift);
    assert_eq!(done.held, BTreeSet::from(["a".to_string()]));
    assert!(draft.changed().is_empty());

    let mut strict = analysis(&dir, &parts, &model);
    strict.strict = true;
    assert!(
        strict
            .verify_saved(&mut draft, &BTreeSet::new())
            .unwrap_err()
            .contains("owner review needed")
    );
}

#[test]
fn one_component_of_a_preview_can_be_applied_alone() {
    let dir = TestRepo::new("analysis-apply");
    for folder in ["a", "b"] {
        spec(&dir, folder);
    }
    let mut draft = Draft::new(&dir, true);
    draft.write("a/.connor.md", "new a").unwrap();
    draft.write("b/.connor.md", "new b").unwrap();
    // A failed write keeps the change.
    std::fs::write(dir.join("a/.connor.md"), "owner edit").unwrap();
    assert!(draft.apply_one("a").is_err());
    assert_eq!(draft.changed(), ["a/.connor.md", "b/.connor.md"]);
    std::fs::write(dir.join("a/.connor.md"), SPEC).unwrap();
    draft.apply_one("a").unwrap();
    let read = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap();
    assert_eq!(read("a/.connor.md"), "new a");
    assert_eq!(read("b/.connor.md"), SPEC);
    assert_eq!(draft.changed(), ["b/.connor.md"]);
    assert!(draft.apply_one("a").is_err());
}

#[test]
fn a_run_tells_how_each_component_ends() {
    use crate::init_run::{Group, RunProgress, Shared};
    use std::collections::HashMap;

    let dir = TestRepo::new("analysis-events");
    for folder in ["a", "b", "c"] {
        spec(&dir, folder);
    }
    let contracts = contracts(&[
        ("a", &["a.rs:1-1\none"]),
        ("b", &["b.rs:1-1\ntwo"]),
        ("c", &["c.rs:1-1\nthree"]),
    ]);
    // a: passes; b: a correction passes; c: a correction that changes nothing.
    let model = Script::new(|ask| {
        let wrong = ask.user.contains("Retries twice.");
        Ok(if ask.schema["properties"].get("edits").is_some() {
            if ask.user.starts_with("Final contract b/") {
                json!({"edits":[{"old":"Retries twice.","new":"Retries once."}]})
            } else {
                json!({"edits":[]})
            }
        } else if wrong && !ask.user.starts_with("Final contract a/") {
            json!({"issues":["HIGH x.rs: it retries once"]})
        } else {
            json!({"issues":[]})
        })
    });
    let progress = Shared::new(RunProgress::sample(0, 3, std::time::Duration::ZERO));
    struct Counted<'a>(&'a Shared, &'a (dyn JsonAsker + Sync));
    impl JsonAsker for Counted<'_> {
        fn ask(&self, ask: &Ask) -> Result<Value, String> {
            self.0.request(ask, &HashMap::new(), || {
                self.1.ask(ask).map(|v| (v, Default::default()))
            })
        }
    }
    let source = Counted(&progress, &model);
    let watch = |event: crate::init_run::Event<'_>| progress.lock().see(&event);
    let run = Analysis {
        watch: Some(&watch),
        ..analysis(&dir, &contracts, &source)
    };
    let mut draft = Draft::new(&dir, true);
    run.verify_saved(&mut draft, &BTreeSet::new()).unwrap();
    let now = progress.lock().clone();
    assert_eq!(now.group("a"), Group::Ready);
    assert_eq!(now.group("b"), Group::Ready);
    assert_eq!(now.row("b").unwrap().changed(), (1, 1));
    assert_eq!(now.group("c"), Group::NeedsYou);
    assert!(
        now.row("c")
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("owner decision")),
        "{now:?}"
    );
    assert_eq!((now.open(), now.failed), (0, 0));
}
