//! C0037 and C0039: the specs as one propositional formula, decided by the `varisat` SAT
//! solver in the intent stage (no index needed).
//!
//! `dep(a, b)` says "`a` depends on `b`", `reach(a, b)` "a chain of dependencies leads from
//! `a` to `b`". Each spec line that constrains them adds clauses guarded by its own
//! selector literal:
//! - `uses b` in `a`: `dep(a, b)` (C0005 makes each entry a real dependency); a dependency
//!   that `uses` does not list is false (C0004), unless `b` says `shared`. An `allow C0005`
//!   / `allow C0004` drops it.
//!   So does an `allow` for C0010, C0011 (a flow), C0022, C0023 or C0024 for its line.
//! - the root `layers` with the two `layer` lines: no `dep` from a lower layer to a higher one.
//! - `tag x never tag y` with the two `tag` lines: no `dep` from an `x` to a `y`.
//! - `never b`: no `reach(a, b)`; `never direct b`: no `dep(a, b)`.
//! - a flow step `->` / `=>`: `dep` between the components of its ends; `~> within n`: a
//!   chain of at most `n` dependencies (a call into an own child component is free). A step
//!   with a `generated` end adds nothing: the index cannot see that call.
//! - `uses crate:x` (C0022 makes it used) against `never [transitive] effect e` or an
//!   `effects` list without `e`, when the root `effect e` names `x`. A dependency on a
//!   component with an effect does not prove a call to it, so the transitive part adds nothing.
//!
//! - `guard <from> -> <sink> via <gate>` against a `->` flow step from `from` to `sink`: that
//!   direct call is a path that skips the gate, unless the gate may be one of its ends.
//!
//! A formula with no model is a contradiction: the solver's failed assumptions, shrunk until
//! each one is needed (a minimal unsatisfiable core), are the lines (C0037, an error).
//!
//! A `never` line is redundant (C0039, a warning) when the root `layers` and `tag` rules
//! alone forbid it: no dependency (`never direct`) or chain of dependencies (`never`) those
//! rules allow reaches the folder.

mod explain;

use std::collections::{BTreeMap, BTreeSet};

use varisat::{ExtendFormula, Lit, Solver};

pub(super) use explain::{C0037, C0039};

use super::components::{Component, ComponentHelpers, Declared, Intent};
use super::deps::DependencyHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use super::layers::Layering;
use crate::spec::{EffectSet, Endpoint, Guard, PackageRef, SPEC_FILE, Spec, StepKind};

/// Most contradictions one run reports; each found core's lines leave the formula.
const MAX_CONTRADICTIONS: usize = 20;

pub(super) struct ConsistencyHelpers;

/// A spec line that clauses rest on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Fact {
    file: String,
    line: Option<usize>,
    /// The component whose spec (or `.connor.jsonc`) has the line.
    component: String,
    text: String,
    /// A rule of one component (`uses`, `never`, a flow step, an effect rule), not a
    /// `layer`/`tag` membership or a root line: the line a finding points at.
    rule: bool,
}

impl Fact {
    fn rule(self) -> Self {
        Self { rule: true, ..self }
    }

    fn text(&self) -> String {
        match self.line {
            Some(line) => format!("`{}:{line}` {}", self.file, self.text),
            None => format!("`{}` {}", self.file, self.text),
        }
    }
}

/// What a chain search for a `~>` step gives.
#[derive(Clone, Copy)]
enum Chain {
    Always,
    Never,
    Lit(Lit),
}

/// The components and their intents, read once.
struct Model<'a> {
    folders: Vec<&'a str>,
    intents: BTreeMap<&'a str, Intent>,
    specs: BTreeMap<&'a str, &'a Spec>,
    layering: Layering<'a>,
}

