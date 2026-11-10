//! Third-party rules: `uses crate:…` / `never npm:…` against manifests and code, and effect
//! sets (`effect net = crate:reqwest`) with `effects none` and `never effect net`.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::callgraph::{EffectChain, FnGraph, TransitiveEffects};
use super::components::{Component, ComponentHelpers};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic};
use crate::scip::ScipGraph;
use crate::spec::{EffectSet, PackageManager, PackageRef, PackageRules, SPEC_FILE, Spec};

/// Rust crates that ship with the toolchain: never in a manifest, so a closed `uses crate:`
/// list does not need them.
const RUST_BUILTIN: &[&str] = &["std", "core", "alloc", "proc_macro", "test"];
/// The package scip-python gives the Python standard library (typeshed's stubs).
const PYTHON_STDLIB: &str = "python-stdlib";

/// One third-party package a component depends on, and where.
#[derive(Clone, Debug)]
struct Used {
    manager: PackageManager,
    package: String,
    /// Path inside the package; empty for a manifest entry.
    path: Vec<String>,
    /// `file:line` (code) or the manifest file.
    at: String,
    /// From the component's own manifest, not from its code.
    manifest: bool,
}

impl Used {
    fn matches(&self, rule: &PackageRef) -> bool {
        rule.same_package(self.manager, &self.package) && self.path.starts_with(&rule.path)
    }

    fn text(&self) -> String {
        format!("{}:{}", self.manager.prefix(), self.package)
    }

    fn builtin(&self) -> bool {
        match self.manager {
            PackageManager::Crate => RUST_BUILTIN.contains(&self.package.as_str()),
            PackageManager::Npm => {
                self.package == "typescript" || self.package.starts_with("@types/")
            }
            PackageManager::Pypi => self.package == PYTHON_STDLIB,
            // A standard library path has no dot in its first element (`net/http`).
            PackageManager::Go => !self.package.split('/').next().unwrap_or("").contains('.'),
        }
    }
}

/// What the package checks read.
pub(super) struct PackageCheck<'a> {
    pub(super) workspace_root: &'a Path,
    pub(super) components: &'a [Component],
    pub(super) folders: &'a [&'a str],
    pub(super) graph: &'a ScipGraph,
    /// The call graph, built on first use: only transitive effect rules read it.
    pub(super) calls: &'a std::cell::OnceCell<FnGraph>,
}

pub(super) struct PackageHelpers;

impl PackageHelpers {
    /// C0003 for an effect name the root spec does not define (stage 2).
    pub(super) fn targets(components: &[Component]) -> Vec<Diagnostic> {
        let sets = Self::effect_sets(components);
        let mut out = Vec::new();
        for (component, spec) in Self::specs(components) {
            let rules = &spec.packages;
            let named = rules
                .never_effects
                .iter()
                .map(|e| (e.name.as_str(), e.line))
                .chain(
                    rules
                        .effects
                        .iter()
                        .flat_map(|e| e.allowed.iter().map(move |name| (name.as_str(), e.line))),
                );
            for (name, line) in named {
                if sets.iter().any(|s| s.name == name) {
                    continue;
                }
                out.push(Self::finding(
                    component,
                    line,
                    Code::C0003,
                    format!("effect `{name}` is not defined; the root spec defines effect sets"),
                    "define it in the root `.connor.md`: `effect <name> = crate:<name>, npm:<name>`",
                    name,
                ));
            }
        }
        out
    }

    /// C0021 for a forbidden package or one outside a closed `uses` list, C0022 for a
    /// declared package that is not used, C0023 for a forbidden effect (stage 3).
    pub(super) fn check(input: &PackageCheck<'_>) -> Vec<Diagnostic> {
        let sets = Self::effect_sets(input.components);
        let transitive = std::cell::OnceCell::new();
        let chains = |component: &str, set: &EffectSet| {
            transitive
                .get_or_init(|| {
                    TransitiveEffects::new(
                        input.graph,
                        input.calls.get_or_init(|| FnGraph::new(input.graph)),
                        input.folders,
                    )
                })
                .chain(component, set)
        };
        let mut out = Vec::new();
        for (component, spec) in Self::specs(input.components) {
            let rules = &spec.packages;
            if rules.uses.is_empty()
                && rules.never.is_empty()
                && rules.never_effects.is_empty()
                && rules.effects.is_none()
            {
                continue;
            }
            let used = Self::used(input, component);
            out.extend(Self::forbidden(component, rules, &used));
            out.extend(Self::closed_lists(component, rules, &used));
            out.extend(Self::unused(component, rules, &used));
            out.extend(Self::effects(component, rules, sets, &used, &chains));
        }
        out
    }

