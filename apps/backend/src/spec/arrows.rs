//! The arrow budget of the components flowchart. Above the budget, the proven arrows of
//! the deepest folders collapse into their parent component, one parent at a time, until
//! the arrows fit. An arrow with a finding is never hidden: its ends stay drawn.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ArrowKind {
    Uses,
    Never,
}

/// One `uses` or `never` claim of a spec. `verdict` is set when the claim is not proven.
#[derive(Clone, Debug)]
pub(super) struct Arrow {
    pub from: String,
    pub to: String,
    pub kind: ArrowKind,
    pub verdict: Option<String>,
}

/// An arrow as drawn: `count` > 1 when collapsed arrows merged into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DrawnArrow {
    pub from: String,
    pub to: String,
    pub kind: ArrowKind,
    pub verdict: Option<String>,
    pub count: usize,
}

#[derive(Debug, Default)]
pub(super) struct Collapsed {
    pub arrows: Vec<DrawnArrow>,
    /// Folder -> the folder it is drawn as (itself when not collapsed).
    pub shown: BTreeMap<String, String>,
    /// Parent -> how many folders collapsed into it.
    pub inside: BTreeMap<String, usize>,
    /// Arrows that both start and end inside one collapsed parent.
    pub hidden: usize,
}

pub(super) struct ArrowBudget;

impl ArrowBudget {
    /// Collapses `folders` into parents until the drawn arrows fit `budget`. Folders in
    /// `keep` and the ends of an arrow with a verdict never collapse. The root (`.`) is
    /// never a parent, since everything would collapse into it.
    pub(super) fn apply(
        folders: &[String],
        arrows: &[Arrow],
        keep: &BTreeSet<String>,
        budget: usize,
    ) -> Collapsed {
        let mut pinned = keep.clone();
        for arrow in arrows.iter().filter(|a| a.verdict.is_some()) {
            pinned.insert(arrow.from.clone());
            pinned.insert(arrow.to.clone());
        }
        let mut shown: BTreeMap<String, String> =
            folders.iter().map(|f| (f.clone(), f.clone())).collect();
        while Self::draw(arrows, &shown).0.len() > budget {
            let Some((parent, children)) = Self::next_parent(folders, &shown, &pinned) else {
                break;
            };
            for target in shown.values_mut() {
                if children.contains(target) {
                    target.clone_from(&parent);
                }
            }
        }
        let (arrows, hidden) = Self::draw(arrows, &shown);
        let mut inside = BTreeMap::new();
        for (folder, to) in &shown {
            if folder != to {
                *inside.entry(to.clone()).or_insert(0) += 1;
            }
        }
        Collapsed {
            arrows,
            shown,
            inside,
            hidden,
        }
    }

    /// The deepest parent with shown, unpinned children, and those children.
    fn next_parent(
        folders: &[String],
        shown: &BTreeMap<String, String>,
        pinned: &BTreeSet<String>,
    ) -> Option<(String, BTreeSet<String>)> {
        let visible: BTreeSet<&String> = shown.values().collect();
        let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for child in visible.iter().filter(|f| !pinned.contains(**f)) {
            let parent = folders
                .iter()
                .filter(|p| visible.contains(p) && Self::is_inside(child, p))
                .max_by_key(|p| p.len());
            if let Some(parent) = parent {
                groups
                    .entry(parent.clone())
                    .or_default()
                    .insert((*child).clone());
            }
        }
        groups
            .into_iter()
            .max_by(|(a, _), (b, _)| Self::depth(a).cmp(&Self::depth(b)).then(b.cmp(a)))
    }

