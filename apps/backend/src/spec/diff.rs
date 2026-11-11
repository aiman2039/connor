//! Which edits of a `.connor.md` make the rules stricter and which make them looser, for
//! the approval of a spec write.

use std::collections::BTreeSet;

use super::Spec;

/// The changes between two versions of a spec. Each entry is one claim in words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpecDiff {
    /// The new spec forbids or claims more: `never` added, `uses` or `allow` removed, a
    /// flow step or invariant added.
    pub tightens: Vec<String>,
    /// The new spec forbids or claims less.
    pub weakens: Vec<String>,
}

impl SpecDiff {
    /// `new` against `old`; `old` is `None` when the file is new.
    pub fn between(old: Option<&Spec>, new: &Spec) -> Self {
        let empty = Self::empty_spec();
        let old = old.unwrap_or(&empty);
        let mut diff = Self::default();
        diff.claims(&Self::uses(old), &Self::uses(new), Direction::Loosen);
        diff.claims(&Self::nevers(old), &Self::nevers(new), Direction::Tighten);
        diff.claims(&Self::allows(old), &Self::allows(new), Direction::Loosen);
        diff.allow_dates(old, new);
        diff.claims(
            &Self::requires(old),
            &Self::requires(new),
            Direction::Tighten,
        );
        diff.holds_tier(old, new);
        diff.claims(&Self::steps(old), &Self::steps(new), Direction::Tighten);
        diff.claims(&Self::entries(old), &Self::entries(new), Direction::Tighten);
        diff.claims(&Self::guards(old), &Self::guards(new), Direction::Tighten);
        diff.claims(
            &Self::transitions(old),
            &Self::transitions(new),
            Direction::Loosen,
        );
        diff.claims(
            &Self::invariants(old),
            &Self::invariants(new),
            Direction::Tighten,
        );
        diff.compositions(old, new);
        diff.machine_vars(old, new);
        diff.expose(old, new);
        diff.claims(
            &Self::generated(old),
            &Self::generated(new),
            Direction::Loosen,
        );
        diff.claims(&Self::forbids(old), &Self::forbids(new), Direction::Tighten);
        diff.statements(old, new);
        if old.stability != new.stability {
            let line = match new.stability {
                super::Stability::Stable => &mut diff.tightens,
                super::Stability::Unstable => &mut diff.weakens,
            };
            line.push(format!("stability {}", Self::stability(new.stability)));
        }
        diff.claims(
            &Self::layering(old),
            &Self::layering(new),
            Direction::Tighten,
        );
        // `shared` lets every component use this one without a `uses` entry.
        match (old.shared.is_some(), new.shared.is_some()) {
            (false, true) => diff.weakens.push("adds `shared`".to_string()),
            (true, false) => diff.tightens.push("removes `shared`".to_string()),
            _ => {}
        }
        if old.acyclic && !new.acyclic {
            diff.weakens.push("acyclic off".to_string());
        } else if !old.acyclic && new.acyclic {
            diff.tightens.push("acyclic on".to_string());
        }
        diff
    }

    /// One line per side for the approval text; empty when the rules did not change.
    pub fn describe(&self) -> String {
        let mut text = String::new();
        if !self.tightens.is_empty() {
            text.push_str(&format!("\nTightens: {}", self.tightens.join("; ")));
        }
        if !self.weakens.is_empty() {
            text.push_str(&format!("\nWeakens: {}", self.weakens.join("; ")));
        }
        text
    }