    fn specs(components: &[Component]) -> impl Iterator<Item = (&str, &Spec)> {
        components
            .iter()
            .filter_map(|c| c.spec.as_ref().map(|spec| (c.folder.as_str(), spec)))
    }

    fn effect_sets(components: &[Component]) -> &[EffectSet] {
        components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref())
            .map_or(&[], |spec| spec.packages.effect_sets.as_slice())
    }

    fn finding(
        component: &str,
        line: usize,
        code: Code,
        message: String,
        help: &str,
        target: &str,
    ) -> Diagnostic {
        Diagnostic {
            file: ComponentHelpers::rel_file(component, SPEC_FILE),
            line: Some(line),
            code,
            message,
            help: Some(help.to_string()),
            component: Some(component.to_string()),
            target: Some(target.to_string()),
            stage: code.stage(),
        }
    }

    /// `never crate:…`: one finding per rule, with the first use as evidence.
    fn forbidden(component: &str, rules: &PackageRules, used: &[Used]) -> Vec<Diagnostic> {
        rules
            .never
            .iter()
            .filter_map(|rule| {
                let hit = used.iter().find(|u| u.matches(rule))?;
                let target = rule.text();
                Some(Self::finding(
                    component,
                    rule.line,
                    Code::C0021,
                    format!(
                        "`{component}` uses `{target}`, which its spec forbids ({})",
                        hit.at
                    ),
                    "remove the use, or `allow C0021 <package> reason \"…\"`",
                    &target,
                ))
            })
            .collect()
    }

    /// Once a component lists one `crate:` (`npm:`, `pypi:`, `go:`) package, its list of
    /// that kind is closed: its manifest (or, with no manifest, its code) may use no other
    /// package.
    fn closed_lists(component: &str, rules: &PackageRules, used: &[Used]) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for manager in [
            PackageManager::Crate,
            PackageManager::Npm,
            PackageManager::Pypi,
            PackageManager::Go,
        ] {
            let listed: Vec<&PackageRef> =
                rules.uses.iter().filter(|r| r.manager == manager).collect();
            let Some(first) = listed.first() else {
                continue;
            };
            let has_manifest = used.iter().any(|u| u.manager == manager && u.manifest);
            let mut seen = BTreeSet::new();
            for u in used
                .iter()
                .filter(|u| u.manager == manager && u.manifest == has_manifest && !u.builtin())
            {
                if listed.iter().any(|r| u.matches(r)) || !seen.insert(manager.normal(&u.package)) {
                    continue;
                }
                let target = u.text();
                out.push(Self::finding(
                    component,
                    first.line,
                    Code::C0021,
                    format!(
                        "`{component}` uses `{target}`, which its `uses` list does not name ({})",
                        u.at
                    ),
                    "add it to `uses`, remove the use, or `allow C0021 <package> reason \"…\"`",
                    &target,
                ));
            }
        }
        out
    }

    /// `uses crate:…` that neither the manifest nor the code uses.
    fn unused(component: &str, rules: &PackageRules, used: &[Used]) -> Vec<Diagnostic> {
        rules
            .uses
            .iter()
            .filter(|rule| !used.iter().any(|u| u.matches(rule)))
            .map(|rule| {
                let target = rule.text();
                Self::finding(
                    component,
                    rule.line,
                    Code::C0022,
                    format!("`{component}` declares `{target}` but does not use it"),
                    "remove it from `uses`, or `allow C0022 <package> reason \"…\"`",
                    &target,
                )
            })
            .collect()
    }

    /// `never effect …`, and every defined effect that `effects` does not list. A
    /// transitive rule (#687) with no direct use also looks for the shortest chain of calls
    /// to the effect.
    fn effects(
        component: &str,
        rules: &PackageRules,
        sets: &[EffectSet],
        used: &[Used],
        chains: &dyn Fn(&str, &EffectSet) -> Option<EffectChain>,
    ) -> Vec<Diagnostic> {
        let mut forbidden: Vec<(&EffectSet, usize, &str, bool)> = Vec::new();
        for never in &rules.never_effects {
            if let Some(set) = sets.iter().find(|s| s.name == never.name) {
                forbidden.push((set, never.line, "its spec forbids it", never.transitive));
            }
        }
        if let Some(effects) = &rules.effects {
            for set in sets.iter().filter(|s| !effects.allowed.contains(&s.name)) {
                match forbidden.iter_mut().find(|(f, ..)| f.name == set.name) {
                    Some(entry) => entry.3 |= effects.transitive,
                    None => forbidden.push((
                        set,
                        effects.line,
                        "its `effects` list does not name it",
                        effects.transitive,
                    )),
                }
            }
        }
        let help =
            "move the effect to another component, or `allow C0023 effect:<name> reason \"…\"`";
        forbidden
            .into_iter()
            .filter_map(|(set, line, why, transitive)| {
                let name = &set.name;
                let direct = set
                    .members
                    .iter()
                    .find_map(|m| used.iter().find(|u| u.matches(m)).map(|u| (m, u)));
                let message = match direct {
                    Some((member, hit)) => format!(
                        "`{component}` has effect `{name}` through `{}`, but {why} ({})",
                        member.text(),
                        hit.at
                    ),
                    None if transitive => {
                        let chain = chains(component, set)?;
                        format!(
                            "`{component}` has effect `{name}` through `{}` by a chain of calls, but {why}: {}",
                            chain.member,
                            chain.text()
                        )
                    }
                    None => return None,
                };
                Some(Self::finding(
                    component,
                    line,
                    Code::C0023,
                    message,
                    help,
                    &format!("effect:{name}"),
                ))
            })
            .collect()
    }

    /// The component's own manifest entries, then the non-test external references of the
    /// code it owns.
    fn used(input: &PackageCheck<'_>, component: &str) -> Vec<Used> {
        let mut out = Manifests::read(input.workspace_root, component);
        for r in input.graph.externals.iter().filter(|r| !r.from_test) {
            let Some(manager) = PackageManager::of_scip(&r.manager) else {
                continue;
            };
            // The cheap test first: only a file inside the component can belong to it.
            let inside = component == "."
                || r.from_file == component
                || ComponentHelpers::is_inside(&r.from_file, component);
            if !inside || DependencyHelpers::owner(input.folders, &r.from_file) != Some(component) {
                continue;
            }
            out.push(Used {
                manager,
                package: r.package.clone(),
                path: r.path.clone(),
                at: format!("{}:{}", r.from_file, r.line),
                manifest: false,
            });
        }
        out
    }
}

