//! `holds` statements: each `by` line must name one test of the component (or a child)
//! that runs. C0030 for a `holds` with no `by` line (stage 2), C0029 for a `by` line with
//! no usable test (stage 4, it needs the index). Whether the tests pass is not checked here.

mod claims;
pub(super) mod explain;
mod guard;
mod run;

pub use claims::EvidenceSummary;
pub(super) use claims::{StatementClaims, StatementInput};
pub use guard::EvidenceGuard;
use run::{EvidenceHelpers, EvidenceOutcome, EvidenceRun, Targets, TestTarget};
pub use run::{EvidenceMode, EvidenceRunner, RunOutput};

use super::claims::{WitnessHop, Witnesses};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{ScipSymbol, SymbolPath};
use crate::spec::{ClaimIds, Endpoint, Evidence, EvidenceTest, Holds, SPEC_FILE};

/// What the evidence check reads: the same code facts as the machine check.
type HoldsCheck<'a> = super::machines::MachineCheck<'a>;

/// The evidence findings, and where each usable test is (by statement claim id).
struct HoldsOutcome {
    findings: Vec<Diagnostic>,
    witnesses: Witnesses,
    /// How to run each usable test, by statement claim id.
    targets: Targets,
}

/// What the flow stage gives the claims: witness paths and the evidence results.
#[derive(Default)]
pub(super) struct StageExtras {
    pub(super) witnesses: Witnesses,
    /// Claim ids that rest on a `generated` name, and why they are not checked.
    pub(super) declared: std::collections::BTreeMap<String, String>,
    /// Whether this check runs the evidence tests.
    pub(super) mode: EvidenceMode,
    pub(super) evidence: EvidenceOutcome,
}

impl StageExtras {
    pub(super) fn new(mode: &EvidenceMode) -> Self {
        Self {
            mode: mode.clone(),
            ..Self::default()
        }
    }
}

/// A usable `by` test: where it is, and how to run it.
struct Usable {
    hop: WitnessHop,
    target: TestTarget,
}

pub(super) struct HoldsHelpers;

