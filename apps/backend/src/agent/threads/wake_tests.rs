//! Tests of wake on child done (#780).

use super::*;
use crate::agent::AgentThread;
use crate::agent::thread::ParkedWait;
use crate::agent::threads::queue::MAX_WAKES;
use crate::llm::StopReason;

fn header(id: &str, origin: ThreadOrigin, orchestrate: bool) -> ThreadHeader {
    ThreadHeader {
        id: id.to_string(),
        goal: format!("goal {id}"),
        title: None,
        provider: "anthropic".to_string(),
        model: "m".to_string(),
        effort: None,
        created_ms: 1,
        origin,
        worktree: None,
        archived: false,
        orchestrate,
        wake_on_child_done: false,
        prompted_by_call: None,
    }
}

fn spawned(lead: &str) -> ThreadOrigin {
    ThreadOrigin::Spawned {
        parent: lead.to_string(),
        call: "s1".to_string(),
    }
}

/// A lead `lead`, its spawned children `k1` and `k2`, and a root thread `plain`.
fn store(root: &std::path::Path) -> ThreadStore {
    let store = ThreadStore::new(root);
    for h in [
        header("lead", ThreadOrigin::Root, true),
        header("k1", spawned("lead"), false),
        header("k2", spawned("lead"), false),
        header("plain", ThreadOrigin::Root, false),
    ] {
        let thread = AgentThread::new(h.id.clone(), ".".to_string(), h.goal.clone());
        store.create(&h, &thread).unwrap();
    }
    store
}

#[test]
fn only_a_lead_takes_the_switch_and_it_is_saved_on_the_thread() {
    let dir = crate::scope::TestRepo::new("wake-set");
    let store = store(&dir);
    assert!(matches!(
        LeadWake::set(&store, "plain", true),
        Err(StoreError::NotLead { .. })
    ));
    assert!(matches!(
        LeadWake::set(&store, "k1", true),
        Err(StoreError::NotLead { .. })
    ));
    assert!(
        !store.header("lead").unwrap().wake_on_child_done,
        "off by default"
    );
    assert!(
        LeadWake::set(&store, "lead", true)
            .unwrap()
            .wake_on_child_done
    );
    // Saved in the log: a new store (a restart) reads it.
    assert!(
        ThreadStore::new(&dir)
            .header("lead")
            .unwrap()
            .wake_on_child_done
    );
    LeadWake::set(&store, "lead", false).unwrap();
    assert!(!store.header("lead").unwrap().wake_on_child_done);
}

#[test]
fn children_that_end_add_notes_to_one_wake_item_only_when_the_switch_is_on() {
    let dir = crate::scope::TestRepo::new("wake-notes");
    let store = store(&dir);
    // Off: nothing is queued.
    assert_eq!(
        LeadWake::child_ended(&store, "k1", &ChildEnd::Done).unwrap(),
        None
    );
    assert!(ThreadQueue::open(&store).items("lead").unwrap().is_empty());
    // A thread that is not a spawned child never wakes anything.
    LeadWake::set(&store, "lead", true).unwrap();
    assert_eq!(
        LeadWake::child_ended(&store, "plain", &ChildEnd::Done).unwrap(),
        None
    );

    let lead = LeadWake::child_ended(&store, "k1", &ChildEnd::Done).unwrap();
    assert_eq!(lead.as_deref(), Some("lead"));
    let error = ChildEnd::Error("model call failed\nmore".to_string());
    LeadWake::child_ended(&store, "k2", &error).unwrap();
    LeadWake::child_ended(&store, "k1", &ChildEnd::Stopped).unwrap();
    let items = ThreadQueue::open(&store).items("lead").unwrap();
    assert_eq!(items.len(), 1, "one wake item: one lead run");
    assert_eq!(items[0].from, QueuedFrom::Wake);
    let lines: Vec<&str> = items[0].text.lines().collect();
    assert!(lines[0].starts_with("[wake on child done]"), "{lines:?}");
    assert_eq!(
        &lines[1..],
        [
            "- thread `k1` (goal k1): done",
            "- thread `k2` (goal k2): error: model call failed",
            "- thread `k1` (goal k1): stopped",
        ]
    );
}

