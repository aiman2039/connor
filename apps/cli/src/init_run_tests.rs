//! The progress of a run from its requests and events.

use serde_json::json;

use std::path::Path;

use super::*;
use crate::analysis::Asks;

impl RunProgress {
    /// A run that started `ago`, of components `c0`, `c1`, … with two reviews each.
    pub(crate) fn sample(components: usize, estimate: usize, ago: Duration) -> Self {
        let asks = Asks {
            read: 1,
            write: 1,
            review: 2,
        };
        let plan = Plan {
            requests: estimate,
            asks: (0..components).map(|n| (format!("c{n}"), asks)).collect(),
            ..Plan::default()
        };
        let mut progress = Self::new(&plan, 8, None, ("anthropic", "claude-opus-5-6"));
        progress.started = Instant::now().checked_sub(ago).unwrap();
        progress
    }

    /// `count` requests for the review of `folder`, which end so; `None`: open.
    pub(crate) fn reviews(&mut self, folder: &str, count: usize, answered: Option<bool>) {
        let ask = ask(
            &format!("Final contract {folder}/.connor.md:\nx\n"),
            "issues",
        );
        for _ in 0..count {
            let (id, _) = self.begin(&ask, &HashMap::new());
            match answered {
                Some(true) => self.end(id, Ok(Usage::default())),
                Some(false) => self.end(id, Err("no answer")),
                None => {}
            }
        }
    }

    /// `folder` is ready, with a contract that is not on disk yet.
    pub(crate) fn ready(&mut self, folder: &str) {
        self.see(&Event::Review {
            folder,
            of: 1,
            diff: "+new\n".into(),
            change: (None, "new\n".into()),
            fixed: false,
        });
        let result = Ok(Vec::new());
        self.see(&Event::Reviewed {
            folder,
            result: &result,
        });
    }

    pub(crate) fn used(&mut self, input_tokens: u64, output_tokens: u64) {
        self.usage = Usage {
            input_tokens,
            output_tokens,
            ..Usage::default()
        };
    }
}

pub(crate) fn control(progress: Shared, workers: Arc<Workers>, root: &Path) -> RunControl {
    RunControl {
        root: root.to_path_buf(),
        progress,
        workers,
        steer: Arc::new(Steer::of_user(HashMap::new())),
        remaining: Arc::new(usize::MAX.into()),
    }
}

fn ask(user: &str, field: &str) -> Ask {
    Ask {
        system: String::new(),
        user: user.into(),
        schema: json!({ "properties": { field: {} } }),
    }
}

fn marks(run: &RunProgress, folder: &str) -> [Mark; 4] {
    Phase::ALL.map(|phase| run.mark(folder, phase))
}

#[test]
fn each_request_moves_the_step_of_its_component() {
    use Mark::{Done, Now, Open};
    let mut run = RunProgress::sample(2, 8, Duration::from_secs(100));
    let ranges = HashMap::from([("c0/lib.rs:1-20".to_string(), "c0".to_string())]);
    assert_eq!(run.group("c0"), Group::Waiting);
    let (id, name) = run.begin(&ask("c0/lib.rs:1-20\nfn a() {}", "ranges"), &ranges);
    assert_eq!(name, "read · c0");
    assert_eq!(marks(&run, "c0"), [Now, Open, Open, Open]);
    assert_eq!(run.group("c0"), Group::Working);
    assert_eq!(
        marks(&run, "c1"),
        [Open; 4],
        "only the component of the range"
    );
    run.end(id, Ok(Usage::default()));
    assert_eq!(run.next("c0"), Some(Phase::Write));

    // One request can write more than one contract.
    let write = ask("### Component `c0`\n### Component `c1`\n", "components");
    let (id, _) = run.begin(&write, &ranges);
    run.end(id, Ok(Usage::default()));
    for folder in ["c0", "c1"] {
        assert_eq!(marks(&run, folder), [Done, Done, Open, Open], "{folder}");
    }
    run.reviews("c1", 1, Some(false));
    assert_eq!((run.answered, run.failed, run.sent()), (2, 1, 3));
    assert_eq!(run.row("c1").unwrap().error.as_deref(), Some("no answer"));
}

