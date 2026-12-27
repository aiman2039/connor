//! Key → action mapping. Pure: the state it needs comes in as [`KeyContext`].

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Quit,
    /// Ctrl+C while idle: the second one in a row quits.
    QuitAsk,
    /// Stop the run after the current step.
    Cancel,
    /// Tab: the next pane (Shift+Tab is plan mode, so panes move one way).
    FocusNext,
    /// Shift+Tab: plan mode on or off.
    TogglePlan,
    /// Ctrl+T: show or fold the todo list above the input.
    ToggleTodos,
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
    /// Panes: the `/diff` view of the open thread.
    Diff,
    /// Diff view: select the previous / next file and scroll to it.
    PrevFile,
    NextFile,
    /// Enter in an overlay: diff view: scroll to the selected file; `/requests`,
    /// `/check`: act on the selected row.
    JumpFile,
    /// Close the open overlay (context, help).
    CloseOverlay,
    /// `d` in an overlay with pickable rows: dismiss the row (`/requests`).
    OverlayDismiss,
    /// `y` in an overlay that asks (`/init` proposal): do it. `n` closes.
    OverlayConfirm,
    /// Another letter or digit in an overlay: acts on the selected row (`/review` `s`,
    /// `/bisect` 1-9 `b` `s`).
    OverlayKey(char),
    /// `?` on an empty input: the help overlay.
    Help,
    PopupUp,
    PopupDown,
    /// Tab in the `/` popup: put the selected command in the input.
    Complete,
    ClosePopup,
    /// The choice panel: move, pick the selected option, pick by number, close, and go
    /// back to a waiting request.
    PanelUp,
    PanelDown,
    PanelPick,
    PanelNumber(usize),
    PanelClose,
    PanelOpen,
    /// A letter while a request waits: it goes to the input, which gets the keys.
    TypeInstead(char),
    Send,
    /// ↑ in the input: the line above, or an older history entry on the first line.
    InputUp,
    /// ↓ in the input: the line below, or a newer history entry on the last line.
    InputDown,
    /// Ctrl+R: start reverse history search, or the next older match.
    Search,
    SearchType(char),
    SearchBackspace,
    /// Enter in the search: keep the match in the input.
    SearchAccept,
    /// Esc in the search: put the input back.
    SearchCancel,
    /// Ctrl+G: edit the input in `$VISUAL` / `$EDITOR`.
    ExternalEditor,
    /// Ctrl+L: draw the whole screen again.
    Redraw,
    /// Ctrl+Z: suspend to the shell (Unix); `fg` comes back.
    Suspend,
    /// Ctrl+S: stash the draft; on an empty input, restore the last stash.
    Stash,
    /// Esc on an empty input when idle; twice in a row opens the rewind picker.
    EscapeEmpty,
    /// The `@` file picker: move, insert the selected path, close.
    MentionUp,
    MentionDown,
    MentionPick,
    MentionClose,
    /// `/login` key prompt: type a character, delete one, save, or cancel.
    SecretType(char),
    SecretBackspace,
    SecretSubmit,
    SecretCancel,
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
    /// The choice panel gets the keys.
    pub panel: bool,
    /// The panel takes Enter and numbers (false just after a request appeared).
    pub panel_ready: bool,
    /// The open thread waits for the user (also while the panel has no keys).
    pub request: bool,
    /// The context or help view is open.
    pub overlay: bool,
    pub running: bool,
    /// The `/` popup lists at least one command.
    pub popup: bool,
    pub input_empty: bool,
    /// Ctrl+R reverse search is open.
    pub search: bool,
    /// The `@` file picker lists at least one file.
    pub mention: bool,
    /// The `/login` key prompt is open.
    pub secret: bool,
}

pub struct KeyMap;

