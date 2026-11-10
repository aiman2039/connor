//! Which notifications Connor sends when a thread needs the user, from the layered
//! settings (`notify`, `notify.os`) and their variables.

use serde::Serialize;

/// `CONNOR_NOTIFY`: unset, `on` or `all` = every kind; `off` = none (quiet mode); else a
/// comma list of kinds, `blocked` (waits for an approval) and `done` (a run finished or
/// failed). `CONNOR_NOTIFY_OS=on` (or the setting `notify.os`) adds macOS notifications
/// from `connor serve`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct NotifySettings {
    pub blocked: bool,
    pub done: bool,
    /// `connor serve` also shows a macOS notification (through `osascript`).
    pub os: bool,
}

impl NotifySettings {
    pub fn from_env() -> Self {
        let notify = super::LayeredSettings::var("CONNOR_NOTIFY");
        let os = super::LayeredSettings::var("CONNOR_NOTIFY_OS");
        Self::parse(notify.as_deref(), os.as_deref())
    }

    /// The settings for the values of `CONNOR_NOTIFY` and `CONNOR_NOTIFY_OS`.
    #[must_use]
    pub fn parse(notify: Option<&str>, os: Option<&str>) -> Self {
        let value = notify.unwrap_or("").trim().to_ascii_lowercase();
        let (blocked, done) = match value.as_str() {
            "" | "on" | "all" => (true, true),
            "off" => (false, false),
            list => {
                let kinds: Vec<&str> = list.split(',').map(str::trim).collect();
                (kinds.contains(&"blocked"), kinds.contains(&"done"))
            }
        };
        let os = cfg!(target_os = "macos")
            && os.is_some_and(|v| v.trim().eq_ignore_ascii_case("on"))
            && (blocked || done);
        Self { blocked, done, os }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_turn_on_and_off() {
        let kinds = |v| {
            let s = NotifySettings::parse(v, None);
            (s.blocked, s.done)
        };
        assert_eq!(kinds(None), (true, true));
        assert_eq!(kinds(Some("on")), (true, true));
        assert_eq!(kinds(Some(" OFF ")), (false, false));
        assert_eq!(kinds(Some("blocked")), (true, false));
        assert_eq!(kinds(Some("done, blocked")), (true, true));
        assert_eq!(kinds(Some("done")), (false, true));
    }

    #[test]
    fn os_notifications_are_opt_in_and_only_on_macos() {
        assert!(!NotifySettings::parse(None, None).os);
        assert_eq!(
            NotifySettings::parse(None, Some("on")).os,
            cfg!(target_os = "macos")
        );
        assert!(!NotifySettings::parse(Some("off"), Some("on")).os, "quiet");
    }
}
