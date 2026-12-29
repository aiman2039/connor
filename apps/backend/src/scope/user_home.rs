//! The user's home folder, and new ids.

use std::path::PathBuf;

/// Where `~/.connor` is.
pub struct UserHome;

impl UserHome {
    /// `HOME`; on Windows, which does not set it, else `USERPROFILE`.
    #[must_use]
    pub fn dir() -> Option<PathBuf> {
        Self::find(cfg!(windows), |name| std::env::var_os(name))
    }

    fn find(windows: bool, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
        let set = |name| var(name).filter(|dir| !dir.is_empty()).map(PathBuf::from);
        set("HOME").or_else(|| set("USERPROFILE").filter(|_| windows))
    }
}

/// Ids of threads, requests and calls.
pub struct NewId;

impl NewId {
    /// A UUID v7: ids sort by the time they were made. Its first digits are that time, so it
    /// must not be shortened, and it is no secret.
    #[must_use]
    pub fn next() -> String {
        uuid::Uuid::now_v7().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_falls_back_to_its_own_home_variable() {
        let profile = |name: &str| (name == "USERPROFILE").then(|| "C:/Users/u".into());
        let home = PathBuf::from("C:/Users/u");
        assert_eq!(UserHome::find(true, profile), Some(home));
        assert_eq!(UserHome::find(false, profile), None);
        let both = |name: &str| Some(if name == "HOME" { "/h" } else { "/p" }.into());
        assert_eq!(UserHome::find(true, both), Some(PathBuf::from("/h")));
        let empty = |_: &str| Some("".into());
        assert_eq!(UserHome::find(true, empty), None);
    }

    #[test]
    fn new_ids_sort_by_time() {
        let ids: Vec<String> = (0..1000).map(|_| NewId::next()).collect();
        assert!(ids.is_sorted_by(|a, b| a < b));
        assert_eq!(ids[0].len(), 36);
    }
}
