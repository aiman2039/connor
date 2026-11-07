//! The thread list as a tree: forks and handoffs sit under their parent.

use std::collections::{HashMap, HashSet};

use connor_backend::agent::ThreadHeader;

/// One visible row of the thread list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub id: String,
    pub depth: usize,
    pub label: String,
}

pub struct TreeHelpers;

impl TreeHelpers {
    /// Rows in display order: each root (oldest first), then its children depth-first.
    /// A thread whose parent is not in the list is a root.
    pub fn rows(headers: &[ThreadHeader]) -> Vec<TreeRow> {
        let ids: HashSet<&str> = headers.iter().map(|h| h.id.as_str()).collect();
        let mut children: HashMap<&str, Vec<&ThreadHeader>> = HashMap::new();
        let mut roots = Vec::new();
        for header in headers {
            match header.parent.as_deref().filter(|p| ids.contains(p)) {
                Some(parent) => children.entry(parent).or_default().push(header),
                None => roots.push(header),
            }
        }
        let by_age = |a: &&ThreadHeader, b: &&ThreadHeader| {
            (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id))
        };
        roots.sort_by(by_age);
        for list in children.values_mut() {
            list.sort_by(by_age);
        }
        // A parent cycle leaves threads unreachable from a root: they come last, as roots.
        let mut rest: Vec<&ThreadHeader> = headers.iter().rev().collect();
        let mut rows = Vec::with_capacity(headers.len());
        let mut stack: Vec<(&ThreadHeader, usize)> =
            roots.into_iter().rev().map(|h| (h, 0)).collect();
        let mut seen = HashSet::new();
        while let Some((header, depth)) = stack.pop().or_else(|| rest.pop().map(|h| (h, 0))) {
            if !seen.insert(header.id.as_str()) {
                continue;
            }
            rows.push(TreeRow {
                id: header.id.clone(),
                depth,
                label: Self::label(header),
            });
            if let Some(kids) = children.get(header.id.as_str()) {
                stack.extend(kids.iter().rev().map(|k| (*k, depth + 1)));
            }
        }
        rows
    }

    /// The title (`/rename`), else the goal, else the short id.
    fn label(header: &ThreadHeader) -> String {
        let label = header.label().map_or_else(
            || format!("({})", &header.id[..header.id.len().min(8)]),
            str::to_string,
        );
        if header.archived {
            format!("{label} [archived]")
        } else {
            label
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(id: &str, parent: Option<&str>, created_ms: u64) -> ThreadHeader {
        ThreadHeader {
            title: None,
            id: id.into(),
            goal: if id == "c" {
                String::new()
            } else {
                format!("goal {id}")
            },
            provider: "anthropic".into(),
            model: "m".into(),
            effort: None,
            created_ms,
            parent: parent.map(str::to_string),
            worktree: None,
            delegated_by_call: None,
            archived: false,
        }
    }

    #[test]
    fn children_follow_their_parent_and_orphans_are_roots() {
        let named = ThreadHeader {
            title: Some("Named b".into()),
            ..header("b", None, 2)
        };
        let headers = [
            header("a", None, 1),
            named,
            header("a2", Some("a"), 5),
            header("a1", Some("a"), 3),
            header("a1x", Some("a1"), 4),
            header("c", Some("gone"), 6),
        ];
        let rows = TreeHelpers::rows(&headers);
        let order: Vec<(&str, usize)> = rows.iter().map(|r| (r.id.as_str(), r.depth)).collect();
        assert_eq!(
            order,
            [
                ("a", 0),
                ("a1", 1),
                ("a1x", 2),
                ("a2", 1),
                ("b", 0),
                ("c", 0)
            ]
        );
        assert_eq!(rows[0].label, "goal a");
        assert_eq!(rows[4].label, "Named b", "the title wins over the goal");
        assert_eq!(rows[5].label, "(c)");
    }
}
