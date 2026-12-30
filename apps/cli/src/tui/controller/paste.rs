//! Text pasted in one piece: it goes where typing goes, and it never answers, sends or picks
//! anything.

use std::path::Path;

use connor_backend::agent::AttachmentHelpers;
use crossterm::event::{KeyCode, KeyEvent};

use super::Controller;
use crate::tui::embedded::Screen;
use crate::tui::keys::{Action, KeyContext, KeyMap, View};

impl Controller {
    pub fn paste(&mut self, pasted: &str) {
        let text = Self::pasted_text(pasted);
        if text.is_empty() {
            return;
        }
        if self.embedded_open() {
            return self.paste_in_editor(&text);
        }
        let ctx = self.app.key_context();
        if Self::message_takes(ctx) {
            if ctx.panel {
                self.dispatch(Action::PanelClose);
            }
            self.app.flash = None;
            self.app.quit_armed = false;
            self.app.view = View::Chat;
            let text = Self::pasted_image_mention(&text).unwrap_or(text);
            self.app.input.insert_text(&text);
            self.app.recent_cursor = None;
            self.reopen_popup();
            self.refresh_mention();
            return;
        }
        // A field of one line: a filter, a note, a key.
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for c in line.chars() {
            let action = KeyMap::action(ctx, KeyEvent::from(KeyCode::Char(c)));
            if let Some(
                action @ (Action::SheetType(_)
                | Action::SearchType(_)
                | Action::SecretType(_)
                | Action::ThreadType(_)),
            ) = action
            {
                self.dispatch(action);
            }
        }
    }

    /// Typing goes to the message: also from a question under a plan, which then closes.
    fn message_takes(ctx: KeyContext) -> bool {
        if ctx.panel {
            return ctx.panel_types;
        }
        let field = ctx.secret || ctx.overlay || ctx.sheet || ctx.search;
        !field && ctx.view != View::Threads
    }

    /// A terminal that pastes a clipboard image as the path of a temp file (Terminator):
    /// make it an `@` mention so sending attaches the image. Quotes around the path are
    /// not part of it.
    fn pasted_image_mention(text: &str) -> Option<String> {
        if text.contains('\n') {
            return None;
        }
        let path = text.trim().trim_matches(|c| matches!(c, '\'' | '"')).trim();
        let file = Path::new(path);
        (file.is_absolute() && AttachmentHelpers::is_image_path(path) && file.is_file())
            .then(|| format!("@{path} "))
    }

    /// One kind of line break, blanks for tabs, no other control characters, and no line
    /// break at the end.
    fn pasted_text(text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.replace('\t', "    ");
        let text: String = text
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        text.trim_end_matches('\n').to_string()
    }

    fn paste_in_editor(&mut self, text: &str) {
        let screen = Screen::new(self.app.size);
        if let Some(ed) = &mut self.app.embedded {
            ed.begin_key(screen.body_rows());
            ed.paste(text);
            ed.after_key(screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_keeps_its_lines_and_loses_control_characters() {
        assert_eq!(
            Controller::pasted_text("a\r\nb\rc\td\u{1b}[0m\n\n"),
            "a\nb\nc    d[0m"
        );
    }

    #[test]
    fn a_pasted_absolute_image_path_becomes_a_mention() {
        let path =
            std::env::temp_dir().join(format!("connor-paste-test-{}.png", std::process::id()));
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
        let text = path.to_string_lossy().to_string();
        assert_eq!(
            Controller::pasted_image_mention(&text),
            Some(format!("@{text} "))
        );
        assert_eq!(
            Controller::pasted_image_mention(&format!("'{text}'")),
            Some(format!("@{text} ")),
            "quotes around the pasted path"
        );
        assert_eq!(
            Controller::pasted_image_mention(&format!("\"{text}\"")),
            Some(format!("@{text} "))
        );
        assert_eq!(Controller::pasted_image_mention("shot.png"), None);
        assert_eq!(Controller::pasted_image_mention("/no/such.png"), None);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_paste_never_goes_to_a_question_or_a_list() {
        let ctx = KeyContext::default();
        assert!(Controller::message_takes(ctx));
        let panel = KeyContext { panel: true, ..ctx };
        assert!(!Controller::message_takes(panel));
        assert!(Controller::message_takes(KeyContext {
            panel_types: true,
            ..panel
        }));
        assert!(!Controller::message_takes(KeyContext {
            sheet: true,
            ..ctx
        }));
        assert!(!Controller::message_takes(KeyContext {
            secret: true,
            ..ctx
        }));
    }
}