impl<'a> Model<'a> {
    fn new(components: &'a [Component]) -> Self {
        let mut folders: Vec<&str> = components.iter().map(|c| c.folder.as_str()).collect();
        folders.sort_unstable();
        Self {
            folders,
            intents: components
                .iter()
                .filter_map(|c| c.intent().map(|i| (c.folder.as_str(), i)))
                .collect(),
            specs: components
                .iter()
                .filter_map(|c| c.spec.as_ref().map(|s| (c.folder.as_str(), s)))
                .collect(),
            layering: Layering::new(components),
        }
    }

    /// True when `folder`'s spec says `shared`: a dependency on it needs no `uses` entry.
    fn shared(&self, folder: &str) -> bool {
        self.specs.get(folder).is_some_and(|s| s.shared.is_some())
    }

    /// The component folder spelled `name`.
    fn component(&self, name: &str) -> Option<&'a str> {
        self.folders.iter().copied().find(|f| *f == name)
    }

    /// Components at `folder` or inside it.
    fn under(&self, folder: &str) -> Vec<&'a str> {
        self.folders
            .iter()
            .copied()
            .filter(|f| *f == folder || ComponentHelpers::is_inside(f, folder))
            .collect()
    }

    /// True when `component` has an `allow <code> <target>`.
    fn allowed(&self, component: &str, code: Code, target: &str) -> bool {
        let code = code.to_string();
        self.intents.get(component).is_some_and(|i| {
            i.allows
                .iter()
                .any(|(a, _)| a.code == code && a.target == target)
        })
    }

    fn spec_file(folder: &str) -> String {
        ComponentHelpers::rel_file(folder, SPEC_FILE)
    }

    fn fact(folder: &str, line: usize, text: String) -> Fact {
        Fact {
            file: Self::spec_file(folder),
            line: Some(line),
            component: folder.to_string(),
            text,
            rule: false,
        }
    }

    /// The `layers` line of the root spec.
    fn layers_fact(&self) -> Option<Fact> {
        let root = self.specs.get(".")?;
        let first = root.layers.first()?;
        Some(Self::fact(
            ".",
            first.line,
            format!("`layers {}`", self.layering.order.join(" > ")),
        ))
    }

    /// Why the root `layers` or a `tag` rule forbids `dep(from, to)`: the lines, and a
    /// sentence. Empty when nothing forbids it or `from` has an `allow C0024 <to>`.
    fn forbidding(&self, from: &str, to: &str) -> Vec<(Vec<Fact>, String)> {
        if self.allowed(from, Code::C0024, to) {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let (Some((low, low_at)), Some((high, high_at)), Some(layers)) = (
            self.layering.layer_line(from),
            self.layering.layer_line(to),
            self.layers_fact(),
        ) && high_at < low_at
        {
            let why = format!(
                "`{to}` (layer `{}`) is above `{from}` (layer `{}`) in the root `layers`",
                high.name, low.name
            );
            out.push((
                vec![
                    layers,
                    Self::fact(low.folder, low.line, format!("`layer {}`", low.name)),
                    Self::fact(high.folder, high.line, format!("`layer {}`", high.name)),
                ],
                why,
            ));
        }
        if self.layering.tag_rules.is_empty() {
            return out;
        }
        let (from_tags, to_tags) = (self.layering.tag_lines(from), self.layering.tag_lines(to));
        for rule in self.layering.tag_rules {
            let (Some(a), Some(b)) = (
                from_tags.iter().find(|t| t.name == rule.from),
                to_tags.iter().find(|t| t.name == rule.to),
            ) else {
                continue;
            };
            out.push((
                vec![
                    Self::fact(
                        ".",
                        rule.line,
                        format!("`tag {} never tag {}`", rule.from, rule.to),
                    ),
                    Self::fact(a.folder, a.line, format!("`tag {}`", a.name)),
                    Self::fact(b.folder, b.line, format!("`tag {}`", b.name)),
                ],
                format!("the root says `tag {} never tag {}`", rule.from, rule.to),
            ));
        }
        out
    }
}

