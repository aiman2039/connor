//! Which notifications Connor sends when a thread needs the user, from the layered
//! setting (`notify`) and its variable.

use serde::Serialize;

/// `CONNOR_NOTIFY`: unset, `on` or `all` = every kind; `off` = none (quiet mode); else a
/// comma list of kinds, `blocked` (waits for an approval) and `done` (a run finished or
/// failed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NotifySettings {
    pub blocked: bool,
    pub done: bool,
}

impl NotifySettings {
    pub fn from_env() -> Self {
        let notify = super::LayeredSettings::var("CONNOR_NOTIFY");
        Self::parse(notify.as_deref())
    }

    /// The settings for the value of `CONNOR_NOTIFY`.
    #[must_use]
    pub fn parse(notify: Option<&str>) -> Self {
        let value = notify.unwrap_or("").trim().to_ascii_lowercase();
        let (blocked, done) = match value.as_str() {
            "" | "on" | "all" => (true, true),
            "off" => (false, false),
            list => {
                let kinds: Vec<&str> = list.split(',').map(str::trim).collect();
                (kinds.contains(&"blocked"), kinds.contains(&"done"))
            }
        };
        Self { blocked, done }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_turn_on_and_off() {
        let kinds = |v| {
            let s = NotifySettings::parse(v);
            (s.blocked, s.done)
        };
        assert_eq!(kinds(None), (true, true));
        assert_eq!(kinds(Some("on")), (true, true));
        assert_eq!(kinds(Some(" OFF ")), (false, false));
        assert_eq!(kinds(Some("blocked")), (true, false));
        assert_eq!(kinds(Some("done, blocked")), (true, true));
        assert_eq!(kinds(Some("done")), (false, true));
    }
}