    fn stability(value: super::Stability) -> &'static str {
        match value {
            super::Stability::Stable => "stable",
            super::Stability::Unstable => "unstable",
        }
    }

    /// An empty `expose` list exposes everything: the first name tightens and removing the
    /// last one weakens. Between two non-empty lists, one more name weakens.
    fn expose(&mut self, old: &Spec, new: &Spec) {
        let names = |spec: &Spec| -> BTreeSet<String> {
            spec.expose
                .iter()
                .map(|e| format!("expose {}", e.name))
                .collect()
        };
        let direction = if old.expose.is_empty() || new.expose.is_empty() {
            Direction::Tighten
        } else {
            Direction::Loosen
        };
        self.claims(&names(old), &names(new), direction);
    }

    /// Sorts `old` and `new` claims into the two sides. `adding` says what one more claim
    /// of this kind does; removing one does the opposite.
    fn claims(&mut self, old: &BTreeSet<String>, new: &BTreeSet<String>, adding: Direction) {
        let (more, less) = match adding {
            Direction::Tighten => (&mut self.tightens, &mut self.weakens),
            Direction::Loosen => (&mut self.weakens, &mut self.tightens),
        };
        more.extend(new.difference(old).map(|c| format!("adds `{c}`")));
        less.extend(old.difference(new).map(|c| format!("removes `{c}`")));
    }

    fn uses(spec: &Spec) -> BTreeSet<String> {
        let packages = spec.packages.uses.iter().map(|p| p.text());
        spec.uses
            .iter()
            .map(|f| f.folder.clone())
            .chain(packages)
            .map(|target| format!("uses {target}"))
            .collect()
    }

    /// `never` folders, packages and effects, `effects` lists and effect sets: each one
    /// forbids something.
    fn nevers(spec: &Spec) -> BTreeSet<String> {
        let rules = &spec.packages;
        let folders = spec.never.iter().map(|f| {
            let direct = if f.direct { "direct " } else { "" };
            format!("never {direct}{}", f.folder)
        });
        let packages = rules.never.iter().map(|p| format!("never {}", p.text()));
        let effects = rules
            .never_effects
            .iter()
            .map(|e| format!("never {}effect {}", Self::transitive(e.transitive), e.name));
        let declared = rules.effects.iter().map(|e| {
            let mode = Self::transitive(e.transitive);
            match e.allowed.as_slice() {
                [] => format!("effects {mode}none"),
                allowed => format!("effects {mode}{}", allowed.join(", ")),
            }
        });
        let sets = rules.effect_sets.iter().map(|set| {
            let members: Vec<String> = set.members.iter().map(|m| m.text()).collect();
            format!("effect {} = {}", set.name, members.join(", "))
        });
        folders
            .chain(packages)
            .chain(effects)
            .chain(declared)
            .chain(sets)
            .collect()
    }

    /// `transitive ` for a transitive effect rule (#687), else nothing.
    fn transitive(on: bool) -> &'static str {
        if on { "transitive " } else { "" }
    }

    /// An `allow` kept in both versions: a later or removed `until` weakens (the exception
    /// lasts longer), an earlier or added one tightens.
    fn allow_dates(&mut self, old: &Spec, new: &Spec) {
        for allow in &new.allows {
            let Some(before) = old
                .allows
                .iter()
                .find(|a| a.code == allow.code && a.target == allow.target)
            else {
                continue;
            };
            let name = format!("allow {} {}", allow.code, allow.target);
            let text = match (&before.until, &allow.until) {
                (Some(a), Some(b)) => format!("`{name}` until {a} -> {b}"),
                (None, Some(b)) => format!("adds `until {b}` to `{name}`"),
                (Some(a), None) => format!("removes `until {a}` from `{name}`"),
                (None, None) => continue,
            };
            // No `until` (no end) sorts after every date.
            let end = |until: &Option<String>| (until.is_none(), until.clone());
            match end(&before.until).cmp(&end(&allow.until)) {
                std::cmp::Ordering::Less => self.weakens.push(text),
                std::cmp::Ordering::Greater => self.tightens.push(text),
                std::cmp::Ordering::Equal => {}
            }
        }
    }

    /// A `generated` name removes findings: adding one weakens.
    fn generated(spec: &Spec) -> BTreeSet<String> {
        spec.generated
            .iter()
            .map(|g| format!("generated {}", g.name))
            .collect()
    }

    /// A `forbid` rule adds findings: adding one tightens.
    fn forbids(spec: &Spec) -> BTreeSet<String> {
        spec.forbids
            .iter()
            .map(|f| format!("forbid {}", f.rule.text()))
            .collect()
    }

    /// `require holds <tier>`: a higher tier (or a new line) tightens, a lower one (or no
    /// line) weakens.
    fn holds_tier(&mut self, old: &Spec, new: &Spec) {
        let (before, after) = (
            old.holds_tier.as_ref().map(|r| r.tier),
            new.holds_tier.as_ref().map(|r| r.tier),
        );
        let text = |tier: Option<super::HoldsTier>| {
            tier.map_or("no `require holds <tier>`".to_string(), |t| {
                format!("require holds {}", t.text())
            })
        };
        let line = format!("{} -> {}", text(before), text(after));
        match before.cmp(&after) {
            std::cmp::Ordering::Less => self.tightens.push(line),
            std::cmp::Ordering::Greater => self.weakens.push(line),
            std::cmp::Ordering::Equal => {}
        }
    }

    fn requires(spec: &Spec) -> BTreeSet<String> {
        spec.requires
            .iter()
            .map(|r| format!("require {}", r.rule.text()))
            .collect()
    }

    /// A `guard` claims that every call path passes its gate: adding one tightens.
    fn guards(spec: &Spec) -> BTreeSet<String> {
        spec.guards
            .iter()
            .map(|g| format!("guard {}", g.text()))
            .collect()
    }

    fn entries(spec: &Spec) -> BTreeSet<String> {
        spec.entries
            .iter()
            .map(|e| format!("entry {}", e.endpoint.text()))
            .collect()
    }

    fn allows(spec: &Spec) -> BTreeSet<String> {
        spec.allows
            .iter()
            .map(|a| format!("allow {} {}", a.code, a.target))
            .collect()
    }

    fn steps(spec: &Spec) -> BTreeSet<String> {
        spec.flows
            .iter()
            .flat_map(|flow| {
                flow.steps
                    .iter()
                    .map(|step| format!("flow {}: {}", flow.name, step.text()))
            })
            .collect()
    }

    fn transitions(spec: &Spec) -> BTreeSet<String> {
        spec.machines
            .iter()
            .flat_map(|m| {
                m.transitions
                    .iter()
                    .map(|t| format!("machine {}: {} -> {} on {}", m.name, t.from, t.to, t.event))
            })
            .collect()
    }

    fn invariants(spec: &Spec) -> BTreeSet<String> {
        spec.machines
            .iter()
            .flat_map(|m| {
                m.invariants.iter().map(|i| {
                    let via = i.via.as_deref().unwrap_or("never");
                    format!("invariant {}: {} -> {} via {via}", m.name, i.from, i.to)
                })
            })
            .collect()
    }

    /// A composed machine, an `always` or `eventually` property and a higher `bound` each
    /// check more: adding one tightens, removing one (or a lower `bound`) weakens.
    fn compositions(&mut self, old: &Spec, new: &Spec) {
        let lines = |spec: &Spec| -> BTreeSet<String> {
            spec.compositions
                .iter()
                .flat_map(|c| {
                    let machines = c
                        .machines
                        .iter()
                        .map(|m| format!("machine {}: compose {}", c.name, m.text()));
                    let properties = c
                        .properties
                        .iter()
                        .map(|p| format!("machine {}: {}", c.name, p.statement()));
                    machines.chain(properties).collect::<Vec<_>>()
                })
                .collect()
        };
        self.claims(&lines(old), &lines(new), Direction::Tighten);
        for c in &new.compositions {
            let Some(before) = old.compositions.iter().find(|o| o.name == c.name) else {
                continue;
            };
            let line = format!("machine {}: bound {}", c.name, c.bound());
            match c.bound().cmp(&before.bound()) {
                std::cmp::Ordering::Greater => self.tightens.push(line),
                std::cmp::Ordering::Less => self.weakens.push(line),
                std::cmp::Ordering::Equal => {}
            }
        }
    }

    /// `layer`, `tag`, `layers` and tag rules: each one gives components more rules.
    fn layering(spec: &Spec) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = spec
            .tags
            .iter()
            .map(|t| format!("tag {}", t.name))
            .chain(spec.layer.iter().map(|l| format!("layer {}", l.name)))
            .chain(
                spec.tag_rules
                    .iter()
                    .map(|r| format!("tag {} never tag {}", r.from, r.to)),
            )
            .collect();
        if !spec.layers.is_empty() {
            let names: Vec<&str> = spec.layers.iter().map(|l| l.name.as_str()).collect();
            out.insert(format!("layers {}", names.join(" > ")));
        }
        out
    }

    fn empty_spec() -> Spec {
        Spec {
            component: String::new(),
            purpose: None,
            uses: Vec::new(),
            never: Vec::new(),
            expose: Vec::new(),
            generated: Vec::new(),
            forbids: Vec::new(),
            allows: Vec::new(),
            flows: Vec::new(),
            machines: Vec::new(),
            compositions: Vec::new(),
            acyclic: true,
            stability: super::Stability::Stable,
            packages: super::PackageRules::default(),
            layer: None,
            tags: Vec::new(),
            layers: Vec::new(),
            tag_rules: Vec::new(),
            requires: Vec::new(),
            holds_tier: None,
            entries: Vec::new(),
            guards: Vec::new(),
            shared: None,
            icon: None,
            holds: Vec::new(),
            unverified: Vec::new(),
        }
    }

    /// `holds` and its `by` lines tighten when added; removing one weakens. A statement
    /// that only moves between `holds` and `unverified` is one entry: to `unverified`
    /// weakens, to `holds` tightens. Its `by` lines count on their own.
    fn statements(&mut self, old: &Spec, new: &Spec) {
        let holds = |spec: &Spec| -> BTreeSet<String> {
            spec.holds.iter().map(|h| h.text.clone()).collect()
        };
        let unverified = |spec: &Spec| -> BTreeSet<String> {
            spec.unverified.iter().map(|u| u.text.clone()).collect()
        };
        let (old_holds, new_holds) = (holds(old), holds(new));
        let (old_open, new_open) = (unverified(old), unverified(new));
        let demoted: BTreeSet<&String> = old_holds.intersection(&new_open).collect();
        let promoted: BTreeSet<&String> = old_open.intersection(&new_holds).collect();
        let quoted = |set: &BTreeSet<String>, kind: &str, skip: &BTreeSet<&String>| {
            set.iter()
                .filter(|t| !skip.contains(t))
                .map(|t| format!("{kind} {}", super::Quote::text(t)))
                .collect::<BTreeSet<String>>()
        };
        let moved: BTreeSet<&String> = demoted.union(&promoted).copied().collect();
        self.claims(
            &quoted(&old_holds, "holds", &moved),
            &quoted(&new_holds, "holds", &moved),
            Direction::Tighten,
        );
        self.claims(
            &quoted(&old_open, "unverified", &moved),
            &quoted(&new_open, "unverified", &moved),
            Direction::Tighten,
        );
        let evidence = |spec: &Spec| -> BTreeSet<String> {
            spec.holds
                .iter()
                .flat_map(|h| {
                    h.by.iter()
                        .map(|e| format!("holds {} by {}", super::Quote::text(&h.text), e.text()))
                })
                .collect()
        };
        self.claims(&evidence(old), &evidence(new), Direction::Tighten);
        self.weakens.extend(
            demoted
                .iter()
                .map(|t| format!("turns `holds {}` into `unverified`", super::Quote::text(t))),
        );
        self.tightens.extend(
            promoted
                .iter()
                .map(|t| format!("turns `unverified {}` into `holds`", super::Quote::text(t))),
        );
    }
}