/// The formula: one selector literal per spec line, and the clauses.
struct Encoder<'a> {
    solver: Solver<'static>,
    facts: Vec<Fact>,
    selectors: Vec<Lit>,
    by_fact: BTreeMap<Fact, usize>,
    /// Selector variable index to fact index.
    by_var: BTreeMap<usize, usize>,
    deps: BTreeMap<(&'a str, &'a str), Lit>,
    /// `reach(a, b)`; the flag is true when the last hop went from a child into `b`, so the
    /// chain stops there (a child that uses its parent package does not reach what the
    /// package depends on).
    reach: BTreeMap<(&'a str, &'a str, bool), Lit>,
}

impl<'a> Encoder<'a> {
    fn new() -> Self {
        Self {
            solver: Solver::new(),
            facts: Vec::new(),
            selectors: Vec::new(),
            by_fact: BTreeMap::new(),
            by_var: BTreeMap::new(),
            deps: BTreeMap::new(),
            reach: BTreeMap::new(),
        }
    }

    fn selector(&mut self, fact: Fact) -> Lit {
        if let Some(&i) = self.by_fact.get(&fact)
            && let Some(&lit) = self.selectors.get(i)
        {
            return lit;
        }
        let lit = self.solver.new_lit();
        self.by_var.insert(lit.var().index(), self.facts.len());
        self.by_fact.insert(fact.clone(), self.facts.len());
        self.facts.push(fact);
        self.selectors.push(lit);
        lit
    }

    /// `clause`, active only while every line of `facts` holds.
    fn guarded(&mut self, facts: Vec<Fact>, clause: &[Lit]) {
        let mut all: Vec<Lit> = facts.into_iter().map(|f| !self.selector(f)).collect();
        all.extend_from_slice(clause);
        self.solver.add_clause(&all);
    }

    fn dep(&mut self, from: &'a str, to: &'a str) -> (Lit, bool) {
        if let Some(&lit) = self.deps.get(&(from, to)) {
            return (lit, false);
        }
        let lit = self.solver.new_lit();
        self.deps.insert((from, to), lit);
        (lit, true)
    }

    fn reach_lit(&mut self, from: &'a str, to: &'a str, stops: bool) -> (Lit, bool) {
        if let Some(&lit) = self.reach.get(&(from, to, stops)) {
            return (lit, false);
        }
        let lit = self.solver.new_lit();
        self.reach.insert((from, to, stops), lit);
        (lit, true)
    }

    /// True when every line of `active` can hold at once; `None` when the solver failed.
    fn satisfiable(&mut self, active: &[usize]) -> Option<bool> {
        let lits: Vec<Lit> = active
            .iter()
            .filter_map(|i| self.selectors.get(*i).copied())
            .collect();
        self.solver.assume(&lits);
        match self.solver.solve() {
            Ok(sat) => Some(sat),
            Err(e) => {
                tracing::warn!("spec consistency: the SAT solver failed: {e}");
                None
            }
        }
    }

    /// The lines of the last failed solve's core, in the order of `active`.
    fn failed(&self, active: &[usize]) -> Vec<usize> {
        let core: BTreeSet<usize> = self
            .solver
            .failed_core()
            .unwrap_or_default()
            .iter()
            .filter_map(|l| self.by_var.get(&l.var().index()).copied())
            .collect();
        active
            .iter()
            .copied()
            .filter(|i| core.contains(i))
            .collect()
    }

