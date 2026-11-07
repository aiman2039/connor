//! Key → action mapping. Pure: the state it needs comes in as [`KeyContext`].

use connor_backend::agent::Decision;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The pane that gets keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    Threads,
    Transcript,
    #[default]
    Input,
}

impl Focus {
    pub fn next(self) -> Self {
        match self {
            Self::Threads => Self::Transcript,
            Self::Transcript => Self::Input,
            Self::Input => Self::Threads,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Threads => Self::Input,
            Self::Transcript => Self::Threads,
            Self::Input => Self::Transcript,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Quit,
    /// Stop the run after the current step.
    Cancel,
    FocusNext,
    FocusPrev,
    Up,
    Down,
    PageUp,
    PageDown,
    /// Threads: open the selected thread.
    Open,
    /// Transcript: expand or collapse the selected tool result.
    Toggle,
    NewThread,
    Fork,
    ToggleContext,
    Decide(Decision),
    Send,
    Insert(char),
    Newline,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
}

/// What decides how a key maps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyContext {
    pub focus: Focus,
    /// A permission prompt is open.
    pub modal: bool,
    /// The context view is open.
    pub overlay: bool,
    pub running: bool,
}

pub struct KeyMap;

impl KeyMap {
    pub fn action(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('q' | 'd')) {
            return Some(Action::Quit);
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(if ctx.running {
                Action::Cancel
            } else {
                Action::Quit
            });
        }
        if ctx.modal {
            return Self::modal(key);
        }
        if key.code == KeyCode::Esc {
            return match (ctx.running, ctx.overlay) {
                (true, _) => Some(Action::Cancel),
                (false, true) => Some(Action::ToggleContext),
                (false, false) => None,
            };
        }
        if ctx.overlay {
            return Self::overlay(key);
        }
        match key.code {
            KeyCode::Tab => return Some(Action::FocusNext),
            KeyCode::BackTab => return Some(Action::FocusPrev),
            _ => {}
        }
        match ctx.focus {
            Focus::Input => Self::input(key),
            Focus::Threads | Focus::Transcript => Self::pane(ctx.focus, key),
        }
    }

    fn modal(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('o') => Some(Action::Decide(Decision::AllowOnce)),
            KeyCode::Char('a') => Some(Action::Decide(Decision::AllowAlways)),
            KeyCode::Char('d') => Some(Action::Decide(Decision::Deny)),
            _ => None,
        }
    }

    fn overlay(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('c' | 'q') => Some(Action::ToggleContext),
            KeyCode::Up | KeyCode::Char('k') => Some(Action::Up),
            KeyCode::Down | KeyCode::Char('j') => Some(Action::Down),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => None,
        }
    }

    fn pane(focus: Focus, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('q') => Some(Action::Quit),
            KeyCode::Char('c') => Some(Action::ToggleContext),
            KeyCode::Char('n') => Some(Action::NewThread),
            KeyCode::Char('f') => Some(Action::Fork),
            KeyCode::Up | KeyCode::Char('k') => Some(Action::Up),
            KeyCode::Down | KeyCode::Char('j') => Some(Action::Down),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            KeyCode::Enter if focus == Focus::Threads => Some(Action::Open),
            KeyCode::Enter => Some(Action::Toggle),
            _ => None,
        }
    }

    /// Enter sends; Alt+Enter, Shift+Enter (terminals that report it) or Ctrl+J add a
    /// new line.
    fn input(key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let newline_mod = key
            .modifiers
            .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Enter if newline_mod => Some(Action::Newline),
            KeyCode::Enter => Some(Action::Send),
            KeyCode::Char('j') if ctrl => Some(Action::Newline),
            KeyCode::Char('a') if ctrl => Some(Action::Home),
            KeyCode::Char('e') if ctrl => Some(Action::End),
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c) => Some(Action::Insert(c)),
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Delete => Some(Action::Delete),
            KeyCode::Left => Some(Action::Left),
            KeyCode::Right => Some(Action::Right),
            KeyCode::Home => Some(Action::Home),
            KeyCode::End => Some(Action::End),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(focus: Focus) -> KeyContext {
        KeyContext {
            focus,
            modal: false,
            overlay: false,
            running: false,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn letters_type_in_the_input_and_act_in_panes() {
        let n = key(KeyCode::Char('n'));
        assert_eq!(
            KeyMap::action(ctx(Focus::Input), n),
            Some(Action::Insert('n'))
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), n),
            Some(Action::NewThread)
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), key(KeyCode::Enter)),
            Some(Action::Open)
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Transcript), key(KeyCode::Enter)),
            Some(Action::Toggle)
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Input), key(KeyCode::Enter)),
            Some(Action::Send)
        );
        assert_eq!(
            KeyMap::action(
                ctx(Focus::Input),
                KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)
            ),
            Some(Action::Newline)
        );
    }

    #[test]
    fn modal_takes_only_decisions_and_esc_cancels_a_run() {
        let modal = KeyContext {
            modal: true,
            ..ctx(Focus::Input)
        };
        assert_eq!(
            KeyMap::action(modal, key(KeyCode::Char('a'))),
            Some(Action::Decide(Decision::AllowAlways))
        );
        assert_eq!(KeyMap::action(modal, key(KeyCode::Char('x'))), None);
        let running = KeyContext {
            running: true,
            ..ctx(Focus::Input)
        };
        assert_eq!(
            KeyMap::action(running, key(KeyCode::Esc)),
            Some(Action::Cancel)
        );
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(KeyMap::action(running, ctrl_c), Some(Action::Cancel));
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), ctrl_c),
            Some(Action::Quit)
        );
    }
}
