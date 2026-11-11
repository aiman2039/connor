//! `icon <name>`: the picture of a component on the chart card and in the inspector.
//! Names are Lucide icons (ISC) in kebab case; the web UI draws them
//! (`apps/frontend/src/files/componentIcons.ts`, which a test keeps in step with this list).

/// The icons a spec may name, sorted.
pub const ICONS: &[&str] = &[
    "bell",
    "book",
    "bot",
    "box",
    "brain",
    "chart-bar",
    "clock",
    "cloud",
    "code",
    "cpu",
    "database",
    "eye",
    "file-text",
    "git-branch",
    "globe",
    "hard-drive",
    "key",
    "layers",
    "list-checks",
    "lock",
    "map",
    "message-square",
    "monitor",
    "network",
    "package",
    "plug",
    "scale",
    "search",
    "server",
    "settings",
    "shield",
    "sparkles",
    "terminal",
    "users",
    "workflow",
    "wrench",
    "zap",
];

/// The error for an unknown icon name, or `None` when the spec may use it.
pub(super) fn check(name: &str) -> Option<String> {
    if ICONS.binary_search(&name).is_ok() {
        return None;
    }
    Some(format!(
        "unknown icon `{name}`; one of: {}",
        ICONS.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_sorted_and_unique_so_lookups_work() {
        assert!(ICONS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn known_names_pass_and_others_list_the_choices() {
        assert_eq!(check("database"), None);
        let message = check("Database").unwrap();
        assert!(message.starts_with("unknown icon `Database`; one of: bell, book,"));
    }
}
