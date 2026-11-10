//! Third-party rules of a spec: `uses crate:serde`, `never npm:axios`, effect sets
//! (`effect net = crate:reqwest, crate:std::net`), `effects none` and `never effect net`.

use serde::Serialize;

/// Where a third-party package comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PackageManager {
    /// `crate:<name>`: a Rust crate (Cargo, or the standard library: `std`, `core`, `alloc`).
    Crate,
    /// `npm:<name>`: an npm package.
    Npm,
}

impl PackageManager {
    /// The prefix as written in a spec, without the colon.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Crate => "crate",
            Self::Npm => "npm",
        }
    }
}

/// `crate:<name>[::<module>…]` or `npm:<name>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PackageRef {
    pub manager: PackageManager,
    pub name: String,
    /// Module path inside the package (`crate:std::fs` -> `["fs"]`); empty for all of it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
    pub path: Vec<String>,
    pub line: usize,
}

impl PackageRef {
    /// True when `text` starts like a package (`crate:` or `npm:`), valid or not.
    pub fn looks_like(text: &str) -> bool {
        text.starts_with("crate:") || text.starts_with("npm:")
    }

    /// Parses `crate:serde`, `crate:std::fs` or `npm:@scope/name`.
    pub fn parse(text: &str, line: usize) -> Option<Self> {
        let text = text.trim();
        if let Some(rest) = text.strip_prefix("crate:") {
            let mut parts = rest.split("::");
            let name = parts.next()?;
            let path: Vec<String> = parts.map(str::to_string).collect();
            let word = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            };
            return (word(name) && path.iter().all(|s| word(s))).then(|| Self {
                manager: PackageManager::Crate,
                name: name.to_string(),
                path,
                line,
            });
        }
        let name = text.strip_prefix("npm:")?;
        let valid = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '/'));
        valid.then(|| Self {
            manager: PackageManager::Npm,
            name: name.to_string(),
            path: Vec::new(),
            line,
        })
    }

    /// As written in a spec and in `allow` targets: `crate:std::fs`.
    pub fn text(&self) -> String {
        let mut out = format!("{}:{}", self.manager.prefix(), self.name);
        for segment in &self.path {
            out.push_str("::");
            out.push_str(segment);
        }
        out
    }

    /// True when both name one package. Cargo treats `-` and `_` in names alike.
    pub fn same_package(&self, manager: PackageManager, name: &str) -> bool {
        self.manager == manager && Self::normal(&self.name) == Self::normal(name)
    }

    /// `name` with `-` written as `_`, the way Cargo compares crate names.
    pub fn normal(name: &str) -> String {
        name.replace('-', "_")
    }
}

/// `effect <name> = <package>, …`: a named set of packages (root spec only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EffectSet {
    pub name: String,
    pub members: Vec<PackageRef>,
    pub line: usize,
}

/// `effects none` (empty `allowed`) or `effects net, fs`: the only effects the component's
/// own code may have.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EffectsDecl {
    pub allowed: Vec<String>,
    pub line: usize,
}

/// One name in `never effect <name>, …`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EffectRef {
    pub name: String,
    pub line: usize,
}

/// All third-party rules of one spec.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PackageRules {
    /// `uses crate:…` / `uses npm:…`: once a component lists one package of a kind, every
    /// package of that kind it depends on must be listed.
    pub uses: Vec<PackageRef>,
    /// `never crate:…` / `never npm:…`.
    pub never: Vec<PackageRef>,
    /// `effect <name> = …` (root spec only).
    pub effect_sets: Vec<EffectSet>,
    pub effects: Option<EffectsDecl>,
    pub never_effects: Vec<EffectRef>,
}

impl PackageRules {
    pub fn is_empty(&self) -> bool {
        self.uses.is_empty()
            && self.never.is_empty()
            && self.effect_sets.is_empty()
            && self.effects.is_none()
            && self.never_effects.is_empty()
    }