#[test]
fn a_run_ends_a_child_when_it_is_done_failed_or_stopped_not_when_it_waits() {
    let done: Result<RunEnd, String> = Ok(RunEnd::Done(StopReason::EndTurn));
    assert_eq!(ChildEnd::of(&done), Some(ChildEnd::Done));
    let limit: Result<RunEnd, String> = Ok(RunEnd::StepLimit);
    assert_eq!(ChildEnd::of(&limit), Some(ChildEnd::StepLimit));
    let cancelled: Result<RunEnd, String> = Ok(RunEnd::Cancelled);
    assert_eq!(ChildEnd::of(&cancelled), Some(ChildEnd::Stopped));
    let failed: Result<RunEnd, String> = Err("boom".to_string());
    assert_eq!(
        ChildEnd::of(&failed),
        Some(ChildEnd::Error("boom".to_string()))
    );
    let blocked: Result<RunEnd, String> = Ok(RunEnd::Blocked("hook".to_string()));
    assert_eq!(ChildEnd::of(&blocked), None);
}

#[test]
fn a_wake_waits_for_the_user_after_an_interrupted_wait_or_a_kept_queue() {
    let dir = crate::scope::TestRepo::new("wake-ready");
    let store = store(&dir);
    LeadWake::set(&store, "lead", true).unwrap();
    assert!(!LeadWake::ready(&store, "lead").unwrap(), "no note yet");
    LeadWake::child_ended(&store, "k1", &ChildEnd::Done).unwrap();
    assert!(LeadWake::ready(&store, "lead").unwrap());

    // The switch is off again.
    LeadWake::set(&store, "lead", false).unwrap();
    assert!(!LeadWake::ready(&store, "lead").unwrap());
    LeadWake::set(&store, "lead", true).unwrap();

    // A restart stopped the lead inside `wait_threads`: Resume is the user's.
    let (_, mut thread, saved) = store.load("lead").unwrap();
    thread.parked_wait = Some(ParkedWait {
        call_id: "w1".to_string(),
        ids: vec!["k1".to_string()],
        all: true,
        started_ms: 1,
        deadline_ms: 2,
        timeout_secs: 1,
    });
    store.save(&mut thread, saved).unwrap();
    assert!(!LeadWake::ready(&store, "lead").unwrap());
    let (_, mut thread, saved) = store.load("lead").unwrap();
    thread.parked_wait = None;
    store.save(&mut thread, saved).unwrap();
    assert!(LeadWake::ready(&store, "lead").unwrap());

    // A message the user kept waits before the note.
    let queue = ThreadQueue::open(&store);
    let wake = queue.take_first("lead").unwrap().unwrap();
    queue
        .push(
            "lead",
            crate::agent::NewQueued::new("mine", QueuedFrom::User),
        )
        .unwrap();
    queue
        .push(
            "lead",
            crate::agent::NewQueued::new(wake.text, QueuedFrom::Wake),
        )
        .unwrap();
    drop(queue);
    assert!(!LeadWake::ready(&store, "lead").unwrap());
}

#[test]
fn ten_wakes_in_a_row_wait_for_the_user_also_after_a_restart() {
    let dir = crate::scope::TestRepo::new("wake-limit");
    let store = store(&dir);
    LeadWake::set(&store, "lead", true).unwrap();
    let wake = || {
        LeadWake::child_ended(&store, "k1", &ChildEnd::Done).unwrap();
        if !LeadWake::ready(&store, "lead").unwrap() {
            return false;
        }
        let (_, mut thread, saved) = store.load("lead").unwrap();
        ThreadQueue::open(&store)
            .start_first(&mut thread)
            .unwrap()
            .unwrap();
        store.save(&mut thread, saved).unwrap();
        true
    };
    for n in 0..MAX_WAKES {
        assert!(wake(), "wake {n}");
    }
    assert!(!wake());
    // The count is in the file, and the note is still there.
    let file = std::fs::read_to_string(store.queue_path("lead").unwrap()).unwrap();
    assert!(file.contains("\"wakes\": 10"), "{file}");
    assert!(ThreadQueue::open(&store).wakes_spent("lead").unwrap());
    assert_eq!(ThreadQueue::open(&store).items("lead").unwrap().len(), 1);

    // The user acts: the kept note may start a run.
    ThreadQueue::open(&store).user_acted("lead").unwrap();
    assert!(wake());
}