impl HoldsHelpers {
    /// C0030: a `holds` with no `by` line proves nothing.
    pub(super) fn without_evidence(components: &[Component]) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for holds in spec.holds.iter().filter(|h| h.by.is_empty()) {
                out.push(Diagnostic {
                    file: file.clone(),
                    line: Some(holds.line),
                    code: Code::C0030,
                    message: format!("`holds \"{}\"` has no `by` line", holds.text),
                    help: Some("add `by <folder>.<test>` lines under it, or write `unverified \"…\" reason \"…\"`".to_string()),
                    component: Some(component.folder.clone()),
                    target: Some(holds.text.clone()),
                    stage: Stage::Intent,
                });
            }
        }
        out
    }

    /// C0029 for each `by` line that names no test of the component that runs, and C0032
    /// for each evidence test that fails (cached passes; runs with `--evidence`). Fills the
    /// witnesses (where each test is) and the evidence results of `extras`.
    pub(super) fn check(
        input: &HoldsCheck<'_>,
        edges: &[super::deps::Edge],
        extras: &mut StageExtras,
    ) -> Vec<Diagnostic> {
        let mut outcome = Self::usable_tests(input);
        let evidence = EvidenceHelpers::run(&EvidenceRun {
            workspace_root: input.workspace_root,
            components: input.components,
            edges,
            targets: &outcome.targets,
            mode: &extras.mode,
        });
        outcome.findings.extend(evidence.findings.iter().cloned());
        extras.witnesses.extend(outcome.witnesses);
        extras.evidence = evidence;
        outcome.findings
    }

    /// C0029 for each `by` line that names no usable test; the location and the run
    /// target of each test that is.
    fn usable_tests(input: &HoldsCheck<'_>) -> HoldsOutcome {
        let mut out = HoldsOutcome {
            findings: Vec::new(),
            witnesses: Witnesses::new(),
            targets: Targets::new(),
        };
        for component in input.components {
            let Some(spec) = &component.spec else {
                continue;
            };
            let file = ComponentHelpers::rel_file(&component.folder, SPEC_FILE);
            for holds in &spec.holds {
                let (mut tests, mut targets) = (Vec::new(), Vec::new());
                for evidence in &holds.by {
                    match Self::usable(input, &component.folder, evidence) {
                        Ok(usable) => {
                            tests.push(usable.hop);
                            targets.push((evidence.line, usable.target));
                        }
                        Err(problem) => out.findings.push(Self::finding(
                            &file,
                            &component.folder,
                            holds,
                            evidence,
                            problem,
                        )),
                    }
                }
                let id = ClaimIds::statement(&component.folder, &holds.text);
                out.targets.insert(id.clone(), targets);
                out.witnesses.insert(id, tests);
            }
        }
        out
    }

    fn finding(
        file: &str,
        folder: &str,
        holds: &Holds,
        evidence: &Evidence,
        problem: String,
    ) -> Diagnostic {
        Diagnostic {
            file: file.to_string(),
            line: Some(evidence.line),
            code: Code::C0029,
            message: format!(
                "`holds \"{}\"`: `by {}` {problem}",
                holds.text,
                evidence.text()
            ),
            help: Some("name a test function of this component or a child (`folder.tests::name`), or a vitest test (`by <file> \"<title>\"`); if no test proves it yet, write `unverified \"…\" reason \"…\"`".to_string()),
            component: Some(folder.to_string()),
            target: Some(holds.text.clone()),
            stage: Stage::Flows,
        }
    }

    /// Where the test is; `Err` says why it cannot prove the statement.
    fn usable(
        input: &HoldsCheck<'_>,
        component: &str,
        evidence: &Evidence,
    ) -> Result<Usable, String> {
        match &evidence.test {
            EvidenceTest::Symbol { endpoint } => Self::rust_test(input, component, endpoint),
            EvidenceTest::Titled { file, title } => {
                Self::titled_test(input, component, file, title)
            }
        }
    }

    /// The component itself or a child component.
    fn within(component: &str, folder: &str) -> Result<(), String> {
        if folder == component || ComponentHelpers::is_inside(folder, component) {
            Ok(())
        } else {
            Err(format!(
                "is outside the component: `{folder}` is not `{component}` or a child of it"
            ))
        }
    }

    fn rust_test(
        input: &HoldsCheck<'_>,
        component: &str,
        endpoint: &Endpoint,
    ) -> Result<Usable, String> {
        let folder = endpoint.folder.as_str();
        if !input.folders.contains(&folder) {
            return Err(format!("names `{folder}`, which is not a component"));
        }
        Self::within(component, folder)?;
        let name = endpoint.symbol.as_deref().unwrap_or_default();
        let symbol = Self::resolve(input, folder, name)?;
        if !symbol.file.ends_with(".rs") {
            return Err(
                "is not a Rust test; name a TypeScript test as `by <file> \"<title>\"`".to_string(),
            );
        }
        if !symbol.test || !symbol.callable {
            return Err(format!("names `{name}`, which is not a test"));
        }
        let source = std::fs::read_to_string(input.workspace_root.join(&symbol.file))
            .map_err(|err| format!("cannot read `{}`: {err}", symbol.file))?;
        let attributes = TestAttributes::of(&source, symbol.line)
            .ok_or_else(|| format!("cannot find the function `{name}` in `{}`", symbol.file))?;
        if let Some(problem) = attributes.problem(name) {
            return Err(problem);
        }
        let target = TestTarget::rust(&symbol.symbol)
            .ok_or_else(|| format!("names `{name}`, whose package the index does not name"))?;
        Ok(Usable {
            hop: WitnessHop {
                from: None,
                from_name: None,
                from_folder: None,
                to: symbol.id.clone(),
                to_name: name.to_string(),
                to_folder: Some(folder.to_string()),
                file: symbol.file.clone(),
                line: symbol.line,
            },
            target,
        })
    }

    /// The one function `name` means in `folder`, tests included.
    fn resolve<'g>(
        input: &HoldsCheck<'g>,
        folder: &str,
        name: &str,
    ) -> Result<&'g ScipSymbol, String> {
        let found: Vec<&ScipSymbol> = input
            .graph
            .symbols
            .iter()
            .filter(|s| s.callable)
            .filter(|s| DependencyHelpers::owner(input.folders, &s.file) == Some(folder))
            .filter(|s| SymbolPath::parse(&s.symbol).is_some_and(|p| p.is_named_by(name)))
            .collect();
        match found.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("names no function `{name}` in `{folder}`")),
            many => {
                let shown: Vec<String> = many
                    .iter()
                    .take(3)
                    .map(|s| format!("{}:{}", s.file, s.line))
                    .collect();
                Err(format!(
                    "is ambiguous: `{name}` names {} functions ({}); qualify it, for example `tests::{name}`",
                    many.len(),
                    shown.join(", ")
                ))
            }
        }
    }

    fn titled_test(
        input: &HoldsCheck<'_>,
        component: &str,
        file: &str,
        title: &str,
    ) -> Result<Usable, String> {
        let owner = DependencyHelpers::owner(input.folders, file).unwrap_or(".");
        Self::within(component, owner)?;
        let name = file.rsplit('/').next().unwrap_or(file);
        if ![".test.", ".spec."].iter().any(|m| name.contains(m)) {
            return Err(format!(
                "names `{file}`, which is not a test file (`*.test.ts`)"
            ));
        }
        let source = std::fs::read_to_string(input.workspace_root.join(file))
            .map_err(|_| format!("names `{file}`, which does not exist"))?;
        match TitledTests::find(&source, title) {
            Some((TitledState::Runs, line)) => Ok(Usable {
                hop: WitnessHop {
                    from: None,
                    from_name: None,
                    from_folder: None,
                    to: format!("{file} {title}"),
                    to_name: title.to_string(),
                    to_folder: Some(owner.to_string()),
                    file: file.to_string(),
                    line,
                },
                target: TestTarget::vitest(input.workspace_root, file, title),
            }),
            Some((TitledState::Skipped(call), _)) => Err(format!("is skipped (`{call}`)")),
            None => Err(format!(
                "names no `it` or `test` titled \"{title}\" in `{file}`"
            )),
        }
    }
}

