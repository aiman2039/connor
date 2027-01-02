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
        remaining: std::sync::Arc::new(100.into()),
        tokens: usize::MAX.into(),
        rounds: 1,
        workers: Workers::new(2).into(),
        dry_run: false,
        legacy: false,
        strict: false,
        only: None,
        trouble: Trouble::default(),
        watch: None,
        steer: Default::default(),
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
    run.remaining = std::sync::Arc::default();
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
    assert_eq!(now.group("c"), Group::OpenPoints);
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

/// A run of reviews with a user, who does `act` before it starts.
fn with_user(
    dir: &TestRepo,
    contracts: &Contracts,
    model: &(dyn JsonAsker + Sync),
    act: impl FnOnce(&crate::init_run::RunControl),
) -> (Draft, super::Verified, crate::init_run::RunProgress) {
    use crate::init_run::tests::control;
    use crate::init_run::{Event, RunProgress, Shared};

    let progress = Shared::new(RunProgress::sample(0, 1, std::time::Duration::ZERO));
    let workers = std::sync::Arc::new(Workers::changeable(2));
    let hold = control(progress.clone(), workers.clone(), dir);
    let watch = |event: Event<'_>| progress.lock().see(&event);
    let run = Analysis {
        watch: Some(&watch),
        steer: hold.steer.clone(),
        workers,
        ..analysis(dir, contracts, model)
    };
    let mut draft = Draft::new(dir, true);
    act(&hold);
    let verified = run.verify_saved(&mut draft, &BTreeSet::new()).unwrap();
    run.steer.settle(&mut draft);
    let now = progress.lock().clone();
    (draft, verified, now)
}

#[test]
fn a_run_ends_with_open_points_and_a_note_solves_them() {
    use crate::init_run::Group;
    let dir = TestRepo::new("analysis-note");
    spec(&dir, "a");
    let contracts = contracts(&[("a", &["a.rs:1-1\none"])]);
    // The model corrects the text only with the words of the owner.
    let model = Script::new(|ask| {
        let noted = ask.user.contains("say once");
        Ok(if ask.schema["properties"].get("edits").is_some() {
            json!({"edits": if noted {
                json!([{"old":"Retries twice.","new":"Retries once."}])
            } else {
                json!([])
            }})
        } else if ask.user.contains("Retries twice.") {
            json!({"issues":["HIGH a.rs: wrong"]})
        } else {
            json!({"issues":[]})
        })
    });
    let (_, verified, run) = with_user(&dir, &contracts, &model, |_| {});
    assert_eq!(verified.open, BTreeSet::from(["a".to_string()]));
    assert_eq!(run.group("a"), Group::OpenPoints);

    let (draft, verified, run) = with_user(&dir, &contracts, &model, |hold| {
        hold.note("a", "say once");
    });
    assert!(
        draft
            .read("a/.connor.md")
            .unwrap()
            .contains("Retries once.")
    );
    assert!(verified.drift.is_empty() && verified.held.is_empty() && verified.open.is_empty());
    assert_eq!(verified.corrected, ["a"]);
    assert_eq!(run.group("a"), Group::Ready);
}

#[test]
fn a_skipped_contract_stays_as_it_was() {
    use crate::init_run::Group;
    let dir = TestRepo::new("analysis-skip");
    spec(&dir, "a");
    spec(&dir, "b");
    let contracts = contracts(&[("a", &["a.rs:1-1\none"]), ("b", &["b.rs:1-1\ntwo"])]);
    let model = Script::new(|_| Ok(json!({"issues":[]})));
    let (draft, verified, run) = with_user(&dir, &contracts, &model, |hold| hold.skip("a"));
    assert!(draft.changed().is_empty());
    assert!(verified.held.contains("a") && !verified.held.contains("b"));
    assert!(verified.drift[0].contains("You skipped it"));
    assert_eq!(run.group("b"), Group::Ready);
}

