//! What a thread changed: its worktree diff split into files, with line numbers and
//! without git headers. Drawn as the Changes view: files on the left, one file's changes
//! on the right; one column on a narrow screen.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::view::lines::{ACCENT, DIM, LineHelpers};

/// Width of the file list.
const FILES_WIDTH: usize = 30;
/// Below this width the list becomes one line above the file.
const TWO_COLUMNS: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Add,
    Del,
    Context,
    /// Unchanged lines left out between two changes.
    Gap,
    /// Not a line of the file: "New file", "Binary file".
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    /// The line's number in the new file, or in the old one for a removed line.
    pub number: Option<usize>,
    pub text: String,
}

impl DiffLine {
    fn note(text: &str) -> Self {
        Self {
            kind: DiffKind::Note,
            number: None,
            text: text.to_string(),
        }
    }

    /// `  12 + let x = 1;`
    pub fn numbered(&self) -> String {
        let number = self.number.map_or_else(String::new, |n| n.to_string());
        let mark = match self.kind {
            DiffKind::Add => '+',
            DiffKind::Del => '-',
            DiffKind::Context => ' ',
            DiffKind::Gap => return "   …".to_string(),
            DiffKind::Note => return format!("     {}", self.text),
        };
        format!("{number:>4} {mark} {}", self.text)
    }

    pub fn style(&self) -> Style {
        match self.kind {
            DiffKind::Add => Style::new().fg(Color::Green),
            DiffKind::Del => Style::new().fg(Color::Red),
            DiffKind::Context => Style::new(),
            DiffKind::Gap | DiffKind::Note => DIM,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub lines: Vec<DiffLine>,
}

/// The Changes view of the open thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub files: Vec<ChangedFile>,
    pub selected: usize,
    /// First line shown of the selected file.
    pub scroll: usize,
    pub branch: String,
    /// The diff was cut at the size limit.
    pub truncated: bool,
    /// Why there is nothing to show (no thread, no worktree).
    pub note: Option<String>,
}

impl Changes {
    pub fn file(&self) -> Option<&ChangedFile> {
        self.files.get(self.selected)
    }

    /// ↑ ↓: another file, from its start.
    pub fn select(&mut self, delta: isize) {
        let last = self.files.len().saturating_sub(1);
        let next = self.selected.saturating_add_signed(delta).min(last);
        if next != self.selected {
            self.selected = next;
            self.scroll = 0;
        }
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let last = self.file().map_or(0, |f| f.lines.len().saturating_sub(1));
        self.scroll = self.scroll.saturating_add_signed(delta).min(last);
    }

    /// Selects `path`, or the first file below it.
    pub fn open(&mut self, path: &str) -> Result<(), String> {
        let path = path.trim_start_matches("./").trim_end_matches('/');
        let below = format!("{path}/");
        let at = self
            .files
            .iter()
            .position(|f| f.path == path || f.path.starts_with(&below))
            .ok_or_else(|| format!("`{path}` has no changes in this thread's worktree"))?;
        self.selected = at;
        self.scroll = 0;
        Ok(())
    }

    /// The content of a newer read, at the file and line on screen.
    pub fn renewed(&self, next: Self) -> Self {
        let path = self.file().map(|f| f.path.as_str());
        let at = next
            .files
            .iter()
            .position(|f| Some(f.path.as_str()) == path);
        let mut next = Self {
            selected: at.unwrap_or(0),
            scroll: if at.is_some() { self.scroll } else { 0 },
            ..next
        };
        next.scroll_by(0);
        next
    }
}

pub struct DiffHelpers;

impl DiffHelpers {
    /// Splits a unified diff at each `diff --git` line. Text before the first is dropped.
    pub fn files(diff: &str) -> Vec<ChangedFile> {
        let mut files: Vec<ChangedFile> = Vec::new();
        let mut start = 0;
        let lines: Vec<&str> = diff.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if line.starts_with("diff --git ") {
                if at > start {
                    files.extend(Self::file(&lines[start..at]));
                }
                start = at;
            }
        }
        files.extend(Self::file(&lines[start.min(lines.len())..]));
        files
    }

    fn file(lines: &[&str]) -> Option<ChangedFile> {
        let header = lines.first()?.strip_prefix("diff --git ")?;
        let mut path = header
            .rsplit_once(" b/")
            .map_or(header, |(_, b)| b)
            .to_string();
        // `+++ b/x`, or `--- a/x` for a deleted file, before the first change.
        for line in lines.iter().take_while(|l| !l.starts_with("@@")) {
            if let Some(named) = line
                .strip_prefix("+++ b/")
                .or_else(|| line.strip_prefix("--- a/"))
            {
                path = named.to_string();
            }
        }
        let lines = Self::lines(&lines.join("\n"));
        let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
        Some(ChangedFile {
            path,
            added: count(DiffKind::Add),
            removed: count(DiffKind::Del),
            lines,
        })
    }