/// What one more claim of a kind does.
#[derive(Clone, Copy)]
enum Direction {
    Tighten,
    Loosen,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn spec(body: &str) -> Spec {
        SpecParser::parse_dsl(&format!("component a\n{body}\n"), "a").unwrap()
    }

    #[test]
    fn layers_and_tags_tighten_when_added() {
        let root =
            |body: &str| SpecParser::parse_dsl(&format!("component .\n{body}\n"), ".").unwrap();
        let diff = SpecDiff::between(Some(&root("")), &root("layers a > b\ntag ui never tag db"));
        assert_eq!(
            diff.tightens,
            ["adds `layers a > b`", "adds `tag ui never tag db`"]
        );
        let diff = SpecDiff::between(Some(&spec("layer a\ntag ui")), &spec(""));
        assert_eq!(diff.weakens, ["removes `layer a`", "removes `tag ui`"]);
    }

    #[test]
    fn adding_a_guard_tightens_and_removing_one_weakens() {
        let diff = SpecDiff::between(
            Some(&spec("guard a.f -> b.g via c.h")),
            &spec("guard a -> b.g via c"),
        );
        assert_eq!(diff.tightens, ["adds `guard a -> b.g via c`"]);
        assert_eq!(diff.weakens, ["removes `guard a.f -> b.g via c.h`"]);
    }

