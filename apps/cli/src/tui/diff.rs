//! The `/diff` view: a thread's worktree diff split into files with +/- counts, a file
//! list on the left and the colored diff on the right. ↑↓ PgUp PgDn scroll, ←/→ switch
//! files, Enter jumps to the selected file.

use connor_backend::agent::WorktreeDiff;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::lines::LineHelpers;
use super::state::Overlay;

/// Width of the file list in the diff overlay.
const FILES_WIDTH: u16 = 36;

/// How a diff line is colored (the web's `diffLineClass`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    File,
    Hunk,
    Add,
    Del,
    Context,
}

/// One file of the diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    /// Its first line in the overlay.
    pub start: usize,
}

/// Files of the diff overlay and the selected one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffNav {
    pub files: Vec<DiffFile>,
    pub selected: usize,
}

impl DiffNav {
    /// Selects the file that holds line `scroll`.
    pub fn follow(&mut self, scroll: usize) {
        self.selected = self
            .files
            .iter()
            .rposition(|f| f.start <= scroll)
            .unwrap_or(0);
    }
}

/// One file's part of a unified diff.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FilePart {
    path: String,
    added: usize,
    removed: usize,
    lines: Vec<String>,
}

pub struct DiffHelpers;

impl DiffHelpers {
    pub fn kind(line: &str) -> LineKind {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff --git") {
            LineKind::File
        } else if line.starts_with("@@") {
            LineKind::Hunk
        } else if line.starts_with('+') {
            LineKind::Add
        } else if line.starts_with('-') {
            LineKind::Del
        } else {
            LineKind::Context
        }
    }

    /// The overlay for a worktree diff; `only` keeps one file (or the files of a folder).
    pub fn overlay(diff: &WorktreeDiff, only: Option<&str>) -> Result<Overlay, String> {
        let mut parts = Self::split(&diff.diff);
        if let Some(only) = only {
            let only = only.trim_start_matches("./").trim_end_matches('/');
            parts.retain(|p| p.path == only || p.path.starts_with(&format!("{only}/")));
            if parts.is_empty() {
                return Err(format!("`{only}` has no changes in this thread's worktree"));
            }
        }
        let base = &diff.base[..diff.base.len().min(10)];
        let title = format!("Diff {} vs {base}", diff.branch);
        if parts.is_empty() {
            return Ok(Overlay::new(&title, vec!["No changes yet.".to_string()]));
        }
        let mut lines = Vec::new();
        let mut files = Vec::new();
        for part in parts {
            let FilePart {
                path,
                added,
                removed,
                lines: part_lines,
            } = part;
            files.push(DiffFile {
                path,
                added,
                removed,
                start: lines.len(),
            });
            lines.extend(part_lines);
        }
        if diff.truncated {
            lines.push("! the diff was cut at the size limit".to_string());
        }
        let mut overlay = Overlay::new(&title, lines);
        overlay.diff = Some(DiffNav { files, selected: 0 });
        Ok(overlay)
    }

    /// Splits a unified diff at each `diff --git` line. Text before the first one is
    /// dropped.
    fn split(diff: &str) -> Vec<FilePart> {
        let mut parts: Vec<FilePart> = Vec::new();
        let mut in_hunk = false;
        for line in diff.lines() {
            if let Some(header) = line.strip_prefix("diff --git ") {
                parts.push(FilePart {
                    path: Self::header_path(header),
                    added: 0,
                    removed: 0,
                    lines: Vec::new(),
                });
                in_hunk = false;
            }
            let Some(part) = parts.last_mut() else {
                continue;
            };
            if line.starts_with("@@") {
                in_hunk = true;
            } else if !in_hunk {
                if let Some(path) = Self::marker_path(line) {
                    part.path = path;
                }
            } else if line.starts_with('+') {
                part.added += 1;
            } else if line.starts_with('-') {
                part.removed += 1;
            }
            part.lines.push(line.to_string());
        }
        parts
    }

    /// `a/x b/x` → `x`.
    fn header_path(header: &str) -> String {
        header
            .rsplit_once(" b/")
            .map_or(header, |(_, b)| b)
            .to_string()
    }

    /// The path of a `+++ b/x` line, or of `--- a/x` (a deleted file has `+++ /dev/null`).
    fn marker_path(line: &str) -> Option<String> {
        line.strip_prefix("+++ b/")
            .or_else(|| line.strip_prefix("--- a/"))
            .map(str::to_string)
    }

    /// Draws a diff overlay: files on the left, the diff on the right.
    pub fn draw(frame: &mut Frame<'_>, view: &Overlay, nav: &DiffNav, area: Rect) {
        let block = Block::new()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(Color::Cyan))
            .title(format!(
                " {} (↑↓ scroll, ←→ file, Enter jump, q closes) ",
                view.title
            ));
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let [list_area, text_area] =
            Layout::horizontal([Constraint::Length(FILES_WIDTH), Constraint::Min(10)]).areas(inner);
        let width = usize::from(list_area.width.saturating_sub(1));
        let items: Vec<ListItem<'_>> = nav
            .files
            .iter()
            .map(|f| {
                let counts = format!("+{} -{} ", f.added, f.removed);
                let path = LineHelpers::cut(&f.path, width.saturating_sub(counts.len()));
                ListItem::new(Line::from(vec![
                    Span::styled(counts, Style::new().fg(Color::DarkGray)),
                    Span::raw(path),
                ]))
            })
            .collect();
        let list = List::new(items)
            .block(Block::new().borders(Borders::RIGHT))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default().with_selected(Some(nav.selected));
        frame.render_stateful_widget(list, list_area, &mut state);
        let lines: Vec<Line<'_>> = view
            .lines
            .iter()
            .skip(view.scroll)
            .take(usize::from(text_area.height))
            .map(|l| Line::styled(l.as_str(), Self::style(Self::kind(l))))
            .collect();
        frame.render_widget(Paragraph::new(lines), text_area);
    }

    fn style(kind: LineKind) -> Style {
        match kind {
            LineKind::File => Style::new().add_modifier(Modifier::BOLD),
            LineKind::Hunk => Style::new().fg(Color::Cyan),
            LineKind::Add => Style::new().fg(Color::Green),
            LineKind::Del => Style::new().fg(Color::Red),
            LineKind::Context => Style::new(),
        }
    }
}