/// Third-party entries of a component's own `Cargo.toml`, `package.json`,
/// `pyproject.toml`, `requirements.txt` and `go.mod`, read as text (never `setup.py`: it is
/// code). Test-only sections (`dev-dependencies`, `devDependencies`, extras, groups),
/// local and workspace packages do not count.
struct Manifests;

impl Manifests {
    fn read(workspace_root: &Path, folder: &str) -> Vec<Used> {
        let dir = workspace_root.join(folder);
        let mut out = Vec::new();
        if let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml"))
            && let Ok(table) = toml::from_str::<toml::Table>(&text)
        {
            let at = ComponentHelpers::rel_file(folder, "Cargo.toml");
            let workspace = Self::workspace_deps(workspace_root);
            for (name, spec) in Self::cargo_deps(&table) {
                let inherited = spec.get("workspace").and_then(toml::Value::as_bool) == Some(true);
                let source = if inherited {
                    workspace.get(&name).cloned()
                } else {
                    Some(spec)
                };
                if source.as_ref().is_some_and(|s| s.get("path").is_some()) {
                    continue;
                }
                let package = source
                    .as_ref()
                    .and_then(|s| s.get("package"))
                    .and_then(toml::Value::as_str)
                    .map_or(name, str::to_string);
                out.push(Used {
                    manager: PackageManager::Crate,
                    package,
                    path: Vec::new(),
                    at: at.clone(),
                    manifest: true,
                });
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("package.json"))
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            let at = ComponentHelpers::rel_file(folder, "package.json");
            for section in ["dependencies", "peerDependencies", "optionalDependencies"] {
                let Some(deps) = value.get(section).and_then(Value::as_object) else {
                    continue;
                };
                for (name, version) in deps {
                    let local = version.as_str().is_some_and(|v| {
                        ["workspace:", "file:", "link:"]
                            .iter()
                            .any(|p| v.starts_with(p))
                    });
                    if !local {
                        out.push(Used {
                            manager: PackageManager::Npm,
                            package: name.clone(),
                            path: Vec::new(),
                            at: at.clone(),
                            manifest: true,
                        });
                    }
                }
            }
        }
        let entry = |manager, file: &str| {
            let at = ComponentHelpers::rel_file(folder, file);
            move |package: String| Used {
                manager,
                package,
                path: Vec::new(),
                at: at.clone(),
                manifest: true,
            }
        };
        if let Ok(text) = std::fs::read_to_string(dir.join("pyproject.toml"))
            && let Ok(table) = toml::from_str::<toml::Table>(&text)
        {
            let to_used = entry(PackageManager::Pypi, "pyproject.toml");
            out.extend(Self::pyproject_deps(&table).into_iter().map(to_used));
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("requirements.txt")) {
            let to_used = entry(PackageManager::Pypi, "requirements.txt");
            out.extend(text.lines().filter_map(Self::requirement).map(to_used));
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("go.mod")) {
            let to_used = entry(PackageManager::Go, "go.mod");
            out.extend(Self::go_requires(&text).into_iter().map(to_used));
        }
        out
    }

