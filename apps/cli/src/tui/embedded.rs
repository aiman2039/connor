//! The in-app vim editor: a buffer, the `editor::vim` engine and the highlight
//! cache. The main loop routes keys here while it is open; the controller
//! handles its effects (save, quit) and [`crate::tui::view::editor_view`] draws it.

use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use editor::cells;
use editor::doc::{Buffer, Doc};
use editor::vim::{Effect, Key as VimKey, ModalEngine, Mode, ViewScroll, VimEngine};
use highlight::{Language, Span as HighlightSpan};

use crate::tui::system::external::{EditRequest, EditTarget};
use connor_backend::agent::KeptFor;

/// The terminal size in cells; a size not set yet uses the renderer's default.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub width: usize,
    pub height: usize,
}

impl Screen {
    pub fn new(size: (u16, u16)) -> Self {
        let (width, height) = match size {
            (0, _) | (_, 0) => (96, 28),
            size => size,
        };
        Self {
            width: usize::from(width),
            height: usize::from(height),
        }
    }

    /// Rows for the buffer: all but the status line and the command line.
    pub fn body_rows(self) -> usize {
        self.height.saturating_sub(2).max(1)
    }
}

/// What the editor is open on: the path shown in the title, the language of
/// its highlighting, and the text it started from.
pub struct EmbeddedEditor {
    pub request: EditRequest,
    pub doc: Doc,
    pub engine: VimEngine,
    /// First visible line.
    pub top: usize,
    /// First visible display cell of every line.
    pub left: usize,
    /// The file as it was on disk when it was opened, saved or reloaded (`None`: no file).
    pub on_disk: Option<String>,
    /// The content hash at the last save (or open): unequal means unsaved changes.
    saved_hash: u64,
    /// Cached `doc.content_hash() != saved_hash`, refreshed after edits and saves.
    dirty: bool,
    pub message: Option<String>,
    language: Language,
    /// Per-line highlight spans for `highlight_revision`, while it is current.
    pub spans: Option<Vec<Vec<HighlightSpan>>>,
    highlight_revision: Option<u64>,
}

impl fmt::Debug for EmbeddedEditor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddedEditor")
            .field("title", &self.title())
            .field("top", &self.top)
            .field("dirty", &self.dirty())
            .finish_non_exhaustive()
    }
}

impl EmbeddedEditor {
    pub fn new(request: EditRequest, on_disk: Option<String>) -> Self {
        let language = match &request.target {
            EditTarget::Spec { .. } | EditTarget::Plan | EditTarget::Fleet => Language::Markdown,
            EditTarget::Meta { .. } | EditTarget::Kept(_) => Language::Json,
            EditTarget::Summary | EditTarget::Context | EditTarget::Lasting { .. } => {
                Language::Markdown
            }
            EditTarget::History { markdown: true, .. } => Language::Markdown,
            EditTarget::History { .. } => Language::Plain,
            EditTarget::File { path } => highlight::language_for_path(path),
        };
        let doc = Doc::new(request.text.clone());
        let saved_hash = doc.content_hash();
        let mut editor = Self {
            request,
            doc,
            engine: VimEngine::new(),
            top: 0,
            left: 0,
            on_disk,
            saved_hash,
            dirty: false,
            message: None,
            language,
            spans: None,
            highlight_revision: None,
        };
        editor.refresh_highlight();
        editor
    }

    /// The path shown in the status line.
    pub fn title(&self) -> String {
        match &self.request.target {
            EditTarget::Spec { folder } => format!("{folder}/.connor.md"),
            EditTarget::Meta { folder } if folder == "." => ".connor.jsonc".to_string(),
            EditTarget::Meta { folder } => format!("{folder}/.connor.jsonc"),
            EditTarget::Plan => "plan".to_string(),
            EditTarget::Fleet => "new fleet".to_string(),
            EditTarget::Summary => "summary".to_string(),
            EditTarget::Context => "text for the next message".to_string(),
            EditTarget::Lasting { .. } => "text for every message".to_string(),
            EditTarget::History { place, .. } => format!("message {}", place.message + 1),
            EditTarget::File { path } => path.clone(),
            EditTarget::Kept(kept) => match kept {
                KeptFor::Project => "context.json of this project".to_string(),
                KeptFor::Everywhere => "context.json of every project".to_string(),
            },
        }
    }