/// The attributes on one Rust function, from tree-sitter.
struct TestAttributes {
    texts: Vec<String>,
}

impl TestAttributes {
    /// The attributes of the function whose name is on `line` (1-based); `None` when no
    /// function is there.
    fn of(source: &str, line: u32) -> Option<Self> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .ok()?;
        let tree = parser.parse(source, None)?;
        let function = Self::function_at(tree.root_node(), line.checked_sub(1)? as usize)?;
        let mut texts = Vec::new();
        let mut node = function.prev_sibling();
        while let Some(current) = node {
            match current.kind() {
                "attribute_item" => texts.push(
                    current
                        .utf8_text(source.as_bytes())
                        .ok()?
                        .split_whitespace()
                        .collect::<String>(),
                ),
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            node = current.prev_sibling();
        }
        Some(Self { texts })
    }

    fn function_at(node: tree_sitter::Node<'_>, row: usize) -> Option<tree_sitter::Node<'_>> {
        if node.kind() == "function_item"
            && node
                .child_by_field_name("name")
                .is_some_and(|name| name.start_position().row == row)
        {
            return Some(node);
        }
        if node.start_position().row > row || node.end_position().row < row {
            return None;
        }
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .find_map(|child| Self::function_at(child, row))
    }

    /// Why the function is not a test that runs; `None` when it is.
    fn problem(&self, name: &str) -> Option<String> {
        let inner = |text: &String| {
            text.trim_start_matches("#[")
                .trim_end_matches(']')
                .to_string()
        };
        let attributes: Vec<String> = self.texts.iter().map(inner).collect();
        let is_test = attributes
            .iter()
            .any(|a| a == "test" || a.ends_with("::test") || a.contains("::test("));
        if !is_test {
            return Some(format!("names `{name}`, which has no `#[test]` attribute"));
        }
        if attributes
            .iter()
            .any(|a| a == "ignore" || a.starts_with("ignore="))
        {
            return Some("is `#[ignore]`d".to_string());
        }
        attributes
            .iter()
            .filter(|a| a.starts_with("cfg("))
            .find(|a| Self::cfg_is_on(a) != Some(true))
            .map(|a| match Self::cfg_is_on(a) {
                Some(_) => format!("is behind `#[{a}]`, which is off on this platform"),
                None => format!("is behind `#[{a}]`, which Connor cannot evaluate"),
            })
    }

    /// Whether a `cfg(…)` (spaces removed) is on where Connor runs: `test`, `unix`,
    /// `windows` and `target_os = "…"`; `None` for any other condition.
    fn cfg_is_on(cfg: &str) -> Option<bool> {
        let inner = cfg.strip_prefix("cfg(")?.strip_suffix(')')?;
        match inner {
            "test" => Some(true),
            "unix" => Some(cfg!(unix)),
            "windows" => Some(cfg!(windows)),
            _ => inner
                .strip_prefix("target_os=")
                .map(|os| os.trim_matches('"') == std::env::consts::OS),
        }
    }
}

/// Whether a vitest test runs.
#[derive(Debug, PartialEq, Eq)]
enum TitledState {
    Runs,
    /// The call that skips it: `it.skip`, `test.todo`, ….
    Skipped(String),
}

struct TitledTests;

impl TitledTests {
    /// The state and 1-based line of the `it` / `test` call whose title is `title`.
    fn find(source: &str, title: &str) -> Option<(TitledState, u32)> {
        for quote in ['"', '\'', '`'] {
            let escaped = title.replace(quote, &format!("\\{quote}"));
            let needle = format!("{quote}{escaped}{quote}");
            for (at, _) in source.match_indices(&needle) {
                let before = source[..at].trim_end();
                let Some(call) = before.strip_suffix('(') else {
                    continue;
                };
                let call = call
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                    .next()
                    .unwrap_or_default();
                let mut parts = call.split('.');
                if !matches!(parts.next(), Some("it" | "test")) {
                    continue;
                }
                let line = source[..at].matches('\n').count() as u32 + 1;
                let modifiers: Vec<&str> = parts.collect();
                if modifiers
                    .iter()
                    .any(|m| matches!(*m, "skip" | "todo" | "fails"))
                {
                    return Some((TitledState::Skipped(call.to_string()), line));
                }
                return Some((TitledState::Runs, line));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cfg_that_is_on_here_is_fine() {
        assert_eq!(TestAttributes::cfg_is_on("cfg(test)"), Some(true));
        assert_eq!(TestAttributes::cfg_is_on("cfg(unix)"), Some(cfg!(unix)));
        assert_eq!(
            TestAttributes::cfg_is_on(&format!("cfg(target_os=\"{}\")", std::env::consts::OS)),
            Some(true)
        );
        assert_eq!(TestAttributes::cfg_is_on("cfg(feature=\"x\")"), None);
    }

    #[test]
    fn attributes_tell_a_running_test_from_others() {
        let source = "mod tests {\n    #[test]\n    fn runs() {}\n\n    #[tokio::test]\n    // note\n    async fn runs_async() {}\n\n    #[test]\n    #[ignore = \"slow\"]\n    fn ignored() {}\n\n    #[cfg(windows)]\n    #[test]\n    fn windows_only() {}\n\n    fn helper() {}\n}\n";
        let problem =
            |line: u32, name: &str| TestAttributes::of(source, line).unwrap().problem(name);
        assert_eq!(problem(3, "runs"), None);
        assert_eq!(problem(7, "runs_async"), None);
        assert_eq!(problem(11, "ignored").as_deref(), Some("is `#[ignore]`d"));
        assert!(
            problem(15, "windows_only")
                .unwrap()
                .contains("cfg(windows)")
        );
        assert!(problem(17, "helper").unwrap().contains("no `#[test]`"));
        assert!(TestAttributes::of(source, 1).is_none());
    }

    #[test]
    fn vitest_titles_are_found_and_skips_named() {
        let source = "describe('x', () => {\n  it('draws \"a\" edge', () => {});\n  test.skip(\"later\", () => {});\n  it(`tpl`, () => {});\n  const s = 'draws';\n});\n";
        assert_eq!(
            TitledTests::find(source, "draws \"a\" edge"),
            Some((TitledState::Runs, 2))
        );
        assert_eq!(
            TitledTests::find(source, "later"),
            Some((TitledState::Skipped("test.skip".to_string()), 3))
        );
        assert_eq!(
            TitledTests::find(source, "tpl"),
            Some((TitledState::Runs, 4))
        );
        assert_eq!(TitledTests::find(source, "draws"), None);
        assert_eq!(
            TitledTests::find(source, "x"),
            None,
            "describe is not a test"
        );
    }

    fn component(folder: &str, dsl: &str) -> Component {
        Component {
            folder: folder.to_string(),
            meta: Some(crate::scope::ConnorFolderMeta::default()),
            spec: Some(crate::spec::SpecParser::parse_dsl(dsl, folder).unwrap()),
        }
    }

    #[test]
    fn a_holds_without_by_is_c0026() {
        let components = [component(
            "a",
            "component a\nholds \"x\"\nholds \"y\"\n  by a.t::y\n",
        )];
        let found = HoldsHelpers::without_evidence(&components);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].code, found[0].line), (Code::C0030, Some(2)));
        assert_eq!(found[0].target.as_deref(), Some("x"));
    }

