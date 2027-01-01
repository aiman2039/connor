use std::collections::BTreeSet;

use super::expiry::AllowTail;
use super::holds::HoldsDraft;
use super::layers::LayerDraft;
use super::machine::{MachineBlock, MachineDraft};
use super::markdown::SpecMarkdown;
use super::{
    EffectRef, EffectsDecl, Endpoint, EntryPoint, Exposed, Flow, FlowEmit, FlowStep, FolderRef,
    Forbid, ForbidRule, Generated, Guard, HoldsTier, Machine, PackageRef, PackageRules, Required,
    RequiredTier, Requirement, Spec, SpecAllow, SpecError, StepKind,
};
use crate::scope::ScopeHelpers;

/// Parses spec DSL text. Collects every error instead of stopping at the first.
pub struct SpecParser {
    /// 1-based file line of the first DSL line (the `.connor.md` block offset).
    first_line: usize,
    /// 1-based file line of the `component` statement.
    component_line: usize,
    errors: Vec<SpecError>,
    component: Option<String>,
    purpose: Option<String>,
    uses: Vec<FolderRef>,
    never: Vec<FolderRef>,
    expose: Vec<Exposed>,
    generated: Vec<Generated>,
    forbids: Vec<Forbid>,
    allows: Vec<SpecAllow>,
    flows: Vec<Flow>,
    machines: Vec<MachineDraft>,
    /// Where indented lines go: the last `flow`, `machine` or `holds`.
    indented: Indented,
    /// `acyclic on|off`: the value and its line.
    acyclic: Option<(bool, usize)>,
    stability: Option<super::Stability>,
    packages: PackageRules,
    /// `layer`, `layers` and `tag` lines.
    layers: LayerDraft,
    requires: Vec<Required>,
    holds_tier: Option<RequiredTier>,
    entries: Vec<EntryPoint>,
    guards: Vec<Guard>,
    /// `shared`: its line.
    shared: Option<usize>,
    /// `icon <name>`.
    icon: Option<super::Named>,
    /// `holds` and `unverified` lines.
    statements: HoldsDraft,
}

/// The block that indented lines belong to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Indented {
    Flow,
    Machine,
    Holds,
}

impl SpecParser {
    /// Parses a `.connor.md` text: the DSL in its one ```` ```connor ```` block. Lines in the
    /// spec and in errors are lines of the whole file. `folder` is the repo-relative folder
    /// that holds the file; `component` must match it.
    pub fn parse(text: &str, folder: &str) -> Result<Spec, Vec<SpecError>> {
        let block = SpecMarkdown::block(text).map_err(|error| vec![error])?;
        Self::parse_lines(
            block.body.iter().map(String::as_str),
            block.first_line(),
            folder,
        )
    }

