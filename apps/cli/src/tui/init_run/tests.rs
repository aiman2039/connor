//! The choice and the keys of the window.

use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use super::{Did, RunAct, RunView};
use crate::init_run::{self, RunProgress};

fn press(view: &mut RunView, code: KeyCode) -> Did {
    view.handle(&Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

/// `c1` needs the user, `c2` is ready, `c3` is in review, the others wait.
pub(in crate::tui) fn run() -> RunProgress {
    let mut run = RunProgress::sample(47, 400, Duration::from_secs(750));
    run.used(1_900_000, 100_000);
    run.reviews("c1", 98, Some(true));
    run.reviews("c1", 2, Some(false));
    for (folder, result) in [
        ("c1", vec!["HIGH src/a.rs: it retries 3 times".to_string()]),
        ("c2", Vec::new()),
    ] {
        run.see(&init_run::Event::Review {
            folder,
            of: 1,
            diff: "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n".into(),
            change: (None, "new\n".into()),
            fixed: false,
        });
        run.see(&init_run::Event::Reviewed {
            folder,
            result: &Ok(result),
        });
    }
    run.see(&init_run::Event::Held {
        folder: "c1",
        why: vec!["owner review needed: HIGH src/a.rs: it retries 3 times"],
    });
    run.reviews("c3", 1, None);
    run
}

#[test]
fn the_choice_stays_on_its_component() {
    let mut view = RunView::new(String::new(), run());
    assert_eq!(view.picked(), Some("c1"));
    press(&mut view, KeyCode::Down);
    assert_eq!(view.picked(), Some("c3"), "the next group");
    let mut later = run();
    later.see(&init_run::Event::Skipped {
        folder: "c3",
        why: None,
    });
    view.update("", later);
    assert_eq!(view.picked(), Some("c3"));
    for _ in 0..100 {
        press(&mut view, KeyCode::Up);
    }
    assert_eq!(view.picked(), Some("c1"));
}

#[test]
fn keys_change_the_run_and_open_the_details() {
    let mut view = RunView::new(String::new(), run());
    for (key, act) in [
        (' ', RunAct::Pause),
        ('+', RunAct::MoreWorkers),
        ('=', RunAct::MoreWorkers),
        ('-', RunAct::FewerWorkers),
        ('/', RunAct::Menu),
    ] {
        assert_eq!(press(&mut view, KeyCode::Char(key)), Did::Act(act));
    }
    let mut done = run();
    done.see(&init_run::Event::Waits(true));
    let mut waiting = RunView::new(String::new(), done);
    let space = press(&mut waiting, KeyCode::Char(' '));
    assert_eq!(space, Did::Act(RunAct::Finish), "nothing is left to pause");
    assert_eq!(press(&mut view, KeyCode::Char('x')), Did::Nothing);
    let menu = RunAct::Component("c1".into());
    assert_eq!(press(&mut view, KeyCode::Enter), Did::Act(menu));
    assert_eq!(press(&mut view, KeyCode::Right), Did::Moved);
    view.sized(4);
    assert_eq!(view.first_row(10), 0);
    for _ in 0..20 {
        press(&mut view, KeyCode::PageDown);
    }
    assert_eq!(view.first_row(10), 6, "the end, not past it");
    assert_eq!(
        press(&mut view, KeyCode::Esc),
        Did::Moved,
        "back to the list"
    );
    assert_eq!(
        press(&mut view, KeyCode::Esc),
        Did::Nothing,
        "the window closes"
    );
}
