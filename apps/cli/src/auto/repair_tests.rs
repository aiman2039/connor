//! The repair loop of `connor init --auto` with a scripted model: strict, no silencing.

use connor_backend::check::Code;
use connor_backend::scip::ScipIndex;
use connor_backend::scope::TestRepo;
use connor_backend::spec::SpecMarkdown;

use super::tests::{ScriptedAsker, fixture, read};
use super::{AutoInit, AutoInput, AutoOutcome, Draft};

const META: &str = r#"{ "title": "X" }"#;

fn run(dir: &TestRepo, asker: &ScriptedAsker, max_rounds: usize) -> AutoOutcome {
    let scip = ScipIndex::new();
    AutoInit::run(
        &AutoInput {
            root: dir,
            scip: &scip,
            dry_run: false,
            component: None,
            only_new: false,
            max_rounds,
        },
        asker,
    )
    .unwrap()
}

fn repair_asks(asker: &ScriptedAsker) -> usize {
    asker
        .asks
        .borrow()
        .iter()
        .filter(|a| ScriptedAsker::is_repair(a))
        .count()
}

/// No `allow`, no baseline, and every block line from before the run is still there.
fn assert_strict(dir: &TestRepo, outcome: &AutoOutcome) {
    let diff = outcome.draft.diff();
    assert!(
        !diff
            .lines()
            .any(|l| l.starts_with('+') && l.contains("allow ")),
        "{diff}"
    );
    assert!(!diff.contains("acyclic off"), "{diff}");
    assert!(!dir.join("connor-coverage.json").exists());
    assert!(!dir.join("connor-api.json").exists());
    let block = |text: Option<String>| -> Vec<String> {
        text.and_then(|t| SpecMarkdown::block(&t).ok())
            .map_or_default(|b| b.body.iter().map(|l| l.trim().to_string()).collect())
    };
    for path in outcome.draft.changed() {
        if Draft::spec_folder(path).is_none() {
            continue;
        }
        let after = block(outcome.draft.read(path));
        for line in block(outcome.draft.before(path)) {
            assert!(after.contains(&line), "{path} lost `{line}`:\n{after:?}");
        }
    }
}

/// The root asks every component for a `never` line (`require boundary`).
fn boundary() -> TestRepo {
    fixture(&[
        (".connor.jsonc", META),
        (
            ".connor.md",
            "# R\n\n```connor\ncomponent .\npurpose \"r\"\nrequire boundary\neffect net = crate:reqwest\nnever effect net\n```\n",
        ),
        ("AGENTS.md", "# Agents\n"),
        ("a/.connor.jsonc", META),
        (
            "a/.connor.md",
            "# A\n\n```connor\ncomponent a\npurpose \"a\"\n```\n",
        ),
        ("a/package.json", "{}"),
        ("b/.connor.jsonc", META),
        ("b/package.json", "{}"),
    ])
}

#[test]
fn a_coverage_gap_is_repaired_only_by_a_line_the_check_accepts() {
    let dir = boundary();
    let asker = ScriptedAsker {
        repairs: vec![
            (
                "a",
                vec!["allow C0034 boundary reason \"x\"", "never b"],
                vec!["purpose \"a\""],
            ),
            (
                "b",
                vec!["never nowhere", "unverified \"b is fine\" reason \"r\""],
                vec!["unverified \"b keeps its state\" reason \"proposed by model\""],
            ),
        ],
        ..ScriptedAsker::default()
    };
    let outcome = run(&dir, &asker, super::DEFAULT_ROUNDS);
    // Round 1 repairs `a`; round 2 repairs nothing, so the loop stops.
    assert_eq!(outcome.repair.rounds, 2);
    assert_eq!(repair_asks(&asker), 2);
    assert_eq!(outcome.repair.kept, ["a: never b"]);
    let dropped = outcome.repair.dropped.join("\n");
    for want in [
        "a: allow C0034 boundary reason \"x\": the run takes only",
        // A line from before the run is never removed.
        "a: remove `purpose \"a\"`: the run removes only lines it wrote",
        "b: never nowhere: `nowhere` is not another component",
        "b: unverified \"b is fine\" reason \"r\": the run takes only",
        "b: remove `unverified \"b keeps its state\" reason \"proposed by model\"`: it repairs no finding",
    ] {
        assert!(dropped.contains(want), "{want}\n{dropped}");
    }
    assert!(read(&dir, "a/.connor.md").contains("\nnever b\n"));
    let codes: Vec<(Code, Option<&str>)> = outcome
        .findings
        .iter()
        .map(|d| (d.code, d.component.as_deref()))
        .collect();
    assert_eq!(codes, [(Code::C0034, Some("b"))]);
    assert_eq!(outcome.repair.left.len(), 1);
    assert!(outcome.failed());
    assert_strict(&dir, &outcome);
}

#[test]
fn zero_rounds_asks_for_no_repair() {
    let dir = boundary();
    let asker = ScriptedAsker::default();
    let outcome = run(&dir, &asker, 0);
    assert_eq!(outcome.repair.rounds, 0);
    assert_eq!(repair_asks(&asker), 0);
    assert_eq!(outcome.repair.left.len(), 2);
    assert!(outcome.failed());
}

fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn a_cycle_is_listed_never_silenced() {
    if !rust_analyzer_available() {
        // Skipped: rust-analyzer is not installed.
        return;
    }
    let dir = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
        ),
        ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
        ("src/a/.connor.jsonc", META),
        (
            "src/a/.connor.md",
            "# A\n\n```connor\ncomponent src/a\nuses src/b\nnever src/c\n```\n",
        ),
        (
            "src/a/mod.rs",
            "pub const A: u8 = 1;\npub fn b() -> u8 {\n    crate::b::B\n}\n",
        ),
        ("src/b/.connor.jsonc", META),
        (
            "src/b/.connor.md",
            "# B\n\n```connor\ncomponent src/b\nuses src/a\n```\n",
        ),
        (
            "src/b/mod.rs",
            "pub const B: u8 = 2;\npub fn a() -> u8 {\n    crate::a::A\n}\n",
        ),
        ("src/c/.connor.jsonc", META),
        ("src/c/mod.rs", "pub const C: u8 = 3;\n"),
    ]);
    let asker = ScriptedAsker::default();
    let outcome = run(&dir, &asker, super::DEFAULT_ROUNDS);
    assert!(
        outcome.findings.iter().any(|d| d.code == Code::C0015),
        "{:?}",
        outcome.findings
    );
    assert!(outcome.failed());
    // The code breaks the rule: nothing for the model to repair.
    assert_eq!(repair_asks(&asker), 0);
    assert!(outcome.repair.left.is_empty());
    assert_strict(&dir, &outcome);
    assert!(read(&dir, "src/a/.connor.md").contains("\nnever src/c\n"));
}