    /// Arrows after the mapping, merged by ends and kind, and the count of arrows that
    /// fall inside one parent. An arrow with a verdict is drawn on its own.
    fn draw(arrows: &[Arrow], shown: &BTreeMap<String, String>) -> (Vec<DrawnArrow>, usize) {
        let mut drawn: Vec<DrawnArrow> = Vec::new();
        let mut hidden = 0;
        for arrow in arrows {
            let from = shown.get(&arrow.from).unwrap_or(&arrow.from);
            let to = shown.get(&arrow.to).unwrap_or(&arrow.to);
            if arrow.verdict.is_none() && from == to && arrow.from != arrow.to {
                hidden += 1;
                continue;
            }
            let merge = arrow.verdict.is_none().then(|| {
                drawn.iter_mut().find(|d| {
                    d.verdict.is_none() && d.kind == arrow.kind && &d.from == from && &d.to == to
                })
            });
            if let Some(Some(existing)) = merge {
                existing.count += 1;
                continue;
            }
            drawn.push(DrawnArrow {
                from: from.clone(),
                to: to.clone(),
                kind: arrow.kind,
                verdict: arrow.verdict.clone(),
                count: 1,
            });
        }
        (drawn, hidden)
    }

    fn is_inside(child: &str, parent: &str) -> bool {
        parent != "." && child.len() > parent.len() + 1 && child.starts_with(&format!("{parent}/"))
    }

    fn depth(folder: &str) -> usize {
        folder.matches('/').count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrow(from: &str, to: &str, verdict: Option<&str>) -> Arrow {
        Arrow {
            from: from.to_string(),
            to: to.to_string(),
            kind: ArrowKind::Uses,
            verdict: verdict.map(str::to_string),
        }
    }

    fn folders(arrows: &[Arrow]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for a in arrows {
            for f in [&a.from, &a.to] {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        out
    }

    #[test]
    fn under_the_budget_nothing_collapses() {
        let arrows = vec![arrow("a", "b", None), arrow("a/x", "b", None)];
        let out = ArrowBudget::apply(&folders(&arrows), &arrows, &BTreeSet::new(), 2);
        assert_eq!(out.arrows.len(), 2);
        assert!(out.inside.is_empty());
        assert_eq!(out.hidden, 0);
    }

    #[test]
    fn deepest_children_collapse_first_and_arrows_merge() {
        let arrows = vec![
            arrow("a/x/deep", "b", None),
            arrow("a/x", "b", None),
            arrow("a/y", "b", None),
            arrow("a", "a/y", None),
        ];
        let out = ArrowBudget::apply(&folders(&arrows), &arrows, &BTreeSet::new(), 3);
        // `a/x/deep` folds into `a/x`; its arrow merges with the arrow of `a/x`.
        assert_eq!(out.shown["a/x/deep"], "a/x");
        assert_eq!(out.shown["a/y"], "a/y");
        assert_eq!(out.arrows.len(), 3);
        assert_eq!(out.arrows[0].count, 2);
        let out = ArrowBudget::apply(&folders(&arrows), &arrows, &BTreeSet::new(), 1);
        // Everything folds into `a`; the arrow `a -> a/y` is inside `a`.
        assert_eq!(out.arrows.len(), 1);
        assert_eq!(out.arrows[0].count, 3);
        assert_eq!(out.inside["a"], 3);
        assert_eq!(out.hidden, 1);
    }

    #[test]
    fn an_arrow_with_a_finding_is_never_hidden() {
        let arrows = vec![
            arrow("a/x", "b", Some("violated")),
            arrow("a/y", "b", None),
            arrow("a", "a/x", None),
        ];
        let out = ArrowBudget::apply(&folders(&arrows), &arrows, &BTreeSet::new(), 1);
        assert!(
            out.arrows
                .iter()
                .any(|a| a.from == "a/x" && a.verdict.as_deref() == Some("violated"))
        );
        assert_eq!(out.shown["a/y"], "a");
        assert_eq!(out.shown["a/x"], "a/x");
    }

    #[test]
    fn the_root_is_never_a_parent() {
        let arrows = vec![arrow(".", "a", None), arrow("a", "b", None)];
        let out = ArrowBudget::apply(&folders(&arrows), &arrows, &BTreeSet::new(), 1);
        assert_eq!(out.arrows.len(), 2);
        assert!(out.inside.is_empty());
    }
}