    #[test]
    fn a_transitive_effect_rule_is_a_new_claim() {
        let diff = SpecDiff::between(
            Some(&spec("never effect net\neffects none")),
            &spec("never transitive effect net\neffects transitive none"),
        );
        assert_eq!(
            diff.tightens,
            [
                "adds `effects transitive none`",
                "adds `never transitive effect net`"
            ]
        );
        assert_eq!(
            diff.weakens,
            ["removes `effects none`", "removes `never effect net`"]
        );
    }

    #[test]
    fn composed_properties_tighten_when_added_and_a_lower_bound_weakens() {
        let old = spec("machine s\n  compose m, n\n  always not m.a\n  bound 500");
        let new = spec("machine s\n  compose m\n  always not m.a\n  eventually m.b\n  bound 400");
        let diff = SpecDiff::between(Some(&old), &new);
        assert_eq!(diff.tightens, ["adds `machine s: eventually m.b`"]);
        assert_eq!(
            diff.weakens,
            ["removes `machine s: compose n`", "machine s: bound 400"]
        );
    }

    #[test]
    fn adding_shared_weakens_and_removing_it_tightens() {
        let diff = SpecDiff::between(Some(&spec("uses b")), &spec("uses b\nshared"));
        assert_eq!(diff.weakens, ["adds `shared`"]);
        assert!(diff.tightens.is_empty());
        let diff = SpecDiff::between(Some(&spec("shared")), &spec(""));
        assert_eq!(diff.tightens, ["removes `shared`"]);
    }