    /// The lines of one file's unified diff, numbered, without its headers.
    pub fn lines(diff: &str) -> Vec<DiffLine> {
        let mut out = Vec::new();
        let mut numbers: Option<(usize, usize)> = None;
        for line in diff.lines() {
            if let Some(hunk) = line.strip_prefix("@@ ") {
                if numbers.is_some() {
                    out.push(DiffLine {
                        kind: DiffKind::Gap,
                        number: None,
                        text: String::new(),
                    });
                }
                numbers = Some(Self::starts(hunk));
                continue;
            }
            if numbers.is_none()
                && (line.starts_with("---") || line.starts_with("+++") || line.starts_with("diff "))
            {
                continue;
            }
            let (kind, text) = match line.chars().next() {
                Some('+') => (DiffKind::Add, &line[1..]),
                Some('-') => (DiffKind::Del, &line[1..]),
                Some(' ') => (DiffKind::Context, &line[1..]),
                None if numbers.is_some() => (DiffKind::Context, line),
                _ => {
                    out.extend(Self::header_note(line));
                    continue;
                }
            };
            let number = numbers.as_mut().map(|(old, new)| match kind {
                DiffKind::Del => {
                    *old += 1;
                    *old - 1
                }
                DiffKind::Add => {
                    *new += 1;
                    *new - 1
                }
                _ => {
                    *old += 1;
                    *new += 1;
                    *new - 1
                }
            });
            out.push(DiffLine {
                kind,
                number,
                text: text.replace('\t', "    "),
            });
        }
        out
    }

    /// `-1,2 +3,4 @@ fn x` → (1, 3).
    fn starts(hunk: &str) -> (usize, usize) {
        let mut parts = hunk.split_whitespace().map(|p| {
            let digits = p.trim_start_matches(['-', '+']);
            digits
                .split(',')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(1)
        });
        let old = parts.next().unwrap_or(1);
        (old, parts.next().unwrap_or(1))
    }

    fn header_note(line: &str) -> Option<DiffLine> {
        if line.starts_with("new file") {
            Some(DiffLine::note("New file"))
        } else if line.starts_with("deleted file") {
            Some(DiffLine::note("Deleted"))
        } else if let Some(from) = line.strip_prefix("rename from ") {
            Some(DiffLine::note(&format!("Moved from {from}")))
        } else if line.starts_with("Binary files") {
            Some(DiffLine::note("Binary file"))
        } else {
            None
        }
    }