    /// Deletion-based shrinking: drop each line whose removal keeps the core unsatisfiable.
    fn minimal(&mut self, mut core: Vec<usize>) -> Option<Vec<usize>> {
        let mut at = 0;
        while at < core.len() {
            let trial: Vec<usize> = core
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != at)
                .map(|(_, i)| *i)
                .collect();
            if self.satisfiable(&trial)? {
                at += 1;
            } else {
                core = self.failed(&trial);
            }
        }
        Some(core)
    }

    /// Each contradiction as a minimal set of lines (sorted) and the line it points at.
    /// That line leaves the formula, so a later core is a different contradiction.
    fn contradictions(&mut self) -> Vec<(Vec<Fact>, Fact)> {
        let mut active: Vec<usize> = (0..self.selectors.len()).collect();
        let mut out = Vec::new();
        while out.len() < MAX_CONTRADICTIONS {
            if self.satisfiable(&active) != Some(false) {
                break;
            }
            let core = self.failed(&active);
            let Some(core) = self.minimal(core) else {
                break;
            };
            let mut facts: Vec<(usize, Fact)> = core
                .iter()
                .filter_map(|i| self.facts.get(*i).map(|f| (*i, f.clone())))
                .collect();
            facts.sort_by(|a, b| a.1.cmp(&b.1));
            let Some((at, primary)) = facts
                .iter()
                .find(|(_, f)| f.rule && f.line.is_some())
                .or_else(|| facts.first())
                .cloned()
            else {
                break;
            };
            active.retain(|i| *i != at);
            out.push((facts.into_iter().map(|(_, f)| f).collect(), primary));
        }
        out
    }
}

impl ConsistencyHelpers {
    /// C0037 for each set of spec lines that cannot all hold, C0039 for each `never` line
    /// the root `layers` and `tag` rules already imply.
    pub(super) fn check(components: &[Component]) -> Vec<Diagnostic> {
        let model = Model::new(components);
        let mut out = Self::contradictions(&model);
        out.extend(Self::redundant(&model));
        out
    }

    fn contradictions(model: &Model<'_>) -> Vec<Diagnostic> {
        let mut enc = Encoder::new();
        Self::encode_uses(model, &mut enc);
        Self::encode_flows(model, &mut enc);
        let pairs: Vec<(&str, &str)> = enc.deps.keys().copied().collect();
        for (from, to) in pairs {
            let (lit, _) = enc.dep(from, to);
            for (facts, _) in model.forbidding(from, to) {
                enc.guarded(facts, &[!lit]);
            }
        }
        Self::encode_reach(&mut enc);
        Self::encode_never(model, &mut enc);
        Self::encode_effects(model, &mut enc);
        Self::encode_guards(model, &mut enc);
        enc.contradictions()
            .into_iter()
            .map(|(facts, primary)| Self::contradiction(&facts, primary))
            .collect()
    }

