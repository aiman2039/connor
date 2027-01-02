//! The window of a run at different sizes, and its line above the message.

use ratatui::text::Line;

use super::InitRunView;
use crate::tui::init_run::tests::run;
use crate::tui::init_run::{RunBrief, RunView};

fn text(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.to_string().trim_end().to_string())
        .collect()
}

#[test]
fn the_window_fits_each_screen() {
    let mut view = RunView::new("claude → opus → high".into(), run());
    for details in [false, true] {
        view.details = details;
        for width in [20, 40, 60, 80, 100, 118, 200] {
            for height in [6, 12, 24, 60] {
                let lines = InitRunView(&view).lines(width, height);
                assert_eq!(lines.len(), height, "{width}x{height}");
                for line in &lines[4..] {
                    assert!(line.width() <= width, "{width}x{height}: {line}");
                }
                if width >= 40 {
                    assert!(lines.iter().all(|l| l.width() <= width), "{lines:?}");
                }
            }
        }
    }
}

#[test]
fn the_window_says_how_far_the_run_is_and_what_each_component_does() {
    let view = RunView::new("claude → opus → high".into(), run());
    let wide = text(&InitRunView(&view).lines(118, 24));
    assert!(wide[0].starts_with(" Init   Running   12m 3"), "{wide:?}");
    assert!(wide[0].contains("min left") && wide[0].ends_with("claude → opus → high"));
    // c1 and c2 need one review less than the plan said.
    assert!(wide[1].ends_with("  25%  100 of ~398 requests"), "{wide:?}");
    assert!(wide[2].starts_with(" 2.0M tokens   ~$"), "{wide:?}");
    assert!(wide[2].ends_with("8 workers   8 requests/min   2 failed"));
    let list = wide[4..].join("\n");
    let places = [
        "Open points  1",
        "1 open point",
        "Working  1",
        "review 1/2",
        "Ready to apply  1",
        "+1 −1",
        "Waiting  44",
        "next: read",
    ]
    .map(|part| list.find(part));
    assert!(places.iter().all(Option::is_some), "{list}");
    assert!(places.is_sorted(), "{list}");
    assert!(
        list.contains("more") && list.contains("it retries 3 times"),
        "{list}"
    );

    let narrow = text(&InitRunView(&view).lines(60, 20));
    assert!(
        !narrow[2].contains("tokens") || narrow[2].contains("failed"),
        "{narrow:?}"
    );
    assert!(!narrow.join("\n").contains("it retries"), "{narrow:?}");
}

#[test]
fn the_hidden_run_is_one_line() {
    let brief = RunBrief::of(&run());
    let line = |width| InitRunView::brief(brief, width).to_string();
    let wide = line(100);
    assert!(
        wide.starts_with(" ◐ Init 100 of ~398 requests · about 38 min left  1 with open points"),
        "{wide}"
    );
    assert!(wide.ends_with("   /init shows it"), "{wide}");
    assert!(
        line(60).starts_with(" ◐ Init 100/398 · 38 min  1 !"),
        "{}",
        line(60)
    );
    let done = RunBrief::done((34, 3));
    let text = InitRunView::brief(done, 100).to_string();
    assert!(
        text.starts_with(" ● Init is done · 34 to apply  3 with open points"),
        "{text}"
    );
    for width in [40, 60, 80, 120] {
        for brief in [brief, done] {
            assert!(InitRunView::brief(brief, width).width() <= width);
        }
    }
}