    /// True when the buffer differs from the last saved (or opened) text.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    fn refresh_dirty(&mut self) {
        self.dirty = self.doc.content_hash() != self.saved_hash;
    }

    /// The text to write: one final newline is the editor's, not the content's.
    pub fn text_for_save(&self) -> String {
        let mut text = self.doc.text();
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        text
    }

    pub fn mark_saved(&mut self) {
        self.saved_hash = self.doc.content_hash();
        self.dirty = false;
    }

    /// `:e` / `:e!`: start again from `text`, the file as it is on disk now.
    pub fn reload(&mut self, text: String) {
        self.doc = Doc::new(text.clone());
        self.on_disk = Some(text);
        self.engine = VimEngine::new();
        self.top = 0;
        self.left = 0;
        self.saved_hash = self.doc.content_hash();
        self.dirty = false;
        self.highlight_revision = None;
        self.refresh_highlight();
    }

    /// The text as another editor left it; not saved yet.
    pub fn replace_text(&mut self, text: String) {
        self.doc = Doc::new(text);
        self.engine = VimEngine::new();
        (self.top, self.left) = (0, 0);
        self.refresh_dirty();
        self.highlight_revision = None;
        self.refresh_highlight();
    }

    pub fn set_message(&mut self, text: impl Into<String>) {
        self.message = Some(text.into());
    }

    pub fn mode(&self) -> Mode {
        self.engine.mode()
    }

    /// Report the visible lines and clear the last command's message before a key.
    pub fn begin_key(&mut self, rows: usize) {
        self.message = None;
        self.engine
            .set_viewport(self.top, self.top.saturating_add(rows.saturating_sub(1)));
    }

    /// Run one mapped key and return the engine's effects. Typed chars in
    /// Insert mode go through `type_text` (the engine reads them as text);
    /// every other key is an engine key.
    pub fn press(&mut self, key: VimKey) -> Vec<Effect> {
        let effects = if self.engine.mode() == Mode::Insert
            && let VimKey::Char(c) = key
        {
            self.engine.type_text(&mut self.doc, &c.to_string())
        } else {
            self.engine.press_key(&mut self.doc, key)
        };
        self.refresh_dirty();
        effects
    }

    /// Pasted text is text, never keys. Normal mode puts it at the cursor and stays Normal,
    /// like `"+P` of vim.
    pub fn paste(&mut self, text: &str) {
        if self.engine.mode() == Mode::Insert {
            self.engine.type_text(&mut self.doc, text);
        } else if self.engine.mode() == Mode::Normal {
            self.engine.press_key(&mut self.doc, VimKey::Char('i'));
            self.engine.type_text(&mut self.doc, text);
            self.engine.press_key(&mut self.doc, VimKey::Escape);
        } else {
            self.set_message("press Esc first, then paste");
        }
        self.refresh_dirty();
    }

    /// Apply a scroll request, keep the cursor in view, and refresh highlighting.
    pub fn after_key(&mut self, screen: Screen) {
        let rows = screen.body_rows();
        let cursor = self.engine.cursor();
        if let Some(scroll) = self.engine.take_view_scroll() {
            let signed = |delta: isize| -> usize {
                if delta < 0 {
                    self.top.saturating_sub(delta.unsigned_abs())
                } else {
                    self.top.saturating_add(delta.unsigned_abs())
                }
            };
            self.top = match scroll {
                ViewScroll::Top => cursor.line,
                ViewScroll::Center => cursor.line.saturating_sub(rows / 2),
                ViewScroll::Bottom => cursor.line.saturating_sub(rows.saturating_sub(1)),
                ViewScroll::Lines(delta) => signed(delta),
            };
        }
        if cursor.line < self.top {
            self.top = cursor.line;
        }
        if cursor.line >= self.top.saturating_add(rows) {
            self.top = cursor.line.saturating_add(1).saturating_sub(rows);
        }
        let last = self.doc.line_count().saturating_sub(1);
        self.top = self.top.min(last);
        self.engine
            .set_viewport(self.top, self.top.saturating_add(rows.saturating_sub(1)));
        let columns = self.columns(screen.width);
        let cell = self.cursor_cell();
        if cell < self.left {
            self.left = cell;
        } else if cell >= self.left.saturating_add(columns) {
            self.left = cell.saturating_add(1).saturating_sub(columns);
        }
        self.refresh_highlight();
    }

    /// Columns of the line-number gutter (at least four digits and a space).
    pub fn gutter(&self) -> usize {
        let digits = self.doc.line_count().to_string().len().max(4);
        digits.saturating_add(1)
    }

    /// Columns for text in a terminal `width` cells wide.
    pub fn columns(&self, width: usize) -> usize {
        width.saturating_sub(self.gutter()).max(1)
    }

    fn refresh_highlight(&mut self) {
        let revision = self.doc.revision();
        if self.highlight_revision == Some(revision) {
            return;
        }
        self.spans = highlight::highlight_text(self.language, &self.doc.lf_text(), true);
        self.highlight_revision = Some(revision);
    }

    /// The cursor's display cell on its line (char column, tabs expanded).
    pub fn cursor_cell(&self) -> usize {
        let cursor = self.engine.cursor();
        let line = self.doc.line_text(cursor.line);
        cells::display_x(&line, cursor.col, self.tab_cells())
    }

    pub fn tab_cells(&self) -> usize {
        self.doc.indent_style().tab_cells()
    }
}