    /// Splits a `uses` / `never` list into package entries and the folder text left
    /// (`None` when every entry is a package).
    pub(super) fn split_list(rest: &str) -> (Vec<&str>, Option<String>) {
        let (packages, folders): (Vec<&str>, Vec<&str>) = rest
            .split(',')
            .map(str::trim)
            .partition(|item| PackageRef::looks_like(item));
        let folders = (!folders.is_empty()).then(|| folders.join(", "));
        (packages, folders)
    }

    /// `<name> = <package>, …` after `effect`.
    pub(super) fn effect_set(rest: &str, line: usize) -> Result<EffectSet, String> {
        let usage = "expected `effect <name> = crate:<name>, npm:<name>, …`";
        let (name, list) = rest.split_once('=').ok_or(usage)?;
        let name = name.trim();
        if !Self::is_effect_name(name) {
            return Err(usage.to_string());
        }
        let members = list
            .split(',')
            .map(|item| PackageRef::parse(item, line))
            .collect::<Option<Vec<_>>>()
            .ok_or(usage)?;
        Ok(EffectSet {
            name: name.to_string(),
            members,
            line,
        })
    }

    /// The names after `effects` (`none` is the empty list) or `never effect`.
    pub(super) fn effect_names(rest: &str) -> Option<Vec<String>> {
        if rest.trim() == "none" {
            return Some(Vec::new());
        }
        rest.split(',')
            .map(|name| {
                let name = name.trim();
                (Self::is_effect_name(name) && name != "none").then(|| name.to_string())
            })
            .collect()
    }

    /// Spec errors: an effect set outside the root or defined twice, a package in both
    /// `uses` and `never`, an effect in both `effects` and `never effect`.
    pub(super) fn problems(&self, component: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for set in &self.effect_sets {
            if component != "." {
                out.push((
                    set.line,
                    "`effect` sets are only valid in the root component".to_string(),
                ));
            }
            if !names.insert(set.name.as_str()) {
                out.push((set.line, format!("effect `{}` is defined twice", set.name)));
            }
        }
        for never in self.never.iter().filter(|n| n.path.is_empty()) {
            if self
                .uses
                .iter()
                .any(|u| u.same_package(never.manager, &never.name))
            {
                out.push((
                    never.line,
                    format!("`{}` is in both `uses` and `never`", never.text()),
                ));
            }
        }
        if let Some(effects) = &self.effects {
            for never in &self.never_effects {
                if effects.allowed.contains(&never.name) {
                    out.push((
                        never.line,
                        format!(
                            "effect `{}` is in both `effects` and `never effect`",
                            never.name
                        ),
                    ));
                }
            }
        }
        out
    }

    fn is_effect_name(name: &str) -> bool {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_refs_parse_and_print() {
        let std_fs = PackageRef::parse("crate:std::fs", 3).unwrap();
        assert_eq!(
            (std_fs.name.as_str(), std_fs.path.as_slice()),
            ("std", ["fs".to_string()].as_slice())
        );
        assert_eq!(std_fs.text(), "crate:std::fs");
        let scoped = PackageRef::parse("npm:@xyflow/react", 1).unwrap();
        assert_eq!(scoped.manager, PackageManager::Npm);
        assert_eq!(scoped.text(), "npm:@xyflow/react");
        assert!(
            PackageRef::parse("crate:serde-json", 1)
                .unwrap()
                .same_package(PackageManager::Crate, "serde_json")
        );
        for bad in ["crate:", "crate:a::", "npm:", "npm:a b", "pip:x"] {
            assert!(PackageRef::parse(bad, 1).is_none(), "{bad}");
        }
    }

    #[test]
    fn effect_sets_and_names() {
        let set = PackageRules::effect_set("net = crate:reqwest, crate:std::net", 2).unwrap();
        assert_eq!(set.name, "net");
        assert_eq!(set.members.len(), 2);
        assert!(PackageRules::effect_set("net crate:reqwest", 2).is_err());
        assert!(PackageRules::effect_set("net = reqwest", 2).is_err());
        assert_eq!(PackageRules::effect_names("none"), Some(Vec::new()));
        assert_eq!(
            PackageRules::effect_names("net, fs"),
            Some(vec!["net".to_string(), "fs".to_string()])
        );
        assert_eq!(PackageRules::effect_names("net, none"), None);
    }
}