    /// `uses b`: `dep(a, b)`.
    fn encode_uses<'a>(model: &Model<'a>, enc: &mut Encoder<'a>) {
        for (&from, intent) in &model.intents {
            for used in &intent.uses {
                let Some(to) = model.component(&used.folder) else {
                    continue;
                };
                if !DependencyHelpers::counts(from, to) {
                    continue;
                }
                let (lit, _) = enc.dep(from, to);
                if model.allowed(from, Code::C0005, to) {
                    continue;
                }
                let fact = Fact {
                    file: intent.file.clone(),
                    line: used.line,
                    component: from.to_string(),
                    text: format!("`uses {to}`"),
                    rule: true,
                };
                enc.guarded(vec![fact], &[lit]);
            }
        }
    }

    /// `dep(a, b)` for a pair that `uses` does not list: false (C0004), unless `b` is
    /// `shared`.
    fn undeclared<'a>(model: &Model<'a>, enc: &mut Encoder<'a>, from: &'a str, to: &'a str) -> Lit {
        let (lit, new) = enc.dep(from, to);
        if new && !model.allowed(from, Code::C0004, to) && !model.shared(to) {
            let file = model
                .intents
                .get(from)
                .map_or_else(|| Model::spec_file(from), |i| i.file.clone());
            let fact = Fact {
                file,
                line: None,
                component: from.to_string(),
                text: format!("has no `uses {to}`"),
                rule: false,
            };
            enc.guarded(vec![fact], &[!lit]);
        }
        lit
    }

    fn generated(model: &Model<'_>, end: &Endpoint) -> bool {
        let Some(symbol) = &end.symbol else {
            return false;
        };
        model
            .specs
            .get(end.folder.as_str())
            .is_some_and(|s| s.generated_for(symbol).is_some())
    }

    /// Flow steps: `->` / `=>` need `dep`, `~>` a short chain of them.
    fn encode_flows<'a>(model: &Model<'a>, enc: &mut Encoder<'a>) {
        let mut chains = Vec::new();
        for (&owner, spec) in &model.specs {
            // `allow C0011 <flow>`: the flow's steps may have no code, so need no dependency.
            for flow in spec
                .flows
                .iter()
                .filter(|f| !model.allowed(owner, Code::C0011, &f.name))
            {
                for step in &flow.steps {
                    if Self::generated(model, &step.from) || Self::generated(model, &step.to) {
                        continue;
                    }
                    // An end that is not a component is C0012 (stage 4), not a clause.
                    let (Some(from), Some(to)) = (
                        model.component(&step.from.folder),
                        model.component(&step.to.folder),
                    ) else {
                        continue;
                    };
                    if !DependencyHelpers::counts(from, to) {
                        continue;
                    }
                    let need = match step.kind {
                        StepKind::Reach => format!(
                            "(needs a chain of at most {} dependencies from `{from}` to `{to}`)",
                            step.max_hops()
                        ),
                        StepKind::Call | StepKind::TypeUse => {
                            format!("(needs `{from}` to depend on `{to}`)")
                        }
                    };
                    let fact = Model::fact(
                        owner,
                        step.line,
                        format!("flow `{}`: `{}` {need}", flow.name, step.text()),
                    )
                    .rule();
                    if step.kind == StepKind::Reach {
                        chains.push((fact, from, to, step.max_hops()));
                    } else {
                        let lit = match model.intents.get(from) {
                            Some(i) if i.uses.iter().any(|u| u.folder == to) => enc.dep(from, to).0,
                            _ => Self::undeclared(model, enc, from, to),
                        };
                        enc.guarded(vec![fact], &[lit]);
                    }
                }
            }
        }
        // Chains run over the dependencies every other line created.
        for (fact, from, to, hops) in chains {
            let mut memo = BTreeMap::new();
            match Self::chain(model, enc, (from, to, hops), &mut memo) {
                Chain::Always => {}
                Chain::Never => enc.guarded(vec![fact], &[]),
                Chain::Lit(lit) => enc.guarded(vec![fact], &[lit]),
            }
        }
    }

    /// A literal that is true only when a chain of at most `hops` dependencies (or calls
    /// into an own child component) leads from `from` to `to`.
    fn chain<'a>(
        model: &Model<'a>,
        enc: &mut Encoder<'a>,
        (from, to, hops): (&'a str, &'a str, usize),
        memo: &mut BTreeMap<(&'a str, usize), Chain>,
    ) -> Chain {
        if from == to || ComponentHelpers::is_inside(to, from) {
            return Chain::Always;
        }
        if hops == 0 {
            return Chain::Never;
        }
        if let Some(&known) = memo.get(&(from, hops)) {
            return known;
        }
        // A `shared` component needs no `uses` entry: a dependency on it may exist.
        let shared: Vec<&str> = model
            .folders
            .iter()
            .copied()
            .filter(|s| model.shared(s) && DependencyHelpers::counts(from, s))
            .collect();
        for s in shared {
            enc.dep(from, s);
        }
        let mut options: Vec<Lit> = enc.deps.get(&(from, to)).copied().into_iter().collect();
        if hops > 1 {
            let deps: Vec<(&str, Lit)> = enc
                .deps
                .iter()
                .filter(|((f, t), _)| *f == from && *t != to)
                .map(|((_, t), l)| (*t, *l))
                .collect();
            let children: Vec<&str> = model
                .folders
                .iter()
                .copied()
                .filter(|c| ComponentHelpers::is_inside(c, from))
                .collect();
            for (next, dep) in deps
                .into_iter()
                .map(|(n, d)| (n, Some(d)))
                .chain(children.into_iter().map(|c| (c, None)))
            {
                let rest = Self::chain(model, enc, (next, to, hops - 1), memo);
                let step = match (rest, dep) {
                    (Chain::Never, _) => continue,
                    (Chain::Always, None) => {
                        memo.insert((from, hops), Chain::Always);
                        return Chain::Always;
                    }
                    (Chain::Always, Some(d)) => d,
                    (Chain::Lit(r), d) => {
                        let q = enc.solver.new_lit();
                        enc.solver.add_clause(&[!q, r]);
                        if let Some(d) = d {
                            enc.solver.add_clause(&[!q, d]);
                        }
                        q
                    }
                };
                options.push(step);
            }
        }
        let out = if options.is_empty() {
            Chain::Never
        } else {
            let p = enc.solver.new_lit();
            let mut clause = vec![!p];
            clause.extend(options);
            enc.solver.add_clause(&clause);
            Chain::Lit(p)
        };
        memo.insert((from, hops), out);
        out
    }

    /// `reach` from every `dep`: `dep(a, b) -> reach(a, b)` and
    /// `reach(a, b) & dep(b, c) -> reach(a, c)`.
    fn encode_reach(enc: &mut Encoder<'_>) {
        let mut out: BTreeMap<&str, Vec<(&str, Lit)>> = BTreeMap::new();
        for (&(from, to), &lit) in &enc.deps {
            out.entry(from).or_default().push((to, lit));
        }
        for (&start, first) in &out {
            let mut queue: Vec<(&str, Lit)> = Vec::new();
            for &(to, dep) in first {
                let stops = ComponentHelpers::is_inside(start, to);
                let (lit, new) = enc.reach_lit(start, to, stops);
                enc.solver.add_clause(&[!dep, lit]);
                if new && !stops {
                    queue.push((to, lit));
                }
            }
            while let Some((here, reached)) = queue.pop() {
                for &(next, dep) in out.get(here).map(Vec::as_slice).unwrap_or_default() {
                    if next == start {
                        continue;
                    }
                    let stops = ComponentHelpers::is_inside(here, next);
                    let (lit, new) = enc.reach_lit(start, next, stops);
                    enc.solver.add_clause(&[!reached, !dep, lit]);
                    if new && !stops {
                        queue.push((next, lit));
                    }
                }
            }
        }
    }

    /// `never b`: no `reach(a, b)`; `never direct b`: no `dep(a, b)`.
    fn encode_never<'a>(model: &Model<'a>, enc: &mut Encoder<'a>) {
        for (&from, intent) in &model.intents {
            for never in &intent.never {
                let fact = Fact {
                    file: intent.file.clone(),
                    line: never.line,
                    component: from.to_string(),
                    text: if never.direct {
                        format!("`never direct {}`", never.folder)
                    } else {
                        format!("`never {}`", never.folder)
                    },
                    rule: true,
                };
                for to in model.under(&never.folder) {
                    if model.allowed(from, Code::C0010, to) {
                        continue;
                    }
                    let mut lits: Vec<Lit> =
                        enc.deps.get(&(from, to)).copied().into_iter().collect();
                    if !never.direct {
                        lits.extend(
                            [false, true]
                                .iter()
                                .filter_map(|stops| enc.reach.get(&(from, to, *stops)).copied()),
                        );
                    }
                    for lit in lits {
                        enc.guarded(vec![fact.clone()], &[!lit]);
                    }
                }
            }
        }
    }

    /// `uses crate:x` against a forbidden effect whose root set names `x`.
    fn encode_effects(model: &Model<'_>, enc: &mut Encoder<'_>) {
        let sets: &[EffectSet] = model
            .specs
            .get(".")
            .map_or(&[], |s| s.packages.effect_sets.as_slice());
        if sets.is_empty() {
            return;
        }
        for (&folder, spec) in &model.specs {
            let rules = &spec.packages;
            let mut forbidden: Vec<(&EffectSet, Fact)> = Vec::new();
            for never in &rules.never_effects {
                if let Some(set) = sets.iter().find(|s| s.name == never.name) {
                    let transitive = if never.transitive { "transitive " } else { "" };
                    let text = format!("`never {transitive}effect {}`", never.name);
                    forbidden.push((set, Model::fact(folder, never.line, text).rule()));
                }
            }
            if let Some(effects) = &rules.effects {
                let list = if effects.allowed.is_empty() {
                    "none".to_string()
                } else {
                    effects.allowed.join(", ")
                };
                let transitive = if effects.transitive {
                    "transitive "
                } else {
                    ""
                };
                let fact = Model::fact(
                    folder,
                    effects.line,
                    format!("`effects {transitive}{list}`"),
                )
                .rule();
                for set in sets.iter().filter(|s| !effects.allowed.contains(&s.name)) {
                    forbidden.push((set, fact.clone()));
                }
            }
            for used in &rules.uses {
                if model.allowed(folder, Code::C0022, &used.text()) {
                    continue;
                }
                for (set, rule) in &forbidden {
                    let Some(member) = set.members.iter().find(|m| Self::covers(m, used)) else {
                        continue;
                    };
                    if model.allowed(folder, Code::C0023, &format!("effect:{}", set.name)) {
                        continue;
                    }
                    let set_fact = Model::fact(
                        ".",
                        set.line,
                        format!("`effect {}` names `{}`", set.name, member.text()),
                    );
                    let uses =
                        Model::fact(folder, used.line, format!("`uses {}`", used.text())).rule();
                    enc.guarded(vec![uses, rule.clone(), set_fact], &[]);
                }
            }
        }
    }

    /// A `->` step whose ends a guard's `from` and `sink` cover is a call that skips the
    /// gate, unless the gate may cover an end (a removed gate breaks the path).
    fn encode_guards<'a>(model: &Model<'a>, enc: &mut Encoder<'a>) {
        let guards: Vec<(&str, &Guard)> = model
            .specs
            .iter()
            .flat_map(|(f, s)| s.guards.iter().map(move |g| (*f, g)))
            .collect();
        if guards.is_empty() {
            return;
        }
        for (&owner, spec) in &model.specs {
            for flow in &spec.flows {
                for step in flow.steps.iter().filter(|s| s.kind == StepKind::Call) {
                    if Self::generated(model, &step.from) || Self::generated(model, &step.to) {
                        continue;
                    }
                    for (guard_owner, guard) in &guards {
                        let bypass = Self::covers_end(&guard.from, &step.from, false)
                            && Self::covers_end(&guard.sink, &step.to, false)
                            && !Self::covers_end(&guard.gate, &step.from, true)
                            && !Self::covers_end(&guard.gate, &step.to, true);
                        if !bypass {
                            continue;
                        }
                        let step_fact = Model::fact(
                            owner,
                            step.line,
                            format!("flow `{}`: `{}` (a direct call)", flow.name, step.text()),
                        )
                        .rule();
                        let guard_fact = Model::fact(
                            guard_owner,
                            guard.line,
                            format!("`guard {}`", guard.text()),
                        )
                        .rule();
                        enc.guarded(vec![step_fact, guard_fact], &[]);
                    }
                }
            }
        }
    }

    /// True when the functions `end` names are all in `rule` (`maybe`: some may be).
    fn covers_end(rule: &Endpoint, end: &Endpoint, maybe: bool) -> bool {
        let folder =
            rule.folder == end.folder || ComponentHelpers::is_inside(&end.folder, &rule.folder);
        let related = folder || ComponentHelpers::is_inside(&rule.folder, &end.folder);
        let inside = |a: &str, b: &str| {
            a == b || a.strip_prefix(b).is_some_and(|rest| rest.starts_with("::"))
        };
        match (&rule.symbol, &end.symbol) {
            (None, _) => folder || (maybe && related),
            (Some(r), Some(e)) if rule.folder == end.folder => {
                inside(e, r) || (maybe && inside(r, e))
            }
            (Some(_), _) => maybe && related,
        }
    }

    /// True when every use that `used` stands for is in `member`.
    fn covers(member: &PackageRef, used: &PackageRef) -> bool {
        member.same_package(used.manager, &used.name) && used.path.starts_with(&member.path)
    }

    fn contradiction(facts: &[Fact], primary: Fact) -> Diagnostic {
        let lines = facts.iter().map(Fact::text).collect::<Vec<_>>().join("; ");
        let target = facts
            .iter()
            .map(|f| match f.line {
                Some(line) => format!("{}:{line}", f.file),
                None => f.file.clone(),
            })
            .collect::<Vec<_>>()
            .join(",");
        Diagnostic {
            file: primary.file,
            line: primary.line,
            code: Code::C0037,
            message: format!("contradictory spec: these lines cannot all hold: {lines}"),
            help: Some("remove or change one of these lines".to_string()),
            component: Some(primary.component),
            target: Some(target),
            stage: Stage::Intent,
        }
    }

    /// C0039: `never` lines the root `layers` and `tag` rules imply.
    fn redundant(model: &Model<'_>) -> Vec<Diagnostic> {
        if model.layering.order.is_empty() && model.layering.tag_rules.is_empty() {
            return Vec::new();
        }
        let mut solver = Solver::new();
        let reached: BTreeMap<&str, Lit> = model
            .folders
            .iter()
            .map(|f| (*f, solver.new_lit()))
            .collect();
        for (&from, &a) in &reached {
            for (&to, &b) in &reached {
                if DependencyHelpers::counts(from, to) && model.forbidding(from, to).is_empty() {
                    solver.add_clause(&[!a, b]);
                }
            }
        }
        let mut out = Vec::new();
        for (&from, intent) in &model.intents {
            let Some(&start) = reached.get(from) else {
                continue;
            };
            for never in &intent.never {
                let targets: Vec<&str> = model
                    .under(&never.folder)
                    .into_iter()
                    .filter(|to| DependencyHelpers::counts(from, to))
                    .collect();
                if targets.is_empty() {
                    continue;
                }
                let implied = if never.direct {
                    targets
                        .iter()
                        .all(|to| !model.forbidding(from, to).is_empty())
                } else {
                    let mut assume = vec![start];
                    assume.extend(targets.iter().filter_map(|t| reached.get(t)).map(|l| !*l));
                    solver.assume(&assume);
                    // Satisfiable: a set closed under the allowed dependencies holds
                    // `from` and none of the targets, so no allowed chain reaches them.
                    solver.solve().unwrap_or(false)
                };
                if implied {
                    out.push(Self::redundancy(model, from, intent, never, &targets));
                }
            }
        }
        out
    }

    fn redundancy(
        model: &Model<'_>,
        from: &str,
        intent: &Intent,
        never: &Declared,
        targets: &[&str],
    ) -> Diagnostic {
        let first = targets.first().copied().unwrap_or(never.folder.as_str());
        let why = model
            .forbidding(from, first)
            .into_iter()
            .next()
            .map_or_else(
                || {
                    "the root `layers` and `tag` rules allow no chain of dependencies to it"
                        .to_string()
                },
                |(_, why)| why,
            );
        let line = if never.direct {
            "never direct"
        } else {
            "never"
        };
        Diagnostic {
            file: intent.file.clone(),
            line: never.line,
            code: Code::C0039,
            message: format!(
                "redundant `{line} {}`: {why}, so a dependency of `{from}` on it is already C0024",
                never.folder
            ),
            help: Some(format!(
                "remove the line, or `allow C0039 {} reason \"…\"` to keep it as documentation",
                never.folder
            )),
            component: Some(from.to_string()),
            target: Some(never.folder.clone()),
            stage: Stage::Intent,
        }
    }
}

#[cfg(test)]
mod tests;