    #[test]
    fn adding_a_generated_name_weakens_and_removing_one_tightens() {
        let diff = SpecDiff::between(
            Some(&spec("generated f by \"build.rs\"")),
            &spec("generated g by \"build.rs\""),
        );
        assert_eq!(diff.weakens, ["adds `generated g`"]);
        assert_eq!(diff.tightens, ["removes `generated f`"]);
    }

    #[test]
    fn an_edit_is_split_into_tightening_and_weakening() {
        let old = spec("uses b\nnever c\nallow C0004 d reason \"x\"\n");
        let new = spec("uses e\nnever c, f\n");
        let diff = SpecDiff::between(Some(&old), &new);
        assert_eq!(
            diff.tightens,
            [
                "removes `uses b`",
                "adds `never f`",
                "removes `allow C0004 d`"
            ]
        );
        assert_eq!(diff.weakens, ["adds `uses e`"]);
        assert!(diff.describe().contains("\nWeakens: adds `uses e`"));
    }

    #[test]
    fn a_new_file_and_no_change() {
        let new = spec("never z\n");
        assert_eq!(SpecDiff::between(None, &new).tightens, ["adds `never z`"]);
        let same = SpecDiff::between(Some(&new), &new);
        assert_eq!(same, SpecDiff::default());
        assert!(same.describe().is_empty());
    }

    #[test]
    fn the_first_expose_tightens_and_more_names_weaken() {
        let open = spec("");
        let one = spec("expose run");
        let two = spec("expose run, Config");
        assert_eq!(
            SpecDiff::between(Some(&open), &one).tightens,
            ["adds `expose run`"]
        );
        assert_eq!(
            SpecDiff::between(Some(&one), &open).weakens,
            ["removes `expose run`"]
        );
        let more = SpecDiff::between(Some(&one), &two);
        assert_eq!(more.weakens, ["adds `expose Config`"]);
        assert!(more.tightens.is_empty());
    }