    /// The Changes view as `height` lines.
    pub fn view(changes: &Changes, width: usize, height: usize) -> Vec<Line<'static>> {
        let Some(file) = changes.file() else {
            let text = changes.note.as_deref().unwrap_or("No changes yet.");
            return LineHelpers::wrap(text, width.saturating_sub(2))
                .into_iter()
                .map(|l| Line::raw(format!(" {l}")))
                .collect();
        };
        // The rule and the summary below.
        let room = height.saturating_sub(2);
        let mut lines = if width < TWO_COLUMNS {
            Self::narrow(changes, file, width, room)
        } else {
            Self::wide(changes, file, width, room)
        };
        lines.resize(room, Line::raw(""));
        lines.push(Line::styled("─".repeat(width), DIM));
        let count = match changes.files.len() {
            1 => "1 file changed".to_string(),
            n => format!("{n} files changed"),
        };
        let cut = if changes.truncated {
            "   the diff was cut at the size limit"
        } else {
            ""
        };
        let summary = format!(
            " {count} in this thread's own copy, branch {}{cut}",
            changes.branch
        );
        lines.push(Line::styled(LineHelpers::cut(&summary, width), DIM));
        lines
    }

    fn wide(
        changes: &Changes,
        file: &ChangedFile,
        width: usize,
        room: usize,
    ) -> Vec<Line<'static>> {
        let mut list: Vec<Line<'static>> = Vec::new();
        for (at, f) in changes.files.iter().enumerate() {
            let selected = at == changes.selected;
            let (folder, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
            let counts = format!("+{} −{}", f.added, f.removed);
            let room = FILES_WIDTH.saturating_sub(counts.chars().count() + 5);
            let name = LineHelpers::cut(name, room);
            let mark = if selected { "›" } else { " " };
            let style = if selected {
                ACCENT.add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let mut spans = vec![Span::styled(format!(" {mark} {name:<room$} "), style)];
            spans.extend(LineHelpers::counts(f.added, f.removed));
            list.push(Line::from(spans));
            let folder = if folder.is_empty() { "." } else { folder };
            list.push(Line::styled(
                format!("   {}", LineHelpers::cut(folder, FILES_WIDTH - 4)),
                DIM,
            ));
        }
        // The selected file (two rows) stays on screen.
        let from = (changes.selected * 2 + 2).saturating_sub(room);
        let text_width = width.saturating_sub(FILES_WIDTH + 3);
        let mut right = vec![
            Line::styled(
                LineHelpers::cut(&file.path, text_width),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Line::raw(""),
        ];
        right.extend(Self::body(changes, file, text_width));
        (0..room)
            .map(|row| {
                let left = list.get(from + row).cloned().unwrap_or_default();
                let used = left.width();
                let mut spans = left.spans;
                for span in &mut spans {
                    span.style = left.style.patch(span.style);
                }
                spans.push(Span::raw(" ".repeat(FILES_WIDTH.saturating_sub(used))));
                spans.push(Span::styled("│ ", DIM));
                if let Some(line) = right.get(row) {
                    spans.extend(
                        line.spans
                            .iter()
                            .map(|s| Span::styled(s.content.clone(), line.style.patch(s.style))),
                    );
                }
                Line::from(spans)
            })
            .collect()
    }

    fn narrow(
        changes: &Changes,
        file: &ChangedFile,
        width: usize,
        room: usize,
    ) -> Vec<Line<'static>> {
        let at = format!("{}/{}  ", changes.selected + 1, changes.files.len());
        let counts = LineHelpers::counts(file.added, file.removed);
        let used: usize = counts.iter().map(Span::width).sum();
        let path_room = width.saturating_sub(at.len() + used + 4);
        let mut head = vec![
            Span::styled(format!(" {at}"), DIM),
            Span::styled(
                LineHelpers::cut(&file.path, path_room),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
        ];
        head.extend(counts);
        let mut lines = vec![Line::from(head), Line::raw("")];
        lines.extend(Self::body(changes, file, width));
        lines.truncate(room);
        lines
    }

    fn body(changes: &Changes, file: &ChangedFile, width: usize) -> Vec<Line<'static>> {
        file.lines
            .iter()
            .skip(changes.scroll)
            .map(|l| Line::styled(LineHelpers::cut(&l.numbered(), width), l.style()))
            .collect()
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
@@ -9,2 +10,2 @@ fn x
 same
-nine
+ten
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

    fn changes() -> Changes {
        Changes {
            files: DiffHelpers::files(DIFF),
            branch: "connor/t1".into(),
            ..Changes::default()
        }
    }

    #[test]
    fn files_have_counts_and_numbered_lines_without_git_headers() {
        let files = changes().files;
        let got: Vec<(&str, usize, usize)> = files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(
            got,
            [("a/f.txt", 3, 2), ("b/new.txt", 1, 0), ("c/old.txt", 0, 1)]
        );
        let lines: Vec<String> = files[0].lines.iter().map(DiffLine::numbered).collect();
        assert_eq!(
            lines,
            [
                "   1 - hello",
                "   1 + changed",
                "   2 + --- not a marker",
                "   …",
                "  10   same",
                "  10 - nine",
                "  11 + ten",
            ]
        );
        assert_eq!(files[1].lines[0].text, "New file");
        assert_eq!(files[2].lines[0].text, "Deleted");
        assert!(DiffHelpers::files("").is_empty());
    }

    #[test]
    fn a_file_is_opened_by_path_or_folder_and_kept_on_a_new_read() {
        let mut view = changes();
        view.open("./c/").unwrap();
        assert_eq!(view.selected, 2);
        assert!(
            view.open("zzz")
                .unwrap_err()
                .contains("`zzz` has no changes")
        );
        view.open("a/f.txt").unwrap();
        view.scroll_by(3);
        let mut next = changes();
        next.files.remove(1);
        next.files.rotate_left(1);
        let view = view.renewed(next);
        assert_eq!(
            (view.file().unwrap().path.as_str(), view.scroll),
            ("a/f.txt", 3)
        );
        let mut view = view;
        view.select(-1);
        assert_eq!((view.selected, view.scroll), (0, 0));
        view.scroll_by(99);
        assert_eq!(view.scroll, 1);
    }

    #[test]
    fn wide_shows_the_files_beside_the_diff_and_narrow_one_file() {
        let text = |width| {
            DiffHelpers::view(&changes(), width, 14)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        let wide = text(100);
        assert_eq!(wide.len(), 14);
        assert!(
            wide[0].starts_with(" › f.txt") && wide[0].contains("+3 −2"),
            "{wide:#?}"
        );
        assert!(wide[0].ends_with("│ a/f.txt"), "{wide:#?}");
        assert!(wide[2].contains("│    1 - hello"), "{wide:#?}");
        assert!(wide[13].contains("3 files changed"), "{wide:#?}");
        let narrow = text(60);
        assert_eq!(narrow[0], " 1/3  a/f.txt  +3 −2");
        assert_eq!(narrow[2], "   1 - hello");
        assert!(wide.iter().chain(&narrow).all(|l| l.chars().count() <= 100));
        assert!(narrow.iter().all(|l| l.chars().count() <= 60));
        let empty = DiffHelpers::view(&Changes::default(), 60, 10);
        assert_eq!(empty[0].to_string(), " No changes yet.");
    }
}