impl KeyMap {
    pub fn action(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('q')) {
            return Some(Action::Quit);
        }
        if ctrl && key.code == KeyCode::Char('l') {
            return Some(Action::Redraw);
        }
        if ctrl && key.code == KeyCode::Char('z') {
            return Some(Action::Suspend);
        }
        if ctx.secret {
            return Self::secret(key);
        }
        if ctrl && key.code == KeyCode::Char('c') {
            return Some(if ctx.running {
                Action::Cancel
            } else {
                Action::QuitAsk
            });
        }
        if ctrl && key.code == KeyCode::Char('d') {
            return Some(Action::QuitAsk);
        }
        if ctx.panel {
            return Self::panel(ctx, key);
        }
        if ctx.search {
            return Self::search(key);
        }
        if ctx.mention
            && ctx.focus == Focus::Input
            && let Some(action) = Self::mention(key)
        {
            return Some(action);
        }
        if ctx.popup
            && ctx.focus == Focus::Input
            && let Some(action) = Self::popup(key)
        {
            return Some(action);
        }
        if key.code == KeyCode::Esc {
            // What is open closes first; only then Esc stops the run.
            return if ctx.overlay {
                Some(Action::CloseOverlay)
            } else if ctx.request {
                Some(Action::PanelOpen)
            } else if ctx.running {
                Some(Action::Cancel)
            } else if ctx.focus == Focus::Input && ctx.input_empty {
                Some(Action::EscapeEmpty)
            } else {
                None
            };
        }
        if ctx.overlay {
            return Self::overlay(key);
        }
        match key.code {
            KeyCode::Tab => return Some(Action::FocusNext),
            KeyCode::BackTab => return Some(Action::TogglePlan),
            KeyCode::Char('t') if ctrl => return Some(Action::ToggleTodos),
            _ => {}
        }
        match ctx.focus {
            Focus::Input if ctx.input_empty && key.code == KeyCode::Char('?') => Some(Action::Help),
            Focus::Input => Self::input(key),
            Focus::Threads | Focus::Transcript => Self::pane(ctx.focus, key),
        }
    }

    /// ↑↓ select, Tab completes, Esc closes; Enter falls through to Send, which runs
    /// the selected command.
    fn popup(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Up => Some(Action::PopupUp),
            KeyCode::Down => Some(Action::PopupDown),
            KeyCode::Tab => Some(Action::Complete),
            KeyCode::Esc => Some(Action::ClosePopup),
            _ => None,
        }
    }

    /// The `@` picker: ↑↓ select, Tab or Enter insert the path, Esc closes.
    fn mention(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Up => Some(Action::MentionUp),
            KeyCode::Down => Some(Action::MentionDown),
            KeyCode::Tab | KeyCode::Enter => Some(Action::MentionPick),
            KeyCode::Esc => Some(Action::MentionClose),
            _ => None,
        }
    }

    /// Reverse search: type to filter, Ctrl+R older, Enter keeps, Esc cancels.
    fn search(key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('r') if ctrl => Some(Action::Search),
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c) => Some(Action::SearchType(c)),
            KeyCode::Backspace => Some(Action::SearchBackspace),
            KeyCode::Enter => Some(Action::SearchAccept),
            KeyCode::Esc => Some(Action::SearchCancel),
            _ => None,
        }
    }

    /// The `/login` prompt: characters go to the hidden buffer; Enter saves, Esc or
    /// Ctrl+C cancels. Nothing else reaches the input or the history.
    fn secret(key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if ctrl => Some(Action::SecretCancel),
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c) => Some(Action::SecretType(c)),
            KeyCode::Backspace => Some(Action::SecretBackspace),
            KeyCode::Enter => Some(Action::SecretSubmit),
            KeyCode::Esc => Some(Action::SecretCancel),
            _ => None,
        }
    }

    /// ↑↓ and Enter, or a number. A letter never answers: with a request open it starts a
    /// message instead.
    fn panel(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Up => Some(Action::PanelUp),
            KeyCode::Down => Some(Action::PanelDown),
            KeyCode::Enter => ctx.panel_ready.then_some(Action::PanelPick),
            KeyCode::Esc => Some(Action::PanelClose),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c @ '1'..='9') if ctx.panel_ready => {
                Some(Action::PanelNumber(c as usize - '0' as usize))
            }
            KeyCode::Char(c) if ctx.request => Some(Action::TypeInstead(c)),
            _ => None,
        }
    }

    fn overlay(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('c' | 'q' | 'n') => Some(Action::CloseOverlay),
            KeyCode::Char('d') => Some(Action::OverlayDismiss),
            KeyCode::Char('y') => Some(Action::OverlayConfirm),
            KeyCode::Up | KeyCode::Char('k') => Some(Action::Up),
            KeyCode::Down | KeyCode::Char('j') => Some(Action::Down),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::Left | KeyCode::Char('h') => Some(Action::PrevFile),
            KeyCode::Right | KeyCode::Char('l') => Some(Action::NextFile),
            KeyCode::Enter => Some(Action::JumpFile),
            KeyCode::PageDown => Some(Action::PageDown),
            KeyCode::Char(c) if c.is_ascii_alphanumeric() => Some(Action::OverlayKey(c)),
            _ => None,
        }
    }

    fn pane(focus: Focus, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Char('c') => Some(Action::ToggleContext),
            KeyCode::Char('n') => Some(Action::NewThread),
            KeyCode::Char('f') => Some(Action::Fork),
            KeyCode::Char('d') => Some(Action::Diff),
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
            KeyCode::Char('r') if ctrl => Some(Action::Search),
            KeyCode::Char('g') if ctrl => Some(Action::ExternalEditor),
            KeyCode::Char('s') if ctrl => Some(Action::Stash),
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c) => Some(Action::Insert(c)),
            KeyCode::Backspace => Some(Action::Backspace),
            KeyCode::Delete => Some(Action::Delete),
            KeyCode::Left => Some(Action::Left),
            KeyCode::Right => Some(Action::Right),
            KeyCode::Home => Some(Action::Home),
            KeyCode::End => Some(Action::End),
            KeyCode::Up => Some(Action::InputUp),
            KeyCode::Down => Some(Action::InputDown),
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
            panel: false,
            panel_ready: true,
            request: false,
            overlay: false,
            running: false,
            popup: false,
            input_empty: true,
            search: false,
            mention: false,
            secret: false,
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
    fn a_request_is_answered_by_enter_or_a_number_never_by_a_letter() {
        let panel = KeyContext {
            panel: true,
            request: true,
            running: true,
            ..ctx(Focus::Input)
        };
        for c in ['o', 'a', 'd', 'y', 'q'] {
            assert_eq!(
                KeyMap::action(panel, key(KeyCode::Char(c))),
                Some(Action::TypeInstead(c))
            );
        }
        assert_eq!(
            KeyMap::action(panel, key(KeyCode::Enter)),
            Some(Action::PanelPick)
        );
        assert_eq!(
            KeyMap::action(panel, key(KeyCode::Char('2'))),
            Some(Action::PanelNumber(2))
        );
        assert_eq!(
            KeyMap::action(panel, key(KeyCode::PageUp)),
            Some(Action::PageUp)
        );
        // Just after it appeared, Enter does nothing and a number is typed text.
        let new = KeyContext {
            panel_ready: false,
            ..panel
        };
        assert_eq!(KeyMap::action(new, key(KeyCode::Enter)), None);
        assert_eq!(
            KeyMap::action(new, key(KeyCode::Char('2'))),
            Some(Action::TypeInstead('2'))
        );
        // A confirmation ignores letters.
        let confirm = KeyContext {
            request: false,
            ..panel
        };
        assert_eq!(KeyMap::action(confirm, key(KeyCode::Char('d'))), None);
    }

    #[test]
    fn esc_closes_what_is_open_before_it_stops_a_run() {
        let esc = key(KeyCode::Esc);
        let running = KeyContext {
            running: true,
            ..ctx(Focus::Input)
        };
        assert_eq!(KeyMap::action(running, esc), Some(Action::Cancel));
        let overlay = KeyContext {
            overlay: true,
            ..running
        };
        assert_eq!(KeyMap::action(overlay, esc), Some(Action::CloseOverlay));
        let panel = KeyContext {
            panel: true,
            request: true,
            ..running
        };
        assert_eq!(KeyMap::action(panel, esc), Some(Action::PanelClose));
        let waiting = KeyContext {
            request: true,
            input_empty: false,
            ..running
        };
        assert_eq!(KeyMap::action(waiting, esc), Some(Action::PanelOpen));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(KeyMap::action(overlay, ctrl_c), Some(Action::Cancel));
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), ctrl_c),
            Some(Action::QuitAsk)
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), key(KeyCode::Char('q'))),
            None
        );
    }

    #[test]
    fn popup_takes_arrows_tab_and_esc_and_question_mark_opens_help() {
        let popup = KeyContext {
            popup: true,
            input_empty: false,
            ..ctx(Focus::Input)
        };
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Down)),
            Some(Action::PopupDown)
        );
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Up)),
            Some(Action::PopupUp)
        );
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Tab)),
            Some(Action::Complete)
        );
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Esc)),
            Some(Action::ClosePopup)
        );
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Enter)),
            Some(Action::Send)
        );
        assert_eq!(
            KeyMap::action(popup, key(KeyCode::Char('h'))),
            Some(Action::Insert('h'))
        );
        // Without the popup Tab moves focus; `?` opens help only on an empty input.
        let typing = KeyContext {
            input_empty: false,
            ..ctx(Focus::Input)
        };
        assert_eq!(
            KeyMap::action(typing, key(KeyCode::Tab)),
            Some(Action::FocusNext)
        );
        assert_eq!(
            KeyMap::action(typing, key(KeyCode::Char('?'))),
            Some(Action::Insert('?'))
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Input), key(KeyCode::Char('?'))),
            Some(Action::Help)
        );
        let overlay = KeyContext {
            overlay: true,
            ..ctx(Focus::Input)
        };
        assert_eq!(
            KeyMap::action(overlay, key(KeyCode::Esc)),
            Some(Action::CloseOverlay)
        );
        assert_eq!(
            KeyMap::action(overlay, key(KeyCode::Char('q'))),
            Some(Action::CloseOverlay)
        );
        assert_eq!(
            KeyMap::action(overlay, key(KeyCode::Enter)),
            Some(Action::JumpFile)
        );
        assert_eq!(
            KeyMap::action(overlay, key(KeyCode::Char('d'))),
            Some(Action::OverlayDismiss)
        );
        for c in ['s', 'b', '1', '9'] {
            assert_eq!(
                KeyMap::action(overlay, key(KeyCode::Char(c))),
                Some(Action::OverlayKey(c))
            );
        }
    }

    #[test]
    fn arrows_recall_history_unless_the_popup_is_open_and_search_takes_keys() {
        let input = ctx(Focus::Input);
        assert_eq!(
            KeyMap::action(input, key(KeyCode::Up)),
            Some(Action::InputUp)
        );
        assert_eq!(
            KeyMap::action(input, key(KeyCode::Down)),
            Some(Action::InputDown)
        );
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(KeyMap::action(input, ctrl('r')), Some(Action::Search));
        assert_eq!(
            KeyMap::action(input, ctrl('g')),
            Some(Action::ExternalEditor)
        );
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), key(KeyCode::Up)),
            Some(Action::Up)
        );
        let search = KeyContext {
            search: true,
            running: true,
            ..input
        };
        assert_eq!(
            KeyMap::action(search, key(KeyCode::Char('x'))),
            Some(Action::SearchType('x'))
        );
        assert_eq!(KeyMap::action(search, ctrl('r')), Some(Action::Search));
        assert_eq!(
            KeyMap::action(search, key(KeyCode::Esc)),
            Some(Action::SearchCancel)
        );
        assert_eq!(
            KeyMap::action(search, key(KeyCode::Enter)),
            Some(Action::SearchAccept)
        );
        // Shift+Tab toggles plan mode in every pane; panes move with Tab only.
        assert_eq!(
            KeyMap::action(input, key(KeyCode::BackTab)),
            Some(Action::TogglePlan)
        );
        let threads = KeyContext {
            focus: Focus::Threads,
            ..input
        };
        assert_eq!(
            KeyMap::action(threads, key(KeyCode::BackTab)),
            Some(Action::TogglePlan)
        );
        assert_eq!(KeyMap::action(input, ctrl('t')), Some(Action::ToggleTodos));
    }

    #[test]
    fn mention_picker_redraw_suspend_stash_and_esc_esc() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let input = ctx(Focus::Input);
        assert_eq!(KeyMap::action(input, ctrl('l')), Some(Action::Redraw));
        assert_eq!(
            KeyMap::action(ctx(Focus::Threads), ctrl('z')),
            Some(Action::Suspend)
        );
        assert_eq!(KeyMap::action(input, ctrl('s')), Some(Action::Stash));
        assert_eq!(
            KeyMap::action(input, key(KeyCode::Esc)),
            Some(Action::EscapeEmpty)
        );
        let typing = KeyContext {
            input_empty: false,
            ..input
        };
        assert_eq!(KeyMap::action(typing, key(KeyCode::Esc)), None);
        let picker = KeyContext {
            mention: true,
            ..typing
        };
        for (code, want) in [
            (KeyCode::Up, Action::MentionUp),
            (KeyCode::Down, Action::MentionDown),
            (KeyCode::Tab, Action::MentionPick),
            (KeyCode::Enter, Action::MentionPick),
            (KeyCode::Esc, Action::MentionClose),
        ] {
            assert_eq!(KeyMap::action(picker, key(code)), Some(want));
        }
        assert_eq!(
            KeyMap::action(picker, key(KeyCode::Char('x'))),
            Some(Action::Insert('x'))
        );
    }

    #[test]
    fn the_login_prompt_takes_every_key_it_needs() {
        let secret = KeyContext {
            secret: true,
            ..ctx(Focus::Threads)
        };
        for (code, want) in [
            (KeyCode::Char('q'), Some(Action::SecretType('q'))),
            (KeyCode::Char('?'), Some(Action::SecretType('?'))),
            (KeyCode::Backspace, Some(Action::SecretBackspace)),
            (KeyCode::Enter, Some(Action::SecretSubmit)),
            (KeyCode::Esc, Some(Action::SecretCancel)),
            (KeyCode::Tab, None),
            (KeyCode::Up, None),
        ] {
            assert_eq!(KeyMap::action(secret, key(code)), want, "{code:?}");
        }
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(
            KeyMap::action(secret, ctrl('c')),
            Some(Action::SecretCancel)
        );
        assert_eq!(KeyMap::action(secret, ctrl('r')), None);
        assert_eq!(KeyMap::action(secret, ctrl('q')), Some(Action::Quit));
    }
}