impl Overlay {
    /// ←/→ in a diff overlay: select the previous or next file and scroll to it.
    pub fn move_file(&mut self, delta: isize) {
        let Some(nav) = &mut self.diff else {
            return;
        };
        let last = nav.files.len().saturating_sub(1);
        nav.selected = nav.selected.saturating_add_signed(delta).min(last);
        if let Some(file) = nav.files.get(nav.selected) {
            self.scroll = file.start;
        }
    }

    /// Enter in a diff overlay: scroll to the start of the selected file.
    pub fn jump_file(&mut self) {
        if let Some(file) = self.diff.as_ref().and_then(|n| n.files.get(n.selected)) {
            self.scroll = file.start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
diff --git a/a/f.txt b/a/f.txt
index ce01362..5ea2ed4 100644
--- a/a/f.txt
+++ b/a/f.txt
@@ -1 +1,2 @@
-hello
+changed
+--- not a marker
diff --git a/b/new.txt b/b/new.txt
new file mode 100644
--- /dev/null
+++ b/b/new.txt
@@ -0,0 +1 @@
+new
diff --git a/c/old.txt b/c/old.txt
deleted file mode 100644
--- a/c/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-old
";

    fn worktree_diff(diff: &str) -> WorktreeDiff {
        WorktreeDiff {
            branch: "connor/t1".into(),
            base: "0123456789abcdef".into(),
            files: Vec::new(),
            diff: diff.into(),
            truncated: false,
            uncommitted: 0,
        }
    }

    #[test]
    fn splits_files_with_counts_and_starts() {
        let view = DiffHelpers::overlay(&worktree_diff(DIFF), None).unwrap();
        let nav = view.diff.as_ref().unwrap();
        let got: Vec<(&str, usize, usize, usize)> = nav
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.removed, f.start))
            .collect();
        assert_eq!(
            got,
            [
                ("a/f.txt", 2, 1, 0),
                ("b/new.txt", 1, 0, 8),
                ("c/old.txt", 0, 1, 14)
            ]
        );
        assert!(view.lines[8].starts_with("diff --git a/b/new.txt"));
        assert_eq!(view.title, "Diff connor/t1 vs 0123456789");
    }

    #[test]
    fn files_switch_jump_and_follow_the_scroll() {
        let mut view = DiffHelpers::overlay(&worktree_diff(DIFF), None).unwrap();
        view.move_file(1);
        assert_eq!(view.scroll, 8);
        view.move_file(5);
        assert_eq!((view.scroll, view.diff.as_ref().unwrap().selected), (14, 2));
        view.scroll = 3;
        view.diff.as_mut().unwrap().follow(9);
        assert_eq!(view.diff.as_ref().unwrap().selected, 1);
        view.jump_file();
        assert_eq!(view.scroll, 8);
        view.move_file(-4);
        assert_eq!(view.scroll, 0);
    }

    #[test]
    fn one_path_empty_diff_and_missing_path() {
        let diff = worktree_diff(DIFF);
        let one = DiffHelpers::overlay(&diff, Some("./b/new.txt")).unwrap();
        let nav = one.diff.as_ref().unwrap();
        assert_eq!(nav.files.len(), 1);
        assert_eq!(one.lines.len(), 6);
        let folder = DiffHelpers::overlay(&diff, Some("c/")).unwrap();
        assert_eq!(folder.diff.unwrap().files[0].path, "c/old.txt");
        let err = DiffHelpers::overlay(&diff, Some("zzz")).unwrap_err();
        assert!(err.contains("`zzz` has no changes"), "{err}");

        let empty = DiffHelpers::overlay(&worktree_diff(""), None).unwrap();
        assert_eq!(empty.lines, ["No changes yet."]);
        assert!(empty.diff.is_none());
    }

    #[test]
    fn draws_the_file_list_and_a_colored_diff() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let view = DiffHelpers::overlay(&worktree_diff(DIFF), None).unwrap();
        let nav = view.diff.clone().unwrap();
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal
            .draw(|f| DiffHelpers::draw(f, &view, &nav, f.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y: u16| -> String { (0..100).map(|x| buffer[(x, y)].symbol()).collect() };
        assert!(row(1).contains("+2 -1 a/f.txt"), "{}", row(1));
        assert!(row(3).contains("+0 -1 c/old.txt"), "{}", row(3));
        let line = row(7);
        let x = line[..line.find("+changed").unwrap()].chars().count() as u16;
        assert_eq!(buffer[(x, 7)].fg, Color::Green);
    }

    #[test]
    fn line_kinds_match_the_web() {
        assert_eq!(DiffHelpers::kind("diff --git a/x b/x"), LineKind::File);
        assert_eq!(DiffHelpers::kind("+++ b/x"), LineKind::File);
        assert_eq!(DiffHelpers::kind("@@ -1 +1 @@"), LineKind::Hunk);
        assert_eq!(DiffHelpers::kind("+x"), LineKind::Add);
        assert_eq!(DiffHelpers::kind("-x"), LineKind::Del);
        assert_eq!(DiffHelpers::kind(" x"), LineKind::Context);
    }
}