/// The keys of one key event. A terminal sends Esc and a key typed at once as Alt and the
/// key; vim reads that as Esc, then the key.
pub fn map_keys(key: KeyEvent, mode: Mode) -> Vec<VimKey> {
    let typed = matches!(
        key.code,
        KeyCode::Char(_) | KeyCode::Enter | KeyCode::Backspace | KeyCode::Tab
    );
    if !typed || !key.modifiers.contains(KeyModifiers::ALT) {
        return map_key(key, mode).into_iter().collect();
    }
    let mut plain = key;
    plain.modifiers.remove(KeyModifiers::ALT);
    map_key(plain, Mode::Normal).map_or_default(|key| vec![VimKey::Escape, key])
}

/// Map a crossterm key to the engine's UI-neutral key; `None` for keys it does not use.
pub fn map_key(key: KeyEvent, mode: Mode) -> Option<VimKey> {
    let allowed = KeyModifiers::SHIFT | KeyModifiers::CONTROL;
    if !(key.modifiers - allowed).is_empty() {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char(c) if ctrl => {
            if c == '[' || c == 'c' {
                return Some(VimKey::Escape);
            }
            if c == '6' || c == '^' {
                return Some(VimKey::CtrlCaret);
            }
            if (c == 'v' || c == 'V') && mode != Mode::Insert && mode != Mode::Command {
                return Some(VimKey::CtrlV);
            }
            c.is_ascii_alphabetic()
                .then(|| VimKey::Ctrl(c.to_ascii_lowercase()))
        }
        KeyCode::Char(c) if !c.is_control() => Some(VimKey::Char(c)),
        KeyCode::PageUp if mode != Mode::Insert && mode != Mode::Command => Some(VimKey::Ctrl('b')),
        KeyCode::PageDown if mode != Mode::Insert && mode != Mode::Command => {
            Some(VimKey::Ctrl('f'))
        }
        KeyCode::Left => Some(VimKey::Left),
        KeyCode::Right => Some(VimKey::Right),
        KeyCode::Up => Some(VimKey::Up),
        KeyCode::Down => Some(VimKey::Down),
        KeyCode::Home => Some(VimKey::Home),
        KeyCode::End => Some(VimKey::End),
        KeyCode::Enter => Some(VimKey::Enter),
        KeyCode::Backspace => Some(VimKey::Backspace),
        KeyCode::Delete => Some(VimKey::Delete),
        KeyCode::Esc => Some(VimKey::Escape),
        KeyCode::Tab => Some(VimKey::Tab),
        KeyCode::BackTab => Some(VimKey::BackTab),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn editor(target: EditTarget, text: &str) -> EmbeddedEditor {
        EmbeddedEditor::new(
            EditRequest {
                target,
                text: text.to_string(),
            },
            Some(text.to_string()),
        )
    }

    #[test]
    fn maps_page_keys_and_rejects_other_modifiers() {
        assert_eq!(
            map_key(key(KeyCode::PageUp), Mode::Normal),
            Some(VimKey::Ctrl('b'))
        );
        assert_eq!(
            map_key(key(KeyCode::PageDown), Mode::Visual),
            Some(VimKey::Ctrl('f'))
        );
        assert_eq!(map_key(key(KeyCode::PageDown), Mode::Insert), None);
        assert_eq!(map_key(ctrl('c'), Mode::Insert), Some(VimKey::Escape));
        let cmd = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SUPER);
        assert_eq!(map_key(cmd, Mode::Normal), None);
        assert_eq!(map_key(key(KeyCode::Char('\u{7}')), Mode::Normal), None);
    }

    #[test]
    fn maps_keys_and_ctrl_chords() {
        assert_eq!(
            map_key(key(KeyCode::Char('a')), Mode::Normal),
            Some(VimKey::Char('a'))
        );
        assert_eq!(map_key(ctrl('r'), Mode::Normal), Some(VimKey::Ctrl('r')));
        assert_eq!(map_key(ctrl('['), Mode::Normal), Some(VimKey::Escape));
        assert_eq!(map_key(ctrl('6'), Mode::Normal), Some(VimKey::CtrlCaret));
        assert_eq!(map_key(ctrl('v'), Mode::Normal), Some(VimKey::CtrlV));
        assert_eq!(map_key(ctrl('v'), Mode::Insert), Some(VimKey::Ctrl('v')));
        assert_eq!(
            map_key(key(KeyCode::Esc), Mode::Insert),
            Some(VimKey::Escape)
        );
        assert_eq!(
            map_key(key(KeyCode::BackTab), Mode::Normal),
            Some(VimKey::BackTab)
        );
        assert_eq!(
            map_key(key(KeyCode::Enter), Mode::Insert),
            Some(VimKey::Enter)
        );
        assert_eq!(
            map_key(key(KeyCode::Char('x')), Mode::Normal),
            Some(VimKey::Char('x'))
        );
    }

    #[test]
    fn esc_with_a_fast_key_is_both_keys_and_alt_arrows_are_neither() {
        let alt = |code| KeyEvent::new(code, KeyModifiers::ALT);
        assert_eq!(
            map_keys(alt(KeyCode::Char('x')), Mode::Insert),
            [VimKey::Escape, VimKey::Char('x')]
        );
        assert_eq!(map_keys(alt(KeyCode::Left), Mode::Insert), []);
        assert_eq!(
            map_keys(key(KeyCode::Char('x')), Mode::Insert),
            [VimKey::Char('x')]
        );
    }

    #[test]
    fn a_paste_in_normal_mode_is_text_and_stays_in_normal_mode() {
        let mut ed = editor(EditTarget::Summary, "one\n");
        ed.paste("dd:q ");
        assert_eq!(ed.doc.text(), "dd:q one\n");
        assert_eq!(ed.mode(), Mode::Normal);
        ed.press(VimKey::Char('u'));
        assert_eq!(ed.doc.text(), "one\n");
    }

    #[test]
    fn opens_spec_and_meta_files_with_their_language() {
        let spec = editor(EditTarget::Spec { folder: "a".into() }, "# A\n");
        assert_eq!(spec.title(), "a/.connor.md");
        assert_eq!(spec.language, Language::Markdown);
        let meta = editor(EditTarget::Meta { folder: ".".into() }, "{\n}\n");
        assert_eq!(meta.title(), ".connor.jsonc");
        assert_eq!(meta.language, Language::Json);
    }

    #[test]
    fn typing_and_undo_change_the_document_and_dirty_state() {
        let mut ed = editor(EditTarget::Spec { folder: "a".into() }, "one\n");
        assert!(!ed.dirty());
        for k in [VimKey::Char('i'), VimKey::Char('X'), VimKey::Escape] {
            ed.press(k);
        }
        assert_eq!(ed.doc.text(), "Xone\n");
        assert!(ed.dirty());
        let effects = ed.press(VimKey::Char('u'));
        assert!(effects.is_empty());
        assert_eq!(ed.doc.text(), "one\n");
        assert!(!ed.dirty());
    }

    #[test]
    fn save_text_drops_one_final_newline_and_write_quit_asks_to_save() {
        let mut ed = editor(EditTarget::Meta { folder: ".".into() }, "{\n}\n");
        assert_eq!(ed.text_for_save(), "{\n}");
        for k in [
            VimKey::Char(':'),
            VimKey::Char('w'),
            VimKey::Char('q'),
            VimKey::Enter,
        ] {
            let effects = ed.press(k);
            if k == VimKey::Enter {
                assert!(effects.contains(&Effect::WriteQuit { force: false }));
            }
        }
    }

    #[test]
    fn scrolling_keeps_the_cursor_visible() {
        let text = "line\n".repeat(50);
        let mut ed = editor(EditTarget::Spec { folder: ".".into() }, &text);
        ed.begin_key(10);
        ed.press(VimKey::Char('G'));
        ed.after_key(Screen {
            width: 40,
            height: 12,
        });
        assert!(ed.top > 0, "top follows the cursor");
        assert!(ed.engine.cursor().line < ed.top + 10);
        assert!(ed.engine.cursor().line >= ed.top);
    }

    #[test]
    fn a_long_line_scrolls_sideways_to_the_cursor_and_back() {
        let screen = Screen {
            width: 25,
            height: 12,
        };
        let mut ed = editor(
            EditTarget::Spec { folder: ".".into() },
            &format!("{}\n", "x".repeat(60)),
        );
        ed.press(VimKey::Char('$'));
        ed.after_key(screen);
        // 20 text columns after the gutter: the last char is in the last one.
        assert_eq!((ed.cursor_cell(), ed.left), (59, 40));
        ed.press(VimKey::Char('0'));
        ed.after_key(screen);
        assert_eq!(ed.left, 0);
    }
}