    /// The distribution name of a PEP 508 requirement (`requests[socks]>=2; python_version
    /// > "3"` -> `requests`), or of a `requirements.txt` line. `None` for options (`-r`,
    /// `-e`), comments, paths and URLs: local code, not a package.
    fn requirement(line: &str) -> Option<String> {
        let line = line.split(" #").next().unwrap_or("").trim();
        if line.is_empty()
            || line.starts_with(['#', '-', '.', '/'])
            || line.contains("://")
            || line.starts_with("git+")
        {
            return None;
        }
        let end = line
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .unwrap_or(line.len());
        let name = &line[..end];
        let rest = line[end..].trim_start();
        // `name @ file:///…` or `name @ ./local` is a local package.
        let local = rest
            .strip_prefix('@')
            .is_some_and(|url| url.trim_start().starts_with(['.', '/']) || url.contains("file:"));
        (!name.is_empty() && !local).then(|| name.to_string())
    }

    /// `[project] dependencies` and `[tool.poetry.dependencies]` (not `python`, not path
    /// dependencies). Optional and dev groups do not count.
    fn pyproject_deps(table: &toml::Table) -> Vec<String> {
        let project = table
            .get("project")
            .and_then(|p| p.get("dependencies"))
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .filter_map(Self::requirement);
        let poetry = table
            .get("tool")
            .and_then(|t| t.get("poetry"))
            .and_then(|p| p.get("dependencies"))
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .filter(|(name, spec)| *name != "python" && spec.get("path").is_none())
            .map(|(name, _)| name.clone());
        project.chain(poetry).collect()
    }

    /// The direct `require`s of a `go.mod` (not `// indirect`), without modules a
    /// `replace` points at a local folder.
    fn go_requires(text: &str) -> Vec<String> {
        let mut requires = Vec::new();
        let mut local = BTreeSet::new();
        let mut block: Option<&str> = None;
        for line in text.lines() {
            let (code, comment) = line.split_once("//").unwrap_or((line, ""));
            let code = code.trim();
            let (verb, rest) = match block {
                Some(_) if code == ")" => {
                    block = None;
                    continue;
                }
                Some(verb) => (verb, code),
                None => {
                    let (verb, rest) = code.split_once(char::is_whitespace).unwrap_or((code, ""));
                    let rest = rest.trim();
                    if rest == "(" {
                        block = Some(verb);
                        continue;
                    }
                    (verb, rest)
                }
            };
            let module = rest.split_whitespace().next().unwrap_or("");
            match verb {
                "require" if !module.is_empty() && comment.trim() != "indirect" => {
                    requires.push(module.to_string());
                }
                "replace" => {
                    let target = rest.split_once("=>").map_or("", |(_, t)| t.trim());
                    if target.starts_with(['.', '/']) {
                        local.insert(module.to_string());
                    }
                }
                _ => {}
            }
        }
        requires.retain(|m| !local.contains(m));
        requires
    }

