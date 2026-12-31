//! The rule pass of `connor init --auto` with a scripted model: a proposed line stays only
//! when `connor check` passes with it.

use connor_backend::scip::ScipIndex;
use connor_backend::scope::TestRepo;
use connor_backend::spec::SpecParser;

use super::tests::{ScriptedAsker, fixture, read};
use super::{AutoInit, AutoInput, AutoOutcome};

const META: &str = r#"{ "title": "X" }"#;

fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// One crate with four module components; `src/a` reads a constant from `src/b`, which
/// reads one from `src/c`.
fn modules() -> TestRepo {
    fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
        ),
        (
            "src/lib.rs",
            "pub mod a;\npub mod b;\npub mod c;\npub mod d;\n",
        ),
        ("src/a/.connor.jsonc", META),
        (
            "src/a/mod.rs",
            "pub fn name() -> &'static str {\n    crate::b::NAME\n}\n",
        ),
        ("src/b/.connor.jsonc", META),
        ("src/b/mod.rs", "pub const NAME: &str = crate::c::NAME;\n"),
        ("src/c/.connor.jsonc", META),
        ("src/c/mod.rs", "pub const NAME: &str = \"c\";\n"),
        ("src/d/.connor.jsonc", META),
        ("src/d/mod.rs", "pub const D: u8 = 1;\n"),
    ])
}

fn run(dir: &TestRepo, asker: &ScriptedAsker) -> AutoOutcome {
    let scip = ScipIndex::new();
    AutoInit::run(
        &AutoInput {
            root: dir,
            scip: &scip,
            dry_run: false,
            component: None,
            only_new: false,
            max_rounds: super::DEFAULT_ROUNDS,
        },
        asker,
    )
    .unwrap()
}

#[test]
fn a_never_the_code_breaks_is_dropped_and_a_good_one_is_kept() {
    if !rust_analyzer_available() {
        // Skipped: rust-analyzer is not installed.
        return;
    }
    let dir = modules();
    let asker = ScriptedAsker {
        rules: vec![(
            "src/a",
            vec![
                "never src/b",
                "never src/c",
                "never src/d",
                "allow C0010 src/c reason \"x\"",
                "uses src/d",
                "never src/nowhere",
            ],
        )],
        ..ScriptedAsker::default()
    };
    let outcome = run(&dir, &asker);
    assert_eq!(
        outcome.rules.kept,
        [
            "src/a: never src/d",
            "src/b: expose NAME",
            "src/c: expose NAME"
        ],
        "{:?}",
        outcome.rules.dropped
    );
    let dropped = outcome.rules.dropped.join("\n");
    // `src/a` uses `src/c` through `src/b`: the check fails with the line. The declared
    // `uses` chain already contradicts it, so stage 2 says so (C0037) before stage 3 (C0010).
    assert!(
        dropped.contains("src/a: never src/c: `connor check` fails with it: [C0037]"),
        "{dropped}"
    );
    // A real `uses` is never turned into a `never`.
    assert!(
        dropped.contains("src/a: never src/b: the spec does not parse"),
        "{dropped}"
    );
    assert!(dropped.contains("src/a: allow C0010"), "{dropped}");
    assert!(dropped.contains("src/a: uses src/d"), "{dropped}");
    assert!(dropped.contains("src/a: never src/nowhere"), "{dropped}");
    let a = read(&dir, "src/a/.connor.md");
    let spec = SpecParser::parse(&a, "src/a").unwrap();
    let never: Vec<&str> = spec.never.iter().map(|n| n.folder.as_str()).collect();
    assert_eq!(never, ["src/d"], "{a}");
    assert!(spec.allows.is_empty(), "{a}");
    // The generated Interface section follows the new `expose` line.
    let b = read(&dir, "src/b/.connor.md");
    assert!(b.contains("expose NAME"), "{b}");
    assert!(b.contains("(`expose`): `NAME`"), "{b}");
    assert!(outcome.findings.is_empty(), "{:?}", outcome.findings);
    assert!(!dir.join("connor-coverage.json").exists());
    assert!(!dir.join("connor-api.json").exists());
    // A second run asks nothing and changes nothing.
    let again = run(&dir, &ScriptedAsker::default());
    assert!(again.draft.changed().is_empty(), "{}", again.draft.diff());
}

#[test]
fn a_layer_the_root_does_not_define_is_dropped() {
    let dir = fixture(&[
        (".connor.jsonc", META),
        (
            ".connor.md",
            "# R\n\n```connor\ncomponent .\npurpose \"r\"\nlayers app > core\neffect io = crate:std::fs\n```\n",
        ),
        ("AGENTS.md", "# Agents\n"),
        ("a/.connor.jsonc", META),
        ("a/package.json", "{}"),
    ]);
    let asker = ScriptedAsker {
        rules: vec![(
            "a",
            vec!["layer nosuch", "layer core", "effects none", "effects io"],
        )],
        ..ScriptedAsker::default()
    };
    let outcome = run(&dir, &asker);
    assert_eq!(
        outcome.rules.kept,
        ["a: layer core", "a: effects none"],
        "{:?}",
        outcome.rules.dropped
    );
    let dropped = outcome.rules.dropped.join("\n");
    assert!(
        dropped.contains("a: layer nosuch: `connor check` fails with it: [C0024]"),
        "{dropped}"
    );
    // A second `effects` line does not parse.
    assert!(dropped.contains("a: effects io: "), "{dropped}");
    let prompt = &asker.asks.borrow()[0].user;
    assert!(
        prompt.contains("Layers of this repo (top to bottom): app, core."),
        "{prompt}"
    );
    assert!(prompt.contains("Effect sets: io."), "{prompt}");
    assert!(outcome.findings.is_empty(), "{:?}", outcome.findings);
}
