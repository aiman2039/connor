//! What the TUI does with the terminal and other programs, and the unsaved text it
//! keeps.

pub mod clipboard;
pub mod external;
pub mod pace;
pub mod recovery;
pub mod terminal;
pub mod terminal_setup;

pub(crate) fn git_branch(dir: &std::path::Path) -> Option<String> {
    connor_backend::scope::GitHelpers::output(dir, ["branch", "--show-current"])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            let name = String::from_utf8_lossy(&out.stdout);
            if name.trim().is_empty() {
                "detached HEAD".to_string()
            } else {
                name.trim().to_string()
            }
        })
}