    /// `[dependencies]`, `[build-dependencies]` and their `[target.*]` forms.
    fn cargo_deps(table: &toml::Table) -> Vec<(String, toml::Value)> {
        let targets = table
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|t| t.values().filter_map(toml::Value::as_table));
        std::iter::once(table)
            .chain(targets)
            .flat_map(|t| {
                ["dependencies", "build-dependencies"]
                    .into_iter()
                    .filter_map(|name| t.get(name).and_then(toml::Value::as_table))
            })
            .flat_map(|deps| deps.iter())
            .map(|(name, spec)| (name.clone(), spec.clone()))
            .collect()
    }

    /// `[workspace.dependencies]` of the root `Cargo.toml`.
    fn workspace_deps(workspace_root: &Path) -> toml::Table {
        std::fs::read_to_string(workspace_root.join("Cargo.toml"))
            .ok()
            .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
            .and_then(|t| t.get("workspace")?.get("dependencies")?.as_table().cloned())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::ExternalRef;
    use crate::scope::ConnorFolderMeta;
    use crate::spec::SpecParser;

    fn component(folder: &str, dsl: &str) -> Component {
        Component {
            folder: folder.to_string(),
            meta: Some(ConnorFolderMeta::default()),
            spec: Some(SpecParser::parse_dsl(dsl, folder).unwrap()),
        }
    }

    fn external(file: &str, package: &str, path: &[&str], test: bool) -> ExternalRef {
        ExternalRef {
            from_file: file.to_string(),
            manager: "cargo".to_string(),
            package: package.to_string(),
            path: path.iter().map(|s| s.to_string()).collect(),
            from_test: test,
            line: 7,
        }
    }

    fn findings(
        root: &Path,
        components: &[Component],
        externals: Vec<ExternalRef>,
    ) -> Vec<(Code, String, usize)> {
        let folders: Vec<&str> = components.iter().map(|c| c.folder.as_str()).collect();
        let graph = ScipGraph {
            externals,
            ..ScipGraph::default()
        };
        let mut out: Vec<(Code, String, usize)> = PackageHelpers::targets(components)
            .into_iter()
            .chain(PackageHelpers::check(&PackageCheck {
                workspace_root: root,
                components,
                folders: &folders,
                graph: &graph,
                calls: &std::cell::OnceCell::new(),
            }))
            .map(|d| {
                (
                    d.code,
                    d.target.unwrap_or_default(),
                    d.line.unwrap_or_default(),
                )
            })
            .collect();
        out.sort();
        out
    }

    const ROOT: &str = "component .\neffect net = crate:reqwest, crate:std::net, npm:axios\neffect fs = crate:std::fs\n";

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("packages");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("web")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\"]\n[workspace.dependencies]\nb = { path = \"b\" }\nserde = \"1\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("a/Cargo.toml"),
            "[package]\nname = \"a\"\n[dependencies]\nb = { workspace = true }\nserde = { workspace = true }\nreqwest = \"0.12\"\nlocal = { path = \"../local\" }\n[dev-dependencies]\ntempfile = \"3\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("web/package.json"),
            r#"{"dependencies": {"react": "18", "shared": "workspace:*"}, "devDependencies": {"vite": "5"}}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn never_and_closed_lists_read_the_manifest() {
        let dir = repo();
        let components = [
            component(".", ROOT),
            component(
                "a",
                "component a\nuses crate:serde, crate:regex\nnever crate:reqwest\n",
            ),
            component("web", "component web\nuses npm:react\nnever npm:axios\n"),
        ];
        let found = findings(&dir, &components, Vec::new());
        assert_eq!(
            found,
            [
                (Code::C0021, "crate:reqwest".to_string(), 2),
                (Code::C0021, "crate:reqwest".to_string(), 3),
                (Code::C0022, "crate:regex".to_string(), 2),
            ],
            "workspace, path and dev entries do not count"
        );
    }

    #[test]
    fn code_references_count_without_a_manifest_and_test_code_does_not() {
        let dir = repo();
        let components = [
            component(".", ROOT),
            component("a", "component a\n"),
            component(
                "a/core",
                "component a/core\nuses crate:serde\nnever crate:std::process\n",
            ),
        ];
        let externals = vec![
            external("a/core/lib.rs", "serde", &["Serialize"], false),
            external("a/core/lib.rs", "std", &["process", "Command"], false),
            external("a/core/lib.rs", "std", &["string", "String"], false),
            external("a/core/lib.rs", "regex-lite", &["Regex"], false),
            external("a/core/lib.rs", "tempfile", &["tempdir"], true),
            external("a/lib.rs", "rand", &["random"], false),
        ];
        let found = findings(&dir, &components, externals);
        assert_eq!(
            found,
            [
                (Code::C0021, "crate:regex-lite".to_string(), 2),
                (Code::C0021, "crate:std::process".to_string(), 3),
            ]
        );
    }

    #[test]
    fn python_and_go_manifests_and_references() {
        let dir = crate::scope::TestRepo::new("packages-langs");
        for (path, body) in [
            (
                "py/pyproject.toml",
                "[project]\nname = \"py\"\ndependencies = [\"Requests[socks]>=2\", \"local @ file:///x\"]\n[project.optional-dependencies]\ntest = [\"pytest\"]\n",
            ),
            (
                "py/requirements.txt",
                "# pinned\nflask==3.0 ; python_version > \"3\"\n-r base.txt\n-e ./lib\n./wheel.whl\n",
            ),
            (
                "gosvc/go.mod",
                "module example.com/gosvc\n\ngo 1.22\n\nrequire github.com/pkg/errors v0.9.1\n\nrequire (\n\tgolang.org/x/sync v0.7.0 // indirect\n\texample.com/shared v0.0.0\n\tgithub.com/spf13/cobra v1.8.0\n)\n\nreplace example.com/shared => ../shared\n",
            ),
        ] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), body).unwrap();
        }
        let ext = |file: &str, manager: &str, package: &str| ExternalRef {
            manager: manager.to_string(),
            ..external(file, package, &[], false)
        };
        let components = [
            component(".", "component .\neffect net = pypi:requests, go:net\n"),
            component(
                "py",
                "component py\nuses pypi:requests, pypi:numpy\nnever effect net\n",
            ),
            component(
                "gosvc",
                "component gosvc\nuses go:github.com/pkg/errors\nnever go:os/exec\n",
            ),
        ];
        let externals = vec![
            ext("py/app.py", "python", "requests"),
            ext("py/app.py", "python", "python-stdlib"),
            ext("gosvc/main.go", "gomod", "fmt"),
            ext("gosvc/main.go", "gomod", "os/exec"),
        ];
        let found = findings(&dir, &components, externals);
        assert_eq!(
            found,
            [
                (Code::C0021, "go:github.com/spf13/cobra".to_string(), 2),
                (Code::C0021, "go:os/exec".to_string(), 3),
                (Code::C0021, "pypi:flask".to_string(), 2),
                (Code::C0022, "pypi:numpy".to_string(), 2),
                (Code::C0023, "effect:net".to_string(), 3),
            ],
            "indirect, local, optional, option lines and the standard libraries do not count"
        );
    }

    #[test]
    fn effects_none_and_never_effect() {
        let dir = repo();
        let components = [
            component(".", ROOT),
            component("a", "component a\n"),
            component("a/pure", "component a/pure\neffects none\n"),
            component("a/io", "component a/io\neffects fs\nnever effect net\n"),
            component("a/bad", "component a/bad\neffects disk\n"),
        ];
        let externals = vec![
            external("a/pure/lib.rs", "std", &["fs", "read"], false),
            external("a/io/lib.rs", "std", &["fs", "read"], false),
            external("a/io/lib.rs", "std", &["net", "TcpStream"], false),
        ];
        let found = findings(&dir, &components, externals);
        assert_eq!(
            found,
            [
                (Code::C0003, "disk".to_string(), 2),
                (Code::C0023, "effect:fs".to_string(), 2),
                (Code::C0023, "effect:net".to_string(), 3),
            ],
            "a manifest member (reqwest in `a`) only counts for `a` itself"
        );
    }
}
