use std::path::Path;

use super::components::Component;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::api::{ApiHelpers, BASELINE_FILE, Bump, ComponentDrift};
use crate::error::BackendError;
use crate::scip::ScipGraph;
use crate::spec::Stability;

pub(super) struct DriftHelpers;

impl DriftHelpers {
    /// What changed since the approved baseline, with the users of each removed or
    /// changed item. `None` when the repo has no baseline file.
    pub(super) fn drift(
        workspace_root: &Path,
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Result<Option<Vec<ComponentDrift>>, BackendError> {
        let Some(baseline) = ApiHelpers::read(workspace_root)? else {
            return Ok(None);
        };
        let current = ApiHelpers::surface(workspace_root, graph, folders);
        let mut drift = ApiHelpers::diff(&baseline, &current);
        ApiHelpers::add_users(&mut drift, graph, folders);
        Ok(Some(drift))
    }

    /// One finding per component whose public API differs from the approved baseline:
    /// C0013 for a major change in a stable component, else the warning C0020. A repo
    /// without a baseline file has neither.
    pub(super) fn check(
        workspace_root: &Path,
        components: &[Component],
        folders: &[&str],
        graph: &ScipGraph,
    ) -> Result<Vec<Diagnostic>, BackendError> {
        let drift = Self::drift(workspace_root, folders, graph)?.unwrap_or_default();
        Ok(drift
            .iter()
            .map(|d| {
                let stability = components
                    .iter()
                    .find(|c| c.folder == d.component)
                    .and_then(|c| c.spec.as_ref())
                    .map_or(Stability::Stable, |s| s.stability);
                Self::finding(d, stability)
            })
            .collect())
    }

    fn finding(drift: &ComponentDrift, stability: Stability) -> Diagnostic {
        let folder = &drift.component;
        let breaking = drift.bump == Bump::Major && stability == Stability::Stable;
        let users = drift.all_users();
        let used_by = if users.is_empty() {
            String::new()
        } else {
            format!("; used by `{}`", users.join("`, `"))
        };
        let (code, message) = if breaking {
            (
                Code::C0013,
                format!(
                    "breaking change (major) to the public API of `{folder}` since the approved baseline: {}{used_by}",
                    drift.summary()
                ),
            )
        } else {
            let unstable = if stability == Stability::Unstable {
                ", unstable component"
            } else {
                ""
            };
            (
                Code::C0020,
                format!(
                    "public API of `{folder}` changed since the approved baseline ({}{unstable}): {}{used_by}",
                    drift.bump.name(),
                    drift.summary()
                ),
            )
        };
        Diagnostic {
            file: BASELINE_FILE.to_string(),
            line: None,
            code,
            message,
            help: Some(
                "review with `connor api diff`; approve with `connor api snapshot`".to_string(),
            ),
            component: Some(folder.clone()),
            target: Some(folder.clone()),
            stage: Stage::Dependencies,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::check::{CheckHelpers, CheckMode, CheckReport};
    use crate::scip::ScipIndex;

    const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";
    const B_LIB: &str = "pub const NAME: &str = \"b\";\n";

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// One crate, two module components: `a` has public and private items, `b` one const.
    fn workspace(a_lib: &str) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("drift-test");
        for (path, content) in [
            (".connor.jsonc", META),
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/a/.connor.jsonc", META),
            ("src/a/mod.rs", a_lib),
            ("src/b/.connor.jsonc", META),
            ("src/b/mod.rs", B_LIB),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    const A_LIB: &str = "pub struct Point {\n    pub x: u8,\n    y: u8,\n}\n\nimpl Point {\n    pub fn new(x: u8) -> Self {\n        Self { x, y: 0 }\n    }\n    fn hidden(&self) -> u8 {\n        self.y\n    }\n}\n\npub fn run(n: u8) -> u8 {\n    Point::new(n).hidden()\n}\n\npub(crate) fn inner() {}\n\nfn private() {}\n";

    fn check(dir: &Path) -> CheckReport {
        CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
    }

    fn snapshot(dir: &Path) {
        let api = CheckHelpers::api_surface(dir, &ScipIndex::new()).unwrap();
        ApiHelpers::write(dir, &api).unwrap();
    }

    fn drift(dir: &Path) -> Vec<ComponentDrift> {
        let baseline = ApiHelpers::read(dir).unwrap().unwrap();
        let current = CheckHelpers::api_surface(dir, &ScipIndex::new()).unwrap();
        ApiHelpers::diff(&baseline, &current)
    }

    #[test]
    fn real_index_baseline_drift_is_c0013() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace(A_LIB);
        // No baseline: no finding.
        assert!(check(&dir).diagnostics.is_empty());

        snapshot(&dir);
        let baseline = ApiHelpers::read(&dir).unwrap().unwrap();
        let names: Vec<(&str, &str)> = baseline.components["src/a"]
            .iter()
            .map(|i| (i.name.as_str(), i.signature.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("a", "pub mod a"),
                ("run", "pub fn run(n: u8) -> u8"),
                ("Point", "pub struct Point"),
                ("x", "pub x: u8"),
                ("new", "pub fn new(x: u8) -> Self"),
            ]
        );
        assert_eq!(baseline.components["src/b"][1].name, "NAME");
        assert!(check(&dir).diagnostics.is_empty());
        assert!(drift(&dir).is_empty());

        // Change a public signature, add one item, remove one.
        let changed = A_LIB
            .replace("pub fn run(n: u8) -> u8", "pub fn run(n: u16) -> u8")
            .replace("Point::new(n)", "Point::new(n as u8)")
            .replace("pub(crate) fn inner() {}", "pub fn added() {}")
            .replace("    pub x: u8,", "    x: u8,");
        std::fs::write(dir.join("src/a/mod.rs"), changed).unwrap();
        let report = check(&dir);
        let found: Vec<(Code, &str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.file.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            found,
            [(
                Code::C0013,
                "connor-api.json",
                "breaking change (major) to the public API of `src/a` since the approved baseline: 1 added, 1 removed, 1 changed"
            )]
        );
        let found = drift(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].added[0].name, "added");
        assert_eq!(found[0].removed[0].name, "x");
        assert_eq!(found[0].changed[0].before, "pub fn run(n: u8) -> u8");
        assert_eq!(found[0].changed[0].after, "pub fn run(n: u16) -> u8");
        let json = serde_json::to_value(&found).unwrap();
        assert_eq!(json[0]["component"], "src/a");
        assert_eq!(json[0]["changed"][0]["after"], "pub fn run(n: u16) -> u8");

        // An `allow` in the component's spec suppresses the finding.
        std::fs::write(
            dir.join("src/a/.connor.md"),
            "```connor\ncomponent src/a\nallow C0013 src/a reason \"breaking change planned\"\n```\n",
        )
        .unwrap();
        assert!(check(&dir).diagnostics.is_empty());

        // Approving clears the drift; the allow is now unused.
        snapshot(&dir);
        assert!(drift(&dir).is_empty());
        let report = check(&dir);
        let codes: Vec<Code> = report.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, [Code::C0007]);
    }

    fn findings(dir: &Path) -> Vec<(Code, String)> {
        check(dir)
            .diagnostics
            .into_iter()
            .map(|d| (d.code, d.message))
            .collect()
    }

    #[test]
    fn real_index_semver_class_stability_and_users() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace(A_LIB);
        let b_lib = format!("{B_LIB}pub fn twice() -> u8 {{\n    crate::a::run(1) * 2\n}}\n");
        std::fs::write(dir.join("src/b/mod.rs"), b_lib).unwrap();
        std::fs::write(
            dir.join("src/b/.connor.md"),
            "```connor\ncomponent src/b\nuses src/a\n```\n",
        )
        .unwrap();
        snapshot(&dir);
        assert!(findings(&dir).is_empty());

        // Only an added item: minor, a warning.
        let added = format!("{A_LIB}pub fn extra() {{}}\n");
        std::fs::write(dir.join("src/a/mod.rs"), &added).unwrap();
        assert_eq!(
            findings(&dir),
            [(
                Code::C0020,
                "public API of `src/a` changed since the approved baseline (minor): 1 added, 0 removed, 0 changed".to_string()
            )]
        );
        assert!(!check(&dir).failed());

        // A changed signature: major, with the components that use the item.
        let changed = added
            .replace("pub fn run(n: u8) -> u8", "pub fn run(n: u16) -> u8")
            .replace("Point::new(n)", "Point::new(n as u8)");
        std::fs::write(dir.join("src/a/mod.rs"), changed).unwrap();
        assert_eq!(
            findings(&dir),
            [(
                Code::C0013,
                "breaking change (major) to the public API of `src/a` since the approved baseline: 1 added, 0 removed, 1 changed; used by `src/b`".to_string()
            )]
        );
        let drift = CheckHelpers::api_drift(&dir, &ScipIndex::new())
            .unwrap()
            .unwrap();
        assert_eq!(drift[0].bump, crate::api::Bump::Major);
        assert_eq!(drift[0].users[0].name, "run");
        assert_eq!(drift[0].users[0].components, ["src/b"]);

        // An unstable component: the same change is a warning.
        std::fs::write(
            dir.join("src/a/.connor.md"),
            "```connor\ncomponent src/a\nstability unstable\n```\n",
        )
        .unwrap();
        assert_eq!(
            findings(&dir),
            [(
                Code::C0020,
                "public API of `src/a` changed since the approved baseline (major, unstable component): 1 added, 0 removed, 1 changed; used by `src/b`".to_string()
            )]
        );
    }
}