    /// The `purpose` of `<folder>/.connor.md`: the one source of a component's summary
    /// line. `None` when the file is missing, does not parse, or has no `purpose`.
    pub fn read_purpose(workspace_root: &std::path::Path, folder: &str) -> Option<String> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let text =
            std::fs::read_to_string(workspace_root.join(&folder).join(super::SPEC_FILE)).ok()?;
        Self::parse(&text, &folder)
            .ok()?
            .purpose
            .filter(|p| !p.trim().is_empty())
    }

    /// A component's summary line: the spec `purpose`, else the `.connor.jsonc` `oneLiner`.
    pub fn summary(
        workspace_root: &std::path::Path,
        folder: &str,
        one_liner: Option<&str>,
    ) -> Option<String> {
        Self::read_purpose(workspace_root, folder).or_else(|| {
            one_liner
                .filter(|o| !o.trim().is_empty())
                .map(str::to_string)
        })
    }

    /// Parses plain DSL text (no Markdown); lines start at 1.
    pub fn parse_dsl(text: &str, folder: &str) -> Result<Spec, Vec<SpecError>> {
        Self::parse_lines(text.lines(), 1, folder)
    }

    fn parse_lines<'a>(
        lines: impl Iterator<Item = &'a str>,
        first_line: usize,
        folder: &str,
    ) -> Result<Spec, Vec<SpecError>> {
        let mut parser = Self {
            first_line,
            component_line: first_line,
            errors: Vec::new(),
            component: None,
            purpose: None,
            uses: Vec::new(),
            never: Vec::new(),
            expose: Vec::new(),
            generated: Vec::new(),
            forbids: Vec::new(),
            allows: Vec::new(),
            flows: Vec::new(),
            machines: Vec::new(),
            indented: Indented::Flow,
            acyclic: None,
            stability: None,
            packages: PackageRules::default(),
            layers: LayerDraft::default(),
            requires: Vec::new(),
            holds_tier: None,
            entries: Vec::new(),
            guards: Vec::new(),
            shared: None,
            icon: None,
            statements: HoldsDraft::default(),
        };
        for (index, raw) in lines.enumerate() {
            parser.line(first_line + index, raw);
        }
        parser.finish(&ScopeHelpers::normalize_rel_folder(folder))
    }

    fn line(&mut self, line: usize, raw: &str) {
        let content = Self::strip_comment(raw);
        if content.trim().is_empty() {
            return;
        }
        let indent = content.len() - content.trim_start().len();
        let text = content.trim();
        if indent > 0 {
            match self.indented {
                Indented::Machine => self.machine_line(line, indent + 1, text),
                Indented::Flow => self.flow_line(line, indent + 1, text),
                Indented::Holds => {
                    if let Err(message) = self.statements.by_line(line, text) {
                        self.error(line, indent + 1, &message);
                    }
                }
            }
            return;
        }
        let (keyword, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim();
        let rest_col = indent + keyword.len() + 2;
        if self.component.is_none() && keyword != "component" {
            self.error(line, 1, "the first statement must be `component <folder>`");
            return;
        }
        match keyword {
            "component" if self.component.is_some() => self.error(line, 1, "`component` appears twice"),
            "component" => match Self::folder(rest) {
                Some(folder) => {
                    self.component = Some(folder);
                    self.component_line = line;
                }
                None => self.error(line, rest_col, "expected a folder after `component`"),
            },
            "purpose" => match Self::quoted(rest) {
                Some((text, tail)) if tail.trim().is_empty() => self.purpose = Some(text),
                _ => self.error(line, rest_col, "expected `purpose \"<text>\"`"),
            },
            "uses" => {
                if let Some(folders) = self.package_list(line, rest_col, rest, false) {
                    let refs = self.folder_list(line, rest_col, &folders);
                    self.uses.extend(refs);
                }
            }
            "never"
                if rest.starts_with("effect ")
                    || rest == "transitive effect"
                    || rest.starts_with("transitive effect ") =>
            {
                let transitive = rest.starts_with("transitive ");
                let names = rest
                    .trim_start_matches("transitive ")
                    .trim_start()
                    .trim_start_matches("effect");
                match PackageRules::effect_names(names) {
                    Some(names) if !names.is_empty() => self.packages.never_effects.extend(
                        names.into_iter().map(|name| EffectRef {
                            name,
                            line,
                            transitive,
                        }),
                    ),
                    _ => self.error(
                        line,
                        rest_col,
                        "expected `never effect <name>, <name>` or `never transitive effect <name>, <name>`",
                    ),
                }
            }
            "never" => {
                let (direct, list) = match rest.strip_prefix("direct ") {
                    Some(list) => (true, list.trim()),
                    None => (false, rest),
                };
                if direct && !PackageRules::split_list(list).0.is_empty() {
                    self.error(line, rest_col, "`never direct` takes folders, not packages");
                    return;
                }
                if let Some(folders) = self.package_list(line, rest_col, list, true) {
                    let refs = self.folder_list(line, rest_col, &folders);
                    self.never
                        .extend(refs.into_iter().map(|r| FolderRef { direct, ..r }));
                }
            }
            "effect" => match PackageRules::effect_set(rest, line) {
                Ok(set) => self.packages.effect_sets.push(set),
                Err(message) => self.error(line, rest_col, &message),
            },
            "effects" if self.packages.effects.is_some() => {
                self.error(line, 1, "`effects` appears twice");
            }
            "effects" => {
                let (transitive, list) = match rest.strip_prefix("transitive ") {
                    Some(list) => (true, list.trim()),
                    None => (false, rest),
                };
                match PackageRules::effect_names(list) {
                    Some(allowed) if list != super::packages::TRANSITIVE => {
                        self.packages.effects = Some(EffectsDecl {
                            allowed,
                            line,
                            transitive,
                        });
                    }
                    _ => self.error(
                        line,
                        rest_col,
                        "expected `effects [transitive] none` or `effects [transitive] <name>, <name>`",
                    ),
                }
            }
            "allow" => self.allow(line, rest_col, rest),
            keyword if HoldsDraft::owns(keyword) => {
                if keyword == "holds" {
                    self.indented = Indented::Holds;
                }
                if let Err(message) = self.statements.line(line, keyword, rest) {
                    self.error(line, rest_col, &message);
                }
            }
            keyword if LayerDraft::owns(keyword) => {
                if let Err(message) = self.layers.line(line, keyword, rest) {
                    self.error(line, rest_col, &message);
                }
            }
            "expose" => self.expose(line, rest_col, rest),
            "generated" => self.generated(line, rest_col, rest),
            "forbid" => match Forbid::parse_line(rest, line) {
                Ok(rules) => {
                    for forbid in rules {
                        if self.forbids.iter().any(|f| f.rule == forbid.rule) {
                            let rule = forbid.rule.text();
                            self.error(line, rest_col, &format!("`forbid {rule}` appears twice"));
                        } else {
                            self.forbids.push(forbid);
                        }
                    }
                }
                Err(message) => self.error(line, rest_col, &message),
            },
            "stability" => self.stability(line, rest_col, rest),
            "icon" if self.icon.is_some() => self.error(line, 1, "`icon` appears twice"),
            "icon" => match super::icons::check(rest) {
                None => {
                    self.icon = Some(super::Named {
                        name: rest.to_string(),
                        line,
                    });
                }
                Some(message) => self.error(line, rest_col, &message),
            },
            "shared" if self.shared.is_some() => self.error(line, 1, "`shared` appears twice"),
            "shared" if rest.is_empty() => self.shared = Some(line),
            "shared" => self.error(line, rest_col, "expected `shared` alone on its line"),
            "require" => self.require(line, rest_col, rest),
            "entry" => match Self::endpoint(rest) {
                Some(endpoint) if endpoint.symbol.is_some() => {
                    self.entries.push(EntryPoint { endpoint, line });
                }
                _ => self.error(line, rest_col, "expected `entry <folder>.<symbol>` (e.g. entry apps/cli.CheckCommand::execute)"),
            },
            "guard" => match Self::guard(rest, line) {
                Some(guard) => self.guards.push(guard),
                None => self.error(line, rest_col, "expected `guard <from> -> <sink> via <gate>` (each a `<folder>` or `<folder>.<symbol>`)"),
            },
            "acyclic" => match rest {
                "on" => self.acyclic = Some((true, line)),
                "off" => self.acyclic = Some((false, line)),
                _ => self.error(line, rest_col, "expected `acyclic on` or `acyclic off`"),
            },
            "flow" => match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [name] if Self::is_name(name) => {
                    self.indented = Indented::Flow;
                    self.flows.push(Flow {
                        name: (*name).to_string(),
                        line,
                        steps: Vec::new(),
                        emits: Vec::new(),
                    });
                }
                _ => self.error(line, rest_col, "expected `flow <name>` (letters, digits, `_`, `-`)"),
            },
            "machine" => match rest.split_whitespace().collect::<Vec<_>>().as_slice() {
                [name] if Self::is_name(name) => {
                    self.indented = Indented::Machine;
                    self.machines.push(MachineDraft::new(name, line));
                }
                _ => self.error(line, rest_col, "expected `machine <name>` (letters, digits, `_`, `-`)"),
            },
            other => self.error(
                line,
                1,
                &format!("unknown keyword `{other}`; expected component, purpose, uses, never, shared, icon, expose, generated, forbid, stability, layer, layers, tag, allow, require, entry, guard, acyclic, flow, machine, holds, or unverified"),
            ),
        }
    }

    /// An indented line: `[branch] <endpoint> -> <endpoint>`, `=>` for a type or value
    /// use, or `emits <endpoint>`.
    fn flow_line(&mut self, line: usize, column: usize, text: &str) {
        let Some(flow) = self.flows.last_mut() else {
            self.error(line, column, "indented line outside a `flow`");
            return;
        };
        if let Some(event) = text.strip_prefix("emits ") {
            match Self::endpoint(event) {
                Some(event) => flow.emits.push(FlowEmit { event, line }),
                None => self.error(line, column + 6, "expected `emits <folder>.<symbol>`"),
            }
            return;
        }
        let (branch, body) = match text.strip_prefix("branch ") {
            Some(rest) => (true, rest.trim()),
            None => (false, text),
        };
        let Some((arrow, at)) = Self::arrow(body) else {
            self.error(
                line,
                column,
                "expected a step `<from> -> <to>`, `<from> => <to>`, `branch <from> -> <to>` or `emits <folder>.<symbol>`",
            );
            return;
        };
        let kind = match arrow {
            "->" => StepKind::Call,
            "=>" => StepKind::TypeUse,
            _ => StepKind::Reach,
        };
        let (to_text, within) = match Self::within(&body[at + 2..]) {
            Ok(split) => split,
            Err(message) => {
                self.error(line, column, &message);
                return;
            }
        };
        if within.is_some() && kind != StepKind::Reach {
            self.error(line, column, "`within` belongs to a `~>` step");
            return;
        }
        match (Self::endpoint(&body[..at]), Self::endpoint(to_text)) {
            (Some(from), Some(to)) => flow.steps.push(FlowStep {
                from,
                to,
                kind,
                branch,
                within,
                line,
            }),
            _ => self.error(
                line,
                column,
                "expected `<folder>[.<symbol>] -> <folder>[.<symbol>]`",
            ),
        }
    }

    /// `<from> -> <sink> via <gate>` after `guard`.
    fn guard(rest: &str, line: usize) -> Option<Guard> {
        let (from, tail) = rest.split_once(" -> ")?;
        let (sink, gate) = tail.split_once(" via ")?;
        Some(Guard {
            from: Self::endpoint(from)?,
            sink: Self::endpoint(sink)?,
            gate: Self::endpoint(gate)?,
            line,
        })
    }

    /// Splits `<to> within <n>` into the endpoint text and `n` (1 to [`FlowStep::MAX_HOPS`]).
    fn within(text: &str) -> Result<(&str, Option<usize>), String> {
        let Some((to, count)) = text.split_once(" within ") else {
            return Ok((text, None));
        };
        match count.trim().parse::<usize>() {
            Ok(n) if (1..=FlowStep::MAX_HOPS).contains(&n) => Ok((to, Some(n))),
            _ => Err(format!(
                "expected `within <n>` with n from 1 to {}",
                FlowStep::MAX_HOPS
            )),
        }
    }

    /// The first step arrow in `text` and its byte offset.
    fn arrow(text: &str) -> Option<(&'static str, usize)> {
        ["->", "=>", "~>"]
            .into_iter()
            .filter_map(|arrow| text.find(arrow).map(|at| (arrow, at)))
            .min_by_key(|(_, at)| *at)
    }

    /// An indented line of a `machine` block.
    fn machine_line(&mut self, line: usize, column: usize, text: &str) {
        let Some(draft) = self.machines.last_mut() else {
            self.error(line, column, "indented line outside a `flow` or `machine`");
            return;
        };
        if let Err(message) = draft.line(line, text) {
            self.error(line, column, &message);
        }
    }

    /// A folder, a package (`crate:serde`) or an effect (`effect:net`).
    fn allow_target(text: &str) -> Option<String> {
        // `<rule>:<file or folder>` for a `forbid` finding (C0035).
        if let Some(rule) = ForbidRule::of_target(text) {
            let path = text.split_once(':').map_or("", |(_, path)| path);
            return Self::folder(path).map(|path| format!("{}:{path}", rule.text()));
        }
        if let Some(name) = text.strip_prefix("effect:") {
            let names = PackageRules::effect_names(name)?;
            return (names.len() == 1).then(|| text.to_string());
        }
        if PackageRef::looks_like(text) {
            return PackageRef::parse(text, 0).map(|p| p.text());
        }
        Self::folder(text)
    }

    fn allow(&mut self, line: usize, column: usize, rest: &str) {
        let mut parts = rest.splitn(3, char::is_whitespace);
        let (code, target, tail) = (
            parts.next(),
            parts.next(),
            parts.next().unwrap_or("").trim(),
        );
        let valid_code = code.is_some_and(|c| {
            c.len() == 5 && c.starts_with('C') && c[1..].chars().all(|d| d.is_ascii_digit())
        });
        let reason = tail
            .strip_prefix("reason")
            .and_then(|r| Self::quoted(r.trim()));
        match (valid_code, target.and_then(Self::allow_target), reason) {
            (true, Some(target), Some((reason, tail))) if !reason.trim().is_empty() => {
                match AllowTail::parse(tail) {
                    Ok(AllowTail { until, issue }) => self.allows.push(SpecAllow {
                        code: code.unwrap_or_default().to_string(),
                        target,
                        reason,
                        until,
                        issue,
                        line,
                    }),
                    Err(message) => self.error(line, column, &message),
                }
            }
            _ => self.error(line, column, "expected `allow <code> <target> reason \"<why>\" [until YYYY-MM-DD] [issue #<number>]` (e.g. allow C0004 db/users reason \"migration\" until 2027-01-31)"),
        }
    }

    /// `require <rule>`: root only, each rule once. `require holds property|proof` is
    /// valid in any component, once.
    fn require(&mut self, line: usize, column: usize, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        if let ["holds", tier] = words.as_slice()
            && let Some(tier) = [HoldsTier::Property, HoldsTier::Proof]
                .into_iter()
                .find(|t| t.text() == *tier)
        {
            if self.holds_tier.is_some() {
                self.error(line, 1, "`require holds <tier>` appears twice");
            } else {
                self.holds_tier = Some(RequiredTier { tier, line });
            }
            return;
        }
        let Some(rule) = Requirement::ALL
            .into_iter()
            .find(|r| r.text().split(' ').eq(words.iter().copied()))
        else {
            let rules: Vec<String> = Requirement::ALL
                .iter()
                .map(|r| format!("`require {}`", r.text()))
                .chain(["`require holds property`, `require holds proof`".to_string()])
                .collect();
            self.error(
                line,
                column,
                &format!("expected one of {}", rules.join(", ")),
            );
            return;
        };
        if self.requires.iter().any(|r| r.rule == rule) {
            self.error(line, 1, &format!("`require {}` appears twice", rule.text()));
            return;
        }
        self.requires.push(Required { rule, line });
    }

    /// `stability stable|unstable`, at most once.
    fn stability(&mut self, line: usize, column: usize, rest: &str) {
        let value = match rest {
            "stable" => super::Stability::Stable,
            "unstable" => super::Stability::Unstable,
            _ => {
                self.error(
                    line,
                    column,
                    "expected `stability stable` or `stability unstable`",
                );
                return;
            }
        };
        if self.stability.replace(value).is_some() {
            self.error(line, 1, "`stability` appears twice");
        }
    }

    /// `expose <name>, <name>`: symbol names, `::`-qualified for a member.
    fn expose(&mut self, line: usize, column: usize, rest: &str) {
        let names: Option<Vec<&str>> = rest
            .split(',')
            .map(str::trim)
            .map(|name| name.split("::").all(Self::is_name).then_some(name))
            .collect();
        let Some(names) = names else {
            self.error(
                line,
                column,
                "expected `expose <name>, <name>` (a symbol, `Type` or `Type::method`)",
            );
            return;
        };
        for name in names {
            if self.expose.iter().any(|e| e.name == name) {
                self.error(line, column, &format!("`expose {name}` appears twice"));
                continue;
            }
            self.expose.push(Exposed {
                name: name.to_string(),
                line,
            });
        }
    }

    /// `generated <name>, <name> by "<what makes them>"`: names as `expose` writes them.
    fn generated(&mut self, line: usize, column: usize, rest: &str) {
        const USAGE: &str = "expected `generated <name>, <name> by \"<what makes them>\"` (a symbol, `Type` or `Type::method`)";
        let parsed = rest.split_once(" by ").and_then(|(names, by)| {
            let names: Option<Vec<&str>> = names
                .split(',')
                .map(str::trim)
                .map(|name| name.split("::").all(Self::is_name).then_some(name))
                .collect();
            let (by, tail) = Self::quoted(by.trim())?;
            (tail.trim().is_empty() && !by.trim().is_empty()).then_some((names?, by))
        });
        let Some((names, by)) = parsed else {
            self.error(line, column, USAGE);
            return;
        };
        for name in names {
            if self.generated.iter().any(|g| g.name == name) {
                self.error(line, column, &format!("`generated {name}` appears twice"));
                continue;
            }
            self.generated.push(Generated {
                name: name.to_string(),
                by: by.clone(),
                line,
            });
        }
    }

    /// Takes the `crate:` / `npm:` entries of a `uses` (`never`: `forbid`) list into the
    /// package rules and returns the folder entries left. A `uses` entry names a whole
    /// package; a `never` entry may name a module (`crate:std::process`).
    fn package_list(
        &mut self,
        line: usize,
        column: usize,
        rest: &str,
        forbid: bool,
    ) -> Option<String> {
        let (packages, folders) = PackageRules::split_list(rest);
        for text in packages {
            match PackageRef::parse(text, line) {
                Some(package) if forbid => self.packages.never.push(package),
                Some(package) if package.path.is_empty() => self.packages.uses.push(package),
                Some(_) => self.error(line, column, "`uses` names a whole package, without `::`"),
                None => self.error(
                    line,
                    column,
                    &format!("`{text}` is not a package; write `crate:<name>`, `npm:<name>`, `pypi:<name>` or `go:<module path>`"),
                ),
            }
        }
        folders
    }

    fn folder_list(&mut self, line: usize, column: usize, rest: &str) -> Vec<FolderRef> {
        let mut refs = Vec::new();
        for item in rest.split(',') {
            let Some(folder) = Self::folder(item.trim()) else {
                self.error(line, column, "expected a comma-separated list of folders");
                return Vec::new();
            };
            refs.push(FolderRef {
                folder,
                line,
                direct: false,
            });
        }
        refs
    }

    fn finish(mut self, folder: &str) -> Result<Spec, Vec<SpecError>> {
        let Some(component) = self.component.clone() else {
            self.error(self.first_line, 1, "missing `component <folder>`");
            return Err(self.errors);
        };
        if component != folder {
            self.error(
                self.component_line,
                1,
                &format!("`component {component}` does not match the file's folder `{folder}`"),
            );
        }
        for r in self.uses.iter().chain(&self.never) {
            if r.folder == component {
                self.errors.push(SpecError {
                    line: r.line,
                    column: 1,
                    message: format!("`{}` is the component itself", r.folder),
                });
            }
        }
        let uses: BTreeSet<&str> = self.uses.iter().map(|r| r.folder.as_str()).collect();
        let clashes: Vec<SpecError> = self
            .never
            .iter()
            .filter(|r| uses.contains(r.folder.as_str()))
            .map(|r| SpecError {
                line: r.line,
                column: 1,
                message: format!("`{}` is in both `uses` and `never`", r.folder),
            })
            .collect();
        self.errors.extend(clashes);
        if let Some((_, line)) = self.acyclic
            && component != "."
        {
            self.error(line, 1, "`acyclic` is only valid in the root component");
        }
        if component != "." {
            let lines: Vec<usize> = self.requires.iter().map(|r| r.line).collect();
            for line in lines {
                self.error(line, 1, "`require` is only valid in the root component");
            }
        }
        for (line, message) in self.layers.errors(&component) {
            self.error(line, 1, &message);
        }
        let mut names = BTreeSet::new();
        let duplicates: Vec<SpecError> = self
            .flows
            .iter()
            .filter(|f| !names.insert(f.name.clone()))
            .map(|f| SpecError {
                line: f.line,
                column: 1,
                message: format!("flow `{}` is defined twice", f.name),
            })
            .collect();
        self.errors.extend(duplicates);
        for (line, message) in self.packages.problems(&component) {
            self.error(line, 1, &message);
        }
        let (machines, compositions) = self.finish_machines();
        if self.errors.is_empty() {
            Ok(Spec {
                component,
                purpose: self.purpose,
                uses: self.uses,
                never: self.never,
                expose: self.expose,
                generated: self.generated,
                forbids: self.forbids,
                allows: self.allows,
                flows: self.flows,
                machines,
                compositions,
                acyclic: self.acyclic.is_none_or(|(on, _)| on),
                stability: self.stability.unwrap_or_default(),
                packages: self.packages,
                layer: self.layers.layer,
                tags: self.layers.tags,
                layers: self.layers.layers,
                tag_rules: self.layers.tag_rules,
                requires: self.requires,
                holds_tier: self.holds_tier,
                entries: self.entries,
                guards: self.guards,
                shared: self.shared,
                icon: self.icon,
                holds: self.statements.holds,
                unverified: self.statements.unverified,
            })
        } else {
            self.errors.sort_by_key(|e| (e.line, e.column));
            Err(self.errors)
        }
    }

    /// Validates each machine and composition; a name used twice is an error.
    fn finish_machines(&mut self) -> (Vec<Machine>, Vec<super::Composition>) {
        let mut names = BTreeSet::new();
        let mut machines = Vec::new();
        let mut compositions = Vec::new();
        for draft in std::mem::take(&mut self.machines) {
            if !names.insert(draft.name.clone()) {
                self.error(
                    draft.line,
                    1,
                    &format!("machine `{}` is defined twice", draft.name),
                );
                continue;
            }
            match draft.finish() {
                Ok(MachineBlock::Machine(machine)) => machines.push(machine),
                Ok(MachineBlock::Composition(composition)) => compositions.push(composition),
                Err(errors) => self.errors.extend(errors),
            }
        }
        (machines, compositions)
    }

    fn error(&mut self, line: usize, column: usize, message: &str) {
        self.errors.push(SpecError {
            line,
            column,
            message: message.to_string(),
        });
    }

    /// Text before a `#` that is not inside quotes.
    pub(super) fn strip_comment(raw: &str) -> &str {
        let mut in_quotes = false;
        let mut escaped = false;
        for (i, c) in raw.char_indices() {
            match c {
                '\\' if in_quotes => escaped = !escaped,
                '"' if !escaped => in_quotes = !in_quotes,
                // `issue #123` names an issue; any other `#` starts a comment.
                '#' if !in_quotes && !Self::issue_number(raw, i) => return &raw[..i],
                _ => escaped = false,
            }
            if c != '\\' {
                escaped = false;
            }
        }
        raw
    }

    /// True when the `#` at byte `at` follows `issue ` and starts a number.
    fn issue_number(raw: &str, at: usize) -> bool {
        let before = raw[..at].trim_end();
        before.len() < at
            && before
                .strip_suffix("issue")
                .is_some_and(|b| b.is_empty() || b.ends_with(char::is_whitespace))
            && raw[at + 1..].starts_with(|c: char| c.is_ascii_digit())
    }

    /// A `"…"` string (with `\"` and `\\`) and the text after it.
    pub(super) fn quoted(text: &str) -> Option<(String, &str)> {
        let body = text.strip_prefix('"')?;
        let mut out = String::new();
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => out.push(chars.next()?.1),
                '"' => return Some((out, &body[i + 1..])),
                other => out.push(other),
            }
        }
        None
    }

    /// A repo-relative folder: `.` or segments of letters, digits and the route-folder
    /// characters `.`, `_`, `-`, `(`, `)`, `[`, `]`, `@`, `$`, `+`.
    /// Characters of the DSL (comma, `#`, whitespace, `:`, `=`, `|`, `<`, `>`) are not
    /// allowed, so a folder never reads as syntax.
    pub(super) fn folder(text: &str) -> Option<String> {
        // Empty text would normalize to `.` (the root); it is never a folder here.
        if text.trim().is_empty() {
            return None;
        }
        let folder = ScopeHelpers::normalize_rel_folder(text);
        let ok = folder == "."
            || folder.split('/').all(|seg| {
                !seg.is_empty()
                    && seg != "."
                    && seg != ".."
                    && seg.chars().all(|c| {
                        c.is_ascii_alphanumeric() || "._-()[]@$+".contains(c)
                    })
            });
        ok.then_some(folder)
    }

    /// True when `text` is a valid `uses` / `never` / `allow` target.
    pub fn folder_is_valid(text: &str) -> bool {
        Self::folder(text).is_some()
    }

    /// `folder` or `folder.symbol`; the symbol is after the last `.` of the last segment
    /// and may be qualified (`Type::method`). A last segment whose `.` names no symbol
    /// (`[...slug]`, `[[...slug]]`, `(.)photo`) is a folder alone.
    pub(super) fn endpoint(text: &str) -> Option<Endpoint> {
        let text = text.trim();
        let last_slash = text.rfind('/').map_or(0, |i| i + 1);
        if let Some(dot) = text[last_slash..].rfind('.').filter(|_| text != ".") {
            let dot = last_slash + dot;
            let folder = if dot == 0 { "." } else { &text[..dot] };
            let symbol = &text[dot + 1..];
            if symbol.split("::").all(Self::is_name) {
                if let Some(folder) = Self::folder(folder) {
                    return Some(Endpoint {
                        folder,
                        symbol: Some(symbol.to_string()),
                    });
                }
            }
        }
        Some(Endpoint {
            folder: Self::folder(text)?,
            symbol: None,
        })
    }

    pub(super) fn is_name(text: &str) -> bool {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"# CLI component
component apps/cli
purpose "connor check and \"chat\""   # trailing comment
uses apps/backend, apps/backend/src/check
never apps/frontend
allow C0004 apps/backend/src/llm reason "migration until v2"
flow check
  apps/cli.execute -> apps/backend/src/check.run
  branch apps/cli.execute => apps/backend/src/scip.ScipGraph
  apps/backend/src/check -> apps/backend/src/scip
  emits apps/backend/src/check.CheckReport
flow chat
  .main -> apps/cli
"#;

    #[test]
    fn parses_the_full_grammar() {
        let spec = SpecParser::parse_dsl(FULL, "apps/cli").unwrap();
        assert_eq!(spec.component, "apps/cli");
        assert_eq!(spec.purpose.as_deref(), Some("connor check and \"chat\""));
        let uses: Vec<&str> = spec.uses.iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(uses, ["apps/backend", "apps/backend/src/check"]);
        assert_eq!(spec.never[0].folder, "apps/frontend");
        assert_eq!(spec.allows[0].code, "C0004");
        assert_eq!(spec.allows[0].reason, "migration until v2");
        let check = &spec.flows[0];
        assert_eq!((check.name.as_str(), check.line), ("check", 7));
        assert_eq!(
            check.steps[0].from,
            Endpoint {
                folder: "apps/cli".to_string(),
                symbol: Some("execute".to_string())
            }
        );
        assert_eq!(check.steps[0].kind, StepKind::Call);
        assert!(!check.steps[0].branch);
        assert_eq!(check.steps[1].kind, StepKind::TypeUse);
        assert!(check.steps[1].branch);
        assert_eq!(
            check.steps[2].to,
            Endpoint {
                folder: "apps/backend/src/scip".to_string(),
                symbol: None
            }
        );
        assert_eq!(check.emits[0].event.symbol.as_deref(), Some("CheckReport"));
        assert_eq!(
            spec.flows[1].steps[0].from,
            Endpoint {
                folder: ".".to_string(),
                symbol: Some("main".to_string())
            }
        );
    }

    #[test]
    fn step_arrows_and_qualified_symbols() {
        let spec = SpecParser::parse_dsl(
            "component a\nflow f\n  a.Type::method -> a/b-c.run\n  a/b-c.run => a.Type\n",
            "a",
        )
        .unwrap();
        assert_eq!(
            spec.flows[0].steps[0].from.symbol.as_deref(),
            Some("Type::method")
        );
        assert_eq!(spec.flows[0].steps[0].to.folder, "a/b-c");
        assert_eq!(spec.flows[0].steps[1].kind, StepKind::TypeUse);
        let spec = SpecParser::parse_dsl(
            "component a\nflow f\n  a.x ~> a.y\n  a.y ~> a.z within 2\n",
            "a",
        )
        .unwrap();
        let steps = &spec.flows[0].steps;
        assert_eq!(steps[0].kind, StepKind::Reach);
        assert_eq!((steps[0].within, steps[0].max_hops()), (None, 4));
        assert_eq!((steps[1].within, steps[1].max_hops()), (Some(2), 2));
        assert_eq!(steps[1].to.symbol.as_deref(), Some("z"));
        assert_eq!(steps[1].text(), "a.y ~> a.z within 2");
        for bad in [
            "a.x ~> a.y within 0",
            "a.x ~> a.y within 9",
            "a.x -> a.y within 2",
        ] {
            let text = format!("component a\nflow f\n  {bad}\n");
            let errors = SpecParser::parse_dsl(&text, "a").unwrap_err();
            assert!(errors[0].message.contains("within"), "{bad}: {errors:?}");
        }
        let errors = SpecParser::parse_dsl("component a\nflow f\n  a.x::9 -> a.y::\n", "a");
        assert!(errors.is_err(), "empty segment is rejected");
    }

    #[test]
    fn shared_is_a_bare_line_written_once() {
        let parse = |body: &str| SpecParser::parse_dsl(&format!("component a\n{body}\n"), "a");
        assert_eq!(parse("").unwrap().shared, None);
        assert_eq!(parse("purpose \"P\"\nshared").unwrap().shared, Some(3));
        let errors = parse("shared\nshared").unwrap_err();
        assert_eq!(errors[0].message, "`shared` appears twice");
        let errors = parse("shared yes").unwrap_err();
        assert_eq!(errors[0].message, "expected `shared` alone on its line");
    }

    #[test]
    fn icon_is_one_known_name_written_once() {
        let parse = |body: &str| SpecParser::parse_dsl(&format!("component a\n{body}\n"), "a");
        assert_eq!(parse("").unwrap().icon, None);
        let icon = parse("icon database").unwrap().icon.unwrap();
        assert_eq!((icon.name.as_str(), icon.line), ("database", 2));
        let errors = parse("icon database\nicon server").unwrap_err();
        assert_eq!(errors[0].message, "`icon` appears twice");
        let errors = parse("icon spaceship").unwrap_err();
        assert!(
            errors[0]
                .message
                .starts_with("unknown icon `spaceship`; one of:"),
            "{errors:?}"
        );
    }

    #[test]
    fn stability_is_stable_unless_written() {
        use crate::spec::Stability;
        let parse = |body: &str| SpecParser::parse_dsl(&format!("component a\n{body}\n"), "a");
        assert_eq!(parse("").unwrap().stability, Stability::Stable);
        assert_eq!(
            parse("stability stable").unwrap().stability,
            Stability::Stable
        );
        assert_eq!(
            parse("stability unstable").unwrap().stability,
            Stability::Unstable
        );
        let errors = parse("stability beta").unwrap_err();
        assert_eq!(
            errors[0].message,
            "expected `stability stable` or `stability unstable`"
        );
        let errors = parse("stability stable\nstability unstable").unwrap_err();
        assert_eq!(errors[0].message, "`stability` appears twice");
    }

    #[test]
    fn expose_lists_symbol_names() {
        let spec =
            SpecParser::parse_dsl("component a\nexpose run, Config\nexpose Store::open\n", "a")
                .unwrap();
        let names: Vec<(&str, usize)> = spec
            .expose
            .iter()
            .map(|e| (e.name.as_str(), e.line))
            .collect();
        assert_eq!(names, [("run", 2), ("Config", 2), ("Store::open", 3)]);
        assert!(
            SpecParser::parse_dsl("component a\n", "a")
                .unwrap()
                .expose
                .is_empty()
        );
        for bad in [
            "expose",
            "expose a,",
            "expose a.b",
            "expose A::",
            "expose a b",
        ] {
            let errors = SpecParser::parse_dsl(&format!("component a\n{bad}\n"), "a").unwrap_err();
            assert!(
                errors[0].message.starts_with("expected `expose"),
                "{bad}: {errors:?}"
            );
        }
        let errors =
            SpecParser::parse_dsl("component a\nexpose run\nexpose run\n", "a").unwrap_err();
        assert_eq!(errors[0].message, "`expose run` appears twice");
    }

    #[test]
    fn generated_lists_names_and_what_makes_them() {
        let spec = SpecParser::parse_dsl(
            "component a\ngenerated Greeter::say_hello, HelloRequest by \"tonic-build (build.rs)\"\n",
            "a",
        )
        .unwrap();
        let names: Vec<(&str, &str, usize)> = spec
            .generated
            .iter()
            .map(|g| (g.name.as_str(), g.by.as_str(), g.line))
            .collect();
        assert_eq!(
            names,
            [
                ("Greeter::say_hello", "tonic-build (build.rs)", 2),
                ("HelloRequest", "tonic-build (build.rs)", 2)
            ]
        );
        assert!(
            spec.generated_for("HelloRequest::new").is_some(),
            "a type covers its members"
        );
        assert!(spec.generated_for("HelloRequestX").is_none());
        assert!(spec.generated_for("Greeter").is_none());
        for bad in [
            "generated a",
            "generated a by",
            "generated a by \"\"",
            "generated a by build",
            "generated a.b by \"x\"",
            "generated a by \"x\" extra",
        ] {
            let errors = SpecParser::parse_dsl(&format!("component a\n{bad}\n"), "a").unwrap_err();
            assert!(
                errors[0].message.starts_with("expected `generated"),
                "{bad}: {errors:?}"
            );
        }
        let errors = SpecParser::parse_dsl(
            "component a\ngenerated f by \"x\"\ngenerated f by \"y\"\n",
            "a",
        )
        .unwrap_err();
        assert_eq!(errors[0].message, "`generated f` appears twice");
    }

    #[test]
    fn package_and_effect_rules() {
        let spec = SpecParser::parse_dsl(
            "component .\nuses a, crate:serde, npm:@xyflow/react\nnever crate:std::process, b\nnever effect net\neffects fs\neffect net = crate:reqwest, crate:std::net\nallow C0021 crate:std::process reason \"r\"\nallow C0023 effect:net reason \"r\"\n",
            ".",
        )
        .unwrap();
        let rules = &spec.packages;
        let texts = |refs: &[crate::spec::PackageRef]| -> Vec<String> {
            refs.iter().map(|p| p.text()).collect()
        };
        assert_eq!(texts(&rules.uses), ["crate:serde", "npm:@xyflow/react"]);
        assert_eq!(texts(&rules.never), ["crate:std::process"]);
        assert_eq!(spec.uses[0].folder, "a");
        assert_eq!(spec.never[0].folder, "b");
        assert_eq!(rules.never_effects[0].name, "net");
        assert_eq!(rules.effects.as_ref().unwrap().allowed, ["fs"]);
        assert_eq!(rules.effect_sets[0].members.len(), 2);
        assert_eq!(spec.allows[0].target, "crate:std::process");
        assert_eq!(spec.allows[1].target, "effect:net");
        let errors = |dsl: &str, folder: &str| {
            SpecParser::parse_dsl(dsl, folder)
                .unwrap_err()
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
        };
        assert!(errors("component a\neffect net = crate:x\n", "a")[0].contains("root"));
        assert!(errors("component a\nuses crate:std::fs\n", "a")[0].contains("whole package"));
        assert!(errors("component a\nuses crate:x\nnever crate:x\n", "a")[0].contains("both"));
        assert!(errors("component a\nnever direct crate:x\n", "a")[0].contains("direct"));
        assert!(errors("component a\nuses pip:x\n", "a")[0].contains("folders"));
        assert!(errors("component a\nuses crate:x,\n", "a")[0].contains("folders"));
        assert!(errors("component a\neffects none\neffects fs\n", "a")[0].contains("twice"));
        // #687: `transitive` makes an effect rule follow calls into other components.
        let spec = SpecParser::parse_dsl(
            "component a\nnever transitive effect net, fs\nnever effect db\neffects transitive process\n",
            "a",
        )
        .unwrap();
        let never: Vec<(&str, bool)> = spec
            .packages
            .never_effects
            .iter()
            .map(|e| (e.name.as_str(), e.transitive))
            .collect();
        assert_eq!(never, [("net", true), ("fs", true), ("db", false)]);
        let effects = spec.packages.effects.as_ref().unwrap();
        assert_eq!(
            (effects.allowed.as_slice(), effects.transitive),
            (&["process".to_string()][..], true)
        );
        assert!(!rules.effects.as_ref().unwrap().transitive);
        assert!(errors("component a\neffects transitive\n", "a")[0].contains("transitive"));
        assert!(errors("component a\nnever transitive effect\n", "a")[0].contains("transitive"));
        assert!(errors("component .\neffect transitive = crate:x\n", ".")[0].contains("keyword"));
    }

    #[test]
    fn guard_names_three_ends() {
        let spec = SpecParser::parse_dsl(
            "component a\nguard a.Api::handle -> b.spawn via b/sandbox\n",
            "a",
        )
        .unwrap();
        let guard = &spec.guards[0];
        assert_eq!(guard.line, 2);
        assert_eq!(guard.text(), "a.Api::handle -> b.spawn via b/sandbox");
        assert_eq!(guard.gate.symbol, None);
        let bad = SpecParser::parse_dsl("component a\nguard a -> b\n", "a").unwrap_err();
        assert!(bad[0].message.contains("via"), "{bad:?}");
    }

    #[test]
    fn errors_have_lines_and_are_all_reported() {
        let text =
            "component a\nuses b,\nflwo x\n  a -> b\nallow C04 b reason \"r\"\npurpose unquoted\n";
        let errors = SpecParser::parse_dsl(text, "a").unwrap_err();
        let lines: Vec<usize> = errors.iter().map(|e| e.line).collect();
        assert_eq!(lines, [2, 3, 4, 5, 6], "{errors:?}");
        assert!(errors[1].message.contains("unknown keyword `flwo`"));
        assert!(errors[2].message.contains("outside a `flow`"));
    }

    #[test]
    fn validation_errors() {
        let errors =
            SpecParser::parse_dsl("component a\nuses b, a\nnever b\nflow f\nflow f\n", "x")
                .unwrap_err();
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "`component a` does not match the file's folder `x`",
                "`a` is the component itself",
                "`b` is in both `uses` and `never`",
                "flow `f` is defined twice",
            ]
        );
    }

    #[test]
    fn acyclic_is_root_only_and_on_by_default() {
        assert!(SpecParser::parse_dsl("component .\n", ".").unwrap().acyclic);
        assert!(
            !SpecParser::parse_dsl("component .\nacyclic off\n", ".")
                .unwrap()
                .acyclic
        );
        assert!(
            SpecParser::parse_dsl("component .\nacyclic on\n", ".")
                .unwrap()
                .acyclic
        );
        let errors = SpecParser::parse_dsl("component a\nacyclic off\n", "a").unwrap_err();
        assert_eq!(
            errors[0].message,
            "`acyclic` is only valid in the root component"
        );
        let errors = SpecParser::parse_dsl("component .\nacyclic maybe\n", ".").unwrap_err();
        assert_eq!(errors[0].message, "expected `acyclic on` or `acyclic off`");
    }

    #[test]
    fn allow_takes_until_and_issue_and_issue_numbers_are_not_comments() {
        let spec = SpecParser::parse_dsl(
            "component a\nallow C0004 b reason \"m # x\" until 2027-01-31 issue #123  # why\nallow C0004 c reason \"r\" issue https://x.org/1\n",
            "a",
        )
        .unwrap();
        assert_eq!(spec.allows[0].reason, "m # x");
        assert_eq!(spec.allows[0].until.as_deref(), Some("2027-01-31"));
        assert_eq!(spec.allows[0].issue.as_deref(), Some("#123"));
        assert_eq!(spec.allows[1].until, None);
        assert_eq!(spec.allows[1].issue.as_deref(), Some("https://x.org/1"));
        let errors = SpecParser::parse_dsl(
            "component a\nallow C0004 b reason \"r\" until 2027-02-30\n",
            "a",
        )
        .unwrap_err();
        assert_eq!(
            errors[0].message,
            "`until 2027-02-30` is not a date; write `until YYYY-MM-DD`"
        );
    }

    #[test]
    fn require_is_root_only_and_known() {
        let spec = SpecParser::parse_dsl("component .\nrequire allow until\n", ".").unwrap();
        assert_eq!(spec.requires[0].rule, Requirement::AllowUntil);
        let errors = SpecParser::parse_dsl("component a\nrequire allow until\n", "a").unwrap_err();
        assert_eq!(
            errors[0].message,
            "`require` is only valid in the root component"
        );
        let errors = SpecParser::parse_dsl("component .\nrequire tests\n", ".").unwrap_err();
        assert!(
            errors[0]
                .message
                .starts_with("expected one of `require allow until`, `require reviewed`"),
            "{}",
            errors[0].message
        );
        let spec = SpecParser::parse_dsl(
            "component .\nrequire flows for entries\nrequire boundary\nrequire layer\nrequire expose\nrequire effects\nrequire holds\n",
            ".",
        )
        .unwrap();
        let rules: Vec<Requirement> = spec.requires.iter().map(|r| r.rule).collect();
        assert_eq!(rules, Requirement::ALL[2..]);
        let spec = SpecParser::parse_dsl("component .\nrequire reviewed\n", ".").unwrap();
        assert_eq!(spec.requires[0].rule, Requirement::Reviewed);
        let errors = SpecParser::parse_dsl(
            "component .\nrequire allow until\nrequire allow until\n",
            ".",
        )
        .unwrap_err();
        assert_eq!(errors[0].message, "`require allow until` appears twice");
    }

    #[test]
    fn require_holds_tier_is_valid_in_any_component_once() {
        let spec = SpecParser::parse_dsl("component a\nrequire holds proof\n", "a").unwrap();
        let required = spec.holds_tier.unwrap();
        assert_eq!((required.tier, required.line), (HoldsTier::Proof, 2));
        assert!(spec.requires.is_empty());
        let spec =
            SpecParser::parse_dsl("component .\nrequire holds\nrequire holds property\n", ".")
                .unwrap();
        assert_eq!(spec.requires[0].rule, Requirement::Holds);
        assert_eq!(spec.holds_tier.unwrap().tier, HoldsTier::Property);
        let errors = SpecParser::parse_dsl(
            "component a\nrequire holds property\nrequire holds proof\n",
            "a",
        )
        .unwrap_err();
        assert_eq!(errors[0].message, "`require holds <tier>` appears twice");
        let errors =
            SpecParser::parse_dsl("component a\nrequire holds example\n", "a").unwrap_err();
        assert!(
            errors.iter().any(|e| e
                .message
                .contains("`require holds property`, `require holds proof`")),
            "{errors:?}"
        );
    }

    #[test]
    fn entry_names_one_symbol() {
        let spec =
            SpecParser::parse_dsl("component apps/cli\nentry apps/cli.Cli::run\n", "apps/cli")
                .unwrap();
        assert_eq!(spec.entries[0].endpoint.text(), "apps/cli.Cli::run");
        assert_eq!(spec.entries[0].line, 2);
        let errors =
            SpecParser::parse_dsl("component apps/cli\nentry apps/cli\n", "apps/cli").unwrap_err();
        assert!(
            errors[0]
                .message
                .starts_with("expected `entry <folder>.<symbol>`")
        );
    }

    #[test]
    fn never_direct_marks_each_folder_and_a_plain_list_is_unchanged() {
        let spec = SpecParser::parse_dsl("component a\nnever direct b, c\nnever d\n", "a").unwrap();
        let never: Vec<(&str, bool)> = spec
            .never
            .iter()
            .map(|r| (r.folder.as_str(), r.direct))
            .collect();
        assert_eq!(never, [("b", true), ("c", true), ("d", false)]);
        // A folder named `direct` stays a folder; only `direct <list>` is the opt-out.
        let spec = SpecParser::parse_dsl("component a\nnever direct, b\n", "a").unwrap();
        assert_eq!(spec.never[0].folder, "direct");
        assert!(!spec.never[0].direct);
        assert!(SpecParser::parse_dsl("component a\nnever direct\n", "a").is_ok());
    }

    #[test]
    fn markdown_lines_are_file_lines() {
        let text =
            "# A\n\nWhy `a` exists.\n\n```connor\n# comment\ncomponent a\nuses b\nflwo x\n```\n";
        let errors = SpecParser::parse(text, "a").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, 9);
        let spec = SpecParser::parse(&text.replace("flwo x\n", ""), "a").unwrap();
        assert_eq!(spec.uses[0].line, 8);
        let wrong = SpecParser::parse(&text.replace("flwo x\n", ""), "z").unwrap_err();
        assert_eq!(wrong[0].line, 7);
        let none = SpecParser::parse("component a\n", "a").unwrap_err();
        assert!(none[0].message.starts_with("no ```connor block"));
    }

    #[test]
    fn component_must_come_first_and_folders_are_safe() {
        assert!(SpecParser::parse_dsl("uses a\ncomponent b\n", "b").is_err());
        assert!(SpecParser::parse_dsl("", ".").is_err());
        let errors = SpecParser::parse_dsl("component .\nuses ../outside\n", ".").unwrap_err();
        assert!(
            errors[0]
                .message
                .contains("comma-separated list of folders")
        );
        assert!(SpecParser::parse_dsl("component .\nuses a/b-c_d.e\n", ".").is_ok());
    }

    #[test]
    fn route_folders_parse_in_lists_and_endpoints() {
        let text = concat!(
            "component web/src/routes/(auth)\n",
            "uses web/src/routes/(errors), web/src/routes/[...slug], web/src/routes/@modal\n",
            "never web/src/routes/$id\n",
            "entry web/src/routes/(auth).AuthPage::render\n",
            "flow sign_in\n",
            "  web/src/routes/(auth) -> web/src/routes/[...slug].Loader\n",
            "  web/src/routes/[[...slug]] -> web/src/routes/(.)photo\n",
            "holds \"a\"\n",
            "  by web/src/routes/(auth).tests::keeps_x\n",
        );
        let spec = SpecParser::parse_dsl(text, "web/src/routes/(auth)").unwrap();
        let uses: Vec<&str> = spec.uses.iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(
            uses,
            [
                "web/src/routes/(errors)",
                "web/src/routes/[...slug]",
                "web/src/routes/@modal"
            ]
        );
        assert_eq!(spec.never[0].folder, "web/src/routes/$id");
        assert_eq!(
            spec.entries[0].endpoint.text(),
            "web/src/routes/(auth).AuthPage::render"
        );
        let steps = &spec.flows[0].steps;
        assert_eq!(steps[0].from.folder, "web/src/routes/(auth)");
        assert_eq!(steps[0].from.symbol, None);
        assert_eq!(steps[0].to.folder, "web/src/routes/[...slug]");
        assert_eq!(steps[0].to.symbol.as_deref(), Some("Loader"));
        assert_eq!(steps[1].from.folder, "web/src/routes/[[...slug]]");
        assert_eq!(steps[1].to.folder, "web/src/routes/(.)photo");
        assert_eq!(steps[1].to.symbol, None);
        let by = &spec.holds[0].by[0];
        assert_eq!(by.text(), "web/src/routes/(auth).tests::keeps_x");
    }

    #[test]
    fn route_folder_guard_and_machine_endpoints_parse() {
        let text = concat!(
            "component web/src/routes/(auth)\n",
            "guard web/src/routes/(auth) -> web/src/routes/[...slug] via web/src/routes/(.)photo\n",
            "machine m\n",
            "  enum web/src/routes/(auth).Phase\n",
            "  table web/src/routes/(auth).TABLE\n",
            "  initial idle\n",
            "  terminal done\n",
            "  idle -> done on send\n",
        );
        let spec = SpecParser::parse_dsl(text, "web/src/routes/(auth)").unwrap();
        assert_eq!(spec.guards[0].from.folder, "web/src/routes/(auth)");
        assert_eq!(spec.guards[0].sink.folder, "web/src/routes/[...slug]");
        assert_eq!(spec.guards[0].gate.folder, "web/src/routes/(.)photo");
        assert_eq!(spec.machines[0].states_enum.folder, "web/src/routes/(auth)");
        assert_eq!(spec.machines[0].states_enum.symbol.as_deref(), Some("Phase"));
    }

    #[test]
    fn folders_never_hold_dsl_syntax() {
        for bad in [
            "a,b",
            "a#b",
            "a b",
            "a<b",
            "a>b",
            "a:b",
            "a=b",
            "a|b",
            "a\tb",
        ] {
            assert!(!SpecParser::folder_is_valid(bad), "{bad}");
        }
        for ok in ["(auth)", "[...slug]", "[[...slug]]", "(.)photo", "@modal", "$id", "a+b"] {
            assert!(SpecParser::folder_is_valid(&format!("web/{ok}")), "{ok}");
        }
    }

    #[test]
    fn init_spec_document_parses_for_a_route_group() {
        use crate::scope::ConnorFolderMeta;
        use crate::spec::MigrateHelpers;
        let folder = "web/src/routes/(auth)";
        let meta = ConnorFolderMeta {
            title: Some("Auth routes".to_string()),
            one_liner: Some("Sign in and SSO routes.".to_string()),
            declared_deps: vec![
                "web/src/features/auth/sign-in".to_string(),
                "web/src/features/auth/sso".to_string(),
            ],
            ..ConnorFolderMeta::default()
        };
        let document = MigrateHelpers::spec_document(folder, &meta);
        let spec = SpecParser::parse(&document, folder).unwrap_or_else(|e| {
            panic!("{e:?}\n{document}");
        });
        assert_eq!(spec.component, folder);
        let uses: Vec<&str> = spec.uses.iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(
            uses,
            ["web/src/features/auth/sign-in", "web/src/features/auth/sso"]
        );
    }

    const MACHINE: &str = "component a\nmachine run\n  enum a.Phase\n  table a.TABLE\n  initial idle\n  terminal done\n  idle -> busy on send\n  busy -> done on finish\n  invariant idle -> done via busy\n  invariant never done -> idle\nflow f\n  a -> a\n";

    #[test]
    fn parses_a_machine_and_flows_after_it() {
        let spec = SpecParser::parse_dsl(MACHINE, "a").unwrap();
        let machine = &spec.machines[0];
        assert_eq!(machine.name, "run");
        assert_eq!(machine.states_enum.symbol.as_deref(), Some("Phase"));
        assert_eq!(machine.initial, "idle");
        assert_eq!(machine.terminal, ["done"]);
        assert_eq!(machine.transitions.len(), 2);
        assert_eq!(machine.transitions[1].event, "finish");
        assert_eq!(machine.invariants[0].via.as_deref(), Some("busy"));
        assert_eq!(machine.invariants[1].via, None);
        assert_eq!(
            spec.flows[0].steps.len(),
            1,
            "indented lines return to the flow"
        );
    }

    #[test]
    fn machine_errors_name_the_line() {
        let cases = [
            (
                "component a\nmachine m\n  enum a.E\n  table a.T\n  terminal t\n  x -> t on e\n",
                "machine `m` needs `initial`",
            ),
            (
                "component a\nmachine m\n  enum a.E\n  table a.T\n  initial x\n  terminal t\n  x -> t on e\n  x -> y on e\n",
                "`x` already has event `e`",
            ),
            ("component a\nmachine m\n  bogus line\n", "expected `enum`"),
        ];
        for (text, needle) in cases {
            let errors = SpecParser::parse_dsl(text, "a").unwrap_err();
            assert!(
                errors.iter().any(|e| e.message.contains(needle)),
                "{needle}: {errors:?}"
            );
        }
    }
}