#[test]
fn a_rejected_contract_is_ready_after_its_correction_passes_or_has_open_points() {
    use Mark::{Done, Failed, NotNeeded};
    let mut run = RunProgress::sample(3, 12, Duration::from_secs(100));
    let review = |run: &mut RunProgress, folder, of, fixed| {
        let diff = "--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n-old\n+new\n+more\n".to_string();
        run.see(&Event::Review {
            folder,
            of,
            diff,
            change: (None, String::new()),
            fixed,
        });
    };
    let said = |run: &mut RunProgress, folder, issues: &[&str]| {
        let result = Ok(issues.iter().map(ToString::to_string).collect());
        run.see(&Event::Reviewed {
            folder,
            result: &result,
        });
    };
    review(&mut run, "c0", 2, false);
    said(&mut run, "c0", &[]);
    assert_eq!(
        run.group("c0"),
        Group::Waiting,
        "one of two requests passed"
    );
    said(&mut run, "c0", &[]);
    assert_eq!(run.group("c0"), Group::Ready);
    assert_eq!(marks(&run, "c0"), [Done, Done, Done, NotNeeded]);
    assert_eq!(run.row("c0").unwrap().changed(), (2, 1));

    for folder in ["c1", "c2"] {
        review(&mut run, folder, 1, false);
        said(&mut run, folder, &["HIGH a.rs: wrong"]);
        assert_eq!(run.group(folder), Group::Waiting, "a correction comes next");
        assert_eq!(run.next(folder), Some(Phase::Fix));
        review(&mut run, folder, 1, true);
    }
    // c0 as planned; c1 and c2: one review less, then a correction and its review.
    assert_eq!(run.estimate, 12 - 2 + 4);
    said(&mut run, "c1", &[]);
    assert_eq!(run.group("c1"), Group::Ready);
    said(&mut run, "c2", &["HIGH a.rs: still wrong"]);
    run.see(&Event::Held {
        folder: "c2",
        why: vec!["owner review needed: HIGH a.rs: wrong"],
    });
    assert_eq!(run.group("c2"), Group::OpenPoints);
    assert_eq!(run.row("c2").unwrap().issues, ["HIGH a.rs: wrong"]);
    assert_eq!(marks(&run, "c2"), [Done, Done, Failed, Done]);

    // A parent that the plan did not have shows only when it gets a request.
    review(&mut run, "parent", 0, false);
    assert!(run.row("parent").is_none());
    review(&mut run, "parent", 1, false);
    assert_eq!(run.group("parent"), Group::Waiting);
    run.see(&Event::Held {
        folder: "parent",
        why: vec!["not reviewed: budget exhausted"],
    });
    assert_eq!(run.group("parent"), Group::Skipped);
}

#[test]
fn the_time_left_needs_some_answers_and_ends_with_the_estimate() {
    let mut run = RunProgress::sample(1, 40, Duration::from_secs(100));
    run.reviews("c0", 7, Some(true));
    assert_eq!(run.left(Instant::now()), None);
    run.reviews("c0", 3, Some(true));
    let left = run.left(Instant::now()).unwrap().as_secs();
    assert!((300..310).contains(&left), "{left}");
    run.reviews("c0", 30, Some(true));
    assert_eq!(run.left(Instant::now()), None);
}

#[test]
fn a_pause_does_not_count_as_time() {
    let mut run = RunProgress::sample(1, 40, Duration::from_secs(100));
    let now = Instant::now();
    run.pause(now);
    let later = now + Duration::from_secs(500);
    assert!(run.paused() && run.elapsed(later).as_secs() <= 101);
    run.pause(later);
    let end = later + Duration::from_secs(10);
    assert!(!run.paused());
    assert!((109..=111).contains(&run.elapsed(end).as_secs()));
}

#[test]
fn a_paused_run_goes_on_when_nobody_holds_it() {
    let workers = Arc::new(Workers::changeable(1));
    let progress = Shared::new(RunProgress::sample(1, 4, Duration::ZERO));
    let hold = control(progress, workers.clone(), Path::new("/"));
    hold.add_workers(100);
    assert_eq!(hold.poll().workers, MAX_WORKERS);
    hold.add_workers(-100);
    assert_eq!(hold.poll().workers, 1);
    hold.toggle_pause();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || workers.run(|| tx.send(())));
    let wait = Duration::from_millis(50);
    assert!(rx.recv_timeout(wait).is_err(), "a paused run sends nothing");
    drop(hold);
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[test]
fn a_call_limit_counts_what_is_sent_and_a_cost_limit_pauses_once() {
    let progress = Shared::new(RunProgress::sample(1, 4, Duration::ZERO));
    let hold = control(
        progress.clone(),
        Arc::new(Workers::changeable(1)),
        Path::new("/"),
    );
    let left = || hold.remaining.load(Ordering::SeqCst);
    hold.remaining.fetch_sub(10, Ordering::SeqCst);
    hold.limit_calls(Some(15));
    assert_eq!(left(), 5);
    hold.limit_calls(Some(3));
    assert_eq!(left(), 0, "more are sent than the limit allows");

    hold.limit_cost(Some(1_000_000));
    assert!(!hold.poll().paused());
    progress.lock().used(10_000_000, 0);
    assert!(hold.poll().paused());
    hold.toggle_pause();
    assert!(!hold.poll().paused(), "the user goes on past the limit");

    // The cost of the old model stays when the next one has no price.
    let before = progress.lock().cost();
    progress
        .lock()
        .use_model("cli:claude".into(), "opus".into());
    assert_eq!(progress.lock().cost(), before);
}