/// What a review of [`SPEC`] and its corrections end with. `review` gets the prompt.
fn corrected(
    name: &str,
    rounds: usize,
    fix: Value,
    review: impl Fn(&str) -> Value + Sync,
) -> (String, super::Verified, usize) {
    let dir = TestRepo::new(name);
    spec(&dir, "a");
    let contracts = contracts(&[("a", &["a.rs:1-1\none"])]);
    let model = Script::new(|ask| {
        Ok(if ask.schema["properties"].get("edits").is_some() {
            fix.clone()
        } else {
            json!({"issues": review(&ask.user)})
        })
    });
    let run = Analysis {
        rounds,
        ..analysis(&dir, &contracts, &model)
    };
    let mut draft = Draft::new(&dir, true);
    let done = run.verify_saved(&mut draft, &BTreeSet::new()).unwrap();
    (draft.read("a/.connor.md").unwrap(), done, model.count())
}

#[test]
fn small_and_wrong_issues_do_not_hold_a_contract() {
    let none = json!({"edits":[],"wrong":[]});
    let (_, done, asked) = corrected("analysis-low", 1, none, |_| json!(["LOW a.rs: small"]));
    assert!(done.held.is_empty() && asked == 1, "{done:?}");

    let wrong = json!({"edits":[],"wrong":[1]});
    let (text, done, asked) = corrected("analysis-wrong", 1, wrong, |_| json!(["HIGH a.rs: no"]));
    assert!(done.held.is_empty() && done.drift.is_empty(), "{done:?}");
    assert_eq!((text.as_str(), asked), (SPEC, 2));
}

#[test]
fn a_better_correction_stays_with_its_open_points_and_the_corrections_end() {
    let fix = json!({"edits":[{"old":"Retries","new":"Retries often,"}],"wrong":[]});
    let (text, done, asked) = corrected("analysis-better", 9, fix, |user| {
        if user.contains("often") {
            json!(["MEDIUM a.rs: how often"])
        } else {
            json!(["HIGH a.rs: wrong", "MEDIUM a.rs: more"])
        }
    });
    assert!(text.contains("Retries often, twice."), "{text}");
    assert_eq!(done.open, BTreeSet::from(["a".to_string()]));
    assert!(
        done.drift.iter().all(|line| !line.contains("HIGH")),
        "{done:?}"
    );
    // The review, then two corrections with a review each.
    assert_eq!(asked, 5);
}

#[test]
fn an_applied_contract_is_on_disk_and_only_later_changes_are_left() {
    use crate::init_run::{Group, RunProgress, Shared, tests::control};
    let dir = TestRepo::new("analysis-apply");
    let progress = Shared::new(RunProgress::sample(1, 1, std::time::Duration::ZERO));
    let hold = control(progress.clone(), Workers::new(1).into(), &dir);
    std::fs::create_dir_all(dir.join("c0")).unwrap();
    assert!(hold.apply("c0").is_err(), "it is not ready");
    progress.lock().ready("c0");
    let path = dir.join("c0/.connor.md");
    std::fs::write(&path, "owner edit").unwrap();
    assert!(hold.apply("c0").is_err(), "the file changed since");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "owner edit");
    std::fs::remove_file(&path).unwrap();
    hold.apply("c0").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
    assert_eq!(hold.poll().group("c0"), Group::Applied);

    let mut draft = Draft::new(&dir, true);
    draft.record("c0/.connor.md", None, "new\n");
    hold.steer.settle(&mut draft);
    assert!(draft.changed().is_empty());
    draft.record("c0/.connor.md", None, "new\nevidence\n");
    hold.steer.settle(&mut draft);
    draft.apply_preview().unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\nevidence\n");
}

#[test]
fn what_the_user_wants_first_goes_first() {
    let dir = TestRepo::new("analysis-first");
    let parts: Vec<(&str, &[&str])> = vec![
        ("a", &["a.rs:1-1\none"]),
        ("b", &["b.rs:1-1\ntwo"]),
        ("c", &["c.rs:1-1\nthree"]),
    ];
    for (folder, _) in &parts {
        spec(&dir, folder);
    }
    let contracts = contracts(&parts);
    let model = Script::new(|_| Ok(json!({"issues":[]})));
    let steer = crate::init_steer::Steer::of_user(Default::default());
    steer.first("c");
    let run = Analysis {
        steer: steer.into(),
        workers: Workers::new(1).into(),
        ..analysis(&dir, &contracts, &model)
    };
    run.verify_saved(&mut Draft::new(&dir, true), &BTreeSet::new())
        .unwrap();
    let asked = model.asked.lock().unwrap();
    assert!(asked[0].starts_with("Final contract c/"), "{asked:?}");
    assert!(asked[1].starts_with("Final contract a/"), "{asked:?}");
}