    #[test]
    fn real_index_tells_tests_from_other_functions() {
        let ra = std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !ra {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = crate::scope::TestRepo::new("holds-real");
        let files = [
            (".connor.jsonc", "{ \"title\": \"R\", \"oneLiner\": \"O\" }"),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n",
            ),
            (
                "a/.connor.jsonc",
                "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            (
                "a/src/lib.rs",
                "pub fn add(x: u8) -> u8 {\n    x + 1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds_one() {\n        assert_eq!(super::add(1), 2);\n    }\n\n    #[test]\n    #[ignore]\n    fn slow() {}\n}\n",
            ),
            (
                "a/.connor.md",
                "```connor\ncomponent a\nholds \"Adds one\"\n  by a.tests::adds_one\nholds \"Bad\"\n  by a.add\n  by a.tests::slow\n  by a.tests::gone\n```\n",
            ),
        ];
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        let report = super::super::CheckHelpers::run(
            &dir,
            &crate::scip::ScipIndex::new(),
            super::super::CheckMode::AllStages,
        )
        .unwrap();
        let found: Vec<(Code, Option<usize>, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.line, d.message.as_str()))
            .collect();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[0].2.contains("`add`, which is not a test"),
            "{found:?}"
        );
        assert!(found[1].2.contains("`#[ignore]`d"), "{found:?}");
        assert!(
            found[2].2.contains("no function `tests::gone`"),
            "{found:?}"
        );
        let verdicts: Vec<(&str, &str)> = report
            .claims
            .iter()
            .filter(|c| c.kind == super::super::ClaimKind::Holds)
            .map(|c| (c.label.as_str(), c.verdict.name()))
            .collect();
        assert_eq!(
            verdicts,
            [
                ("holds \"Adds one\"", "unchecked"),
                ("holds \"Bad\"", "violated")
            ]
        );
    }

    #[test]
    fn titled_evidence_must_be_a_test_file_inside_the_component() {
        let dir = crate::scope::TestRepo::new("holds-titled");
        std::fs::create_dir_all(dir.join("a/web")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(
            dir.join("a/web/x.test.ts"),
            "it('keeps', () => {});\nit.todo('later');\n",
        )
        .unwrap();
        std::fs::write(dir.join("a/web/x.ts"), "it('keeps', () => {});\n").unwrap();
        std::fs::write(dir.join("b/y.test.ts"), "it('keeps', () => {});\n").unwrap();
        let components = [component(
            "a",
            "component a\nholds \"x\"\n  by a/web/x.test.ts \"keeps\"\n  by a/web/x.test.ts \"later\"\n  by a/web/x.ts \"keeps\"\n  by b/y.test.ts \"keeps\"\n  by a/web/none.test.ts \"keeps\"\n  by a/web/x.test.ts \"gone\"\n",
        )];
        let graph = crate::scip::ScipGraph::default();
        let outcome = HoldsHelpers::usable_tests(&HoldsCheck {
            workspace_root: &dir,
            components: &components,
            folders: &["a", "b"],
            graph: &graph,
        });
        let tests = &outcome.witnesses[&ClaimIds::statement("a", "x")];
        assert_eq!(tests.len(), 1);
        assert_eq!(
            (tests[0].file.as_str(), tests[0].line),
            ("a/web/x.test.ts", 1)
        );
        let found = outcome.findings;
        let lines: Vec<(Option<usize>, &str)> =
            found.iter().map(|d| (d.line, d.message.as_str())).collect();
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert!(lines[0].1.contains("is skipped (`it.todo`)"), "{lines:?}");
        assert!(lines[1].1.contains("not a test file"), "{lines:?}");
        assert!(lines[2].1.contains("outside the component"), "{lines:?}");
        assert!(lines[3].1.contains("does not exist"), "{lines:?}");
        assert!(
            lines[4].1.contains("no `it` or `test` titled \"gone\""),
            "{lines:?}"
        );
        assert!(found.iter().all(|d| d.code == Code::C0029));
    }
}