    #[test]
    fn raising_the_required_holds_tier_tightens_and_lowering_it_weakens() {
        let (none, property, proof) = (
            spec(""),
            spec("require holds property"),
            spec("require holds proof"),
        );
        let diff = SpecDiff::between(Some(&property), &proof);
        assert_eq!(
            diff.tightens,
            ["require holds property -> require holds proof"]
        );
        assert!(diff.weakens.is_empty());
        assert_eq!(
            SpecDiff::between(Some(&proof), &property).weakens,
            ["require holds proof -> require holds property"]
        );
        assert_eq!(
            SpecDiff::between(Some(&none), &property).tightens,
            ["no `require holds <tier>` -> require holds property"]
        );
        assert_eq!(
            SpecDiff::between(Some(&proof), &none).weakens,
            ["require holds proof -> no `require holds <tier>`"]
        );
        assert_eq!(SpecDiff::between(Some(&proof), &proof), SpecDiff::default());
    }

    #[test]
    fn unstable_weakens_and_stable_tightens() {
        let stable = spec("");
        let unstable = spec("stability unstable");
        assert_eq!(
            SpecDiff::between(Some(&stable), &unstable).weakens,
            ["stability unstable"]
        );
        assert_eq!(
            SpecDiff::between(Some(&unstable), &stable).tightens,
            ["stability stable"]
        );
    }

    #[test]
    fn a_later_or_removed_until_weakens_and_require_tightens() {
        let allow = |tail: &str| spec(&format!("allow C0004 d reason \"x\"{tail}"));
        let jan = allow(" until 2027-01-31 issue #1");
        let jun = allow(" until 2027-06-30");
        let never = allow("");
        assert_eq!(
            SpecDiff::between(Some(&jan), &jun).weakens,
            ["`allow C0004 d` until 2027-01-31 -> 2027-06-30"]
        );
        assert_eq!(
            SpecDiff::between(Some(&jan), &never).weakens,
            ["removes `until 2027-01-31` from `allow C0004 d`"]
        );
        assert_eq!(
            SpecDiff::between(Some(&never), &jan).tightens,
            ["adds `until 2027-01-31` to `allow C0004 d`"]
        );
        assert_eq!(
            SpecDiff::between(Some(&jun), &jan).tightens,
            ["`allow C0004 d` until 2027-06-30 -> 2027-01-31"]
        );
        let root =
            |body: &str| SpecParser::parse_dsl(&format!("component .\n{body}\n"), ".").unwrap();
        assert_eq!(
            SpecDiff::between(Some(&root("")), &root("require allow until")).tightens,
            ["adds `require allow until`"]
        );
    }

    #[test]
    fn removed_evidence_and_holds_to_unverified_weaken() {
        let old = spec("holds \"x\"\n  by a.t::one\n  by a.t::two\nunverified \"y\" reason \"r\"");
        let new = spec("holds \"y\"\n  by a.t::three\nunverified \"x\" reason \"r\"");
        let diff = SpecDiff::between(Some(&old), &new);
        assert_eq!(
            diff.weakens,
            [
                "removes `holds \"x\" by a.t::one`",
                "removes `holds \"x\" by a.t::two`",
                "turns `holds \"x\"` into `unverified`",
            ]
        );
        assert_eq!(
            diff.tightens,
            [
                "adds `holds \"y\" by a.t::three`",
                "turns `unverified \"y\"` into `holds`",
            ]
        );
        let added = SpecDiff::between(Some(&spec("")), &spec("holds \"z\"\n  by a.t::z"));
        assert_eq!(
            added.tightens,
            ["adds `holds \"z\"`", "adds `holds \"z\" by a.t::z`"]
        );
        assert!(added.weakens.is_empty());
    }

    #[test]
    fn turning_cycles_off_weakens() {
        let root =
            |body: &str| SpecParser::parse_dsl(&format!("component .\n{body}\n"), ".").unwrap();
        let on = root("acyclic on");
        let off = root("acyclic off");
        let diff = SpecDiff::between(Some(&on), &off);
        assert_eq!(diff.weakens, ["acyclic off"]);
    }
}
