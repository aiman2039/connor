//! Key → action mapping. Pure: the state it needs comes in as [`KeyContext`].
//!
//! Three rules: letters always type, Esc always goes back one step (it stops the run only
//! when nothing is open), and a request is answered only with Enter or a number.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The full-width view on screen; Tab goes to the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Chat,
    Changes,
    Threads,
}

impl View {
    pub fn next(self) -> Self {
        match self {
            Self::Chat => Self::Changes,
            Self::Changes => Self::Threads,
            Self::Threads => Self::Chat,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Quit,
    /// Ctrl+C while idle: the second one in a row quits.
    QuitAsk,
    /// Ctrl+C with text in the message: clears it.
    ClearInput,
    /// Stop the run after the current step.
    Cancel,
    /// Tab: Chat, Changes, Threads.
    NextView,
    /// Esc in Changes or Threads: back to Chat (a filter goes first).
    Back,
    /// Shift+Tab: plan mode on or off.
    TogglePlan,
    /// Ctrl+O: the full output of every step.
    ToggleOutput,
    /// The choice in the open window, list or view; else scroll one line.
    Up,
    Down,
    PageUp,
    PageDown,
    /// Threads: Enter opens the selected thread, `/` shows what can be done with it, and
    /// letters filter.
    Open,
    ThreadMenu,
    ThreadType(char),
    ThreadErase,
    /// Changes: Enter shows what can be done with the file.
    FileMenu,
    /// `/` outside the chat: the menu; Esc comes back here.
    OpenMenu,
    /// The start screen: another recent thread, or open it.
    RecentUp,
    RecentDown,
    RecentOpen,
    /// Close the open window (or go back to the one before it).
    CloseOverlay,
    /// Enter in a window: act on the selected row.
    OverlayPick,
    /// A list over the view: Enter, ← → for its extra setting, Space, letters filter.
    SheetClose,
    SheetPick,
    SheetLeft,
    SheetRight,
    SheetToggle,
    SheetRemove,
    SheetType(char),
    SheetErase,
    /// Ctrl+R: read the model lists again.
    SheetReload,
    /// `?` on an empty input: the keys.
    Help,
    PopupUp,
    PopupDown,
    /// Tab in the menu: put the selected command in the input.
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
    /// A letter while a request waits, or outside the chat: it goes to the input.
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
    /// Esc in the recent threads of the start screen: close them.
    RecentClose,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyContext {
    pub view: View,
    /// The choice panel gets the keys.
    pub panel: bool,
    /// The panel takes Enter and numbers (false just after a request appeared).
    pub panel_ready: bool,
    /// The panel is a request: a letter starts a message instead.
    pub panel_types: bool,
    /// The open thread waits for the user (also while the panel has no keys).
    pub request: bool,
    /// A window with text is open.
    pub overlay: bool,
    /// A list is open, and whether letters filter it.
    pub sheet: bool,
    pub sheet_filter: bool,
    pub running: bool,
    /// The `/` menu is open.
    pub menu: bool,
    pub input_empty: bool,
    /// Letters go to the message: nothing is open over the chat.
    pub typing: bool,
    /// The start screen offers recent threads.
    pub start: bool,
    /// They are open.
    pub recent: bool,
    /// Ctrl+R reverse search is open.
    pub search: bool,
    /// The `@` file picker lists at least one file.
    pub mention: bool,
    /// It is open and no file matches: only Esc is its key.
    pub mention_empty: bool,
    /// The `/login` key prompt is open.
    pub secret: bool,
}

pub struct KeyMap;

impl KeyMap {
    pub fn action(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') if ctrl => return Some(Action::Quit),
            KeyCode::Char('l') if ctrl => return Some(Action::Redraw),
            KeyCode::Char('z') if ctrl => return Some(Action::Suspend),
            _ => {}
        }
        if ctx.secret {
            return Self::secret(key);
        }
        let copy =
            key.code == KeyCode::Char('c') && (ctrl || key.modifiers.contains(KeyModifiers::SUPER));
        match key.code {
            _ if copy && ctx.typing && !ctx.input_empty => return Some(Action::ClearInput),
            _ if copy && ctx.running => return Some(Action::Cancel),
            _ if copy => return Some(Action::QuitAsk),
            KeyCode::Char('d') if ctrl => return Some(Action::QuitAsk),
            KeyCode::Char('o') if ctrl => return Some(Action::ToggleOutput),
            _ => {}
        }
        if ctx.panel {
            return Self::panel(ctx, key);
        }
        if ctx.overlay {
            return Self::overlay(key);
        }
        if ctx.sheet {
            return Self::sheet(ctx, key);
        }
        if ctx.search {
            return Self::search(key);
        }
        if ctx.mention
            && let Some(action) = Self::mention(key)
        {
            return Some(action);
        }
        if ctx.menu
            && let Some(action) = Self::menu(key)
        {
            return Some(action);
        }
        match key.code {
            KeyCode::Esc => Self::escape(ctx),
            KeyCode::Tab => Some(Action::NextView),
            KeyCode::BackTab => Some(Action::TogglePlan),
            _ => match ctx.view {
                View::Chat => Self::chat(ctx, key),
                View::Changes => Self::changes(key),
                View::Threads => Self::threads(key),
            },
        }
    }

    /// Nothing is open over the view.
    fn escape(ctx: KeyContext) -> Option<Action> {
        if ctx.mention_empty {
            Some(Action::MentionClose)
        } else if ctx.view != View::Chat {
            Some(Action::Back)
        } else if ctx.request {
            Some(Action::PanelOpen)
        } else if ctx.running {
            Some(Action::Cancel)
        } else {
            ctx.recent.then_some(Action::RecentClose)
        }
    }

    /// ↑↓ and PgUp/PgDn, the same everywhere.
    fn moves(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Up => Some(Action::Up),
            KeyCode::Down => Some(Action::Down),
            KeyCode::PageUp => Some(Action::PageUp),
            KeyCode::PageDown => Some(Action::PageDown),
            _ => None,
        }
    }

    /// A typed character (no Ctrl).
    fn typed(key: KeyEvent) -> Option<char> {
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
            _ => None,
        }
    }

    fn chat(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        if ctx.input_empty && key.code == KeyCode::Char('?') {
            return Some(Action::Help);
        }
        if ctx.start && ctx.input_empty {
            match key.code {
                KeyCode::Up if ctx.recent => return Some(Action::RecentUp),
                KeyCode::Down => return Some(Action::RecentDown),
                KeyCode::Enter if ctx.recent && key.modifiers.is_empty() => {
                    return Some(Action::RecentOpen);
                }
                _ => {}
            }
        }
        Self::input(key)
    }

    fn changes(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Enter => Some(Action::FileMenu),
            KeyCode::Char('/') => Some(Action::OpenMenu),
            KeyCode::Char('?') => Some(Action::Help),
            _ => Self::moves(key).or_else(|| Self::typed(key).map(Action::TypeInstead)),
        }
    }

    fn threads(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Enter => Some(Action::Open),
            KeyCode::Char('/') => Some(Action::ThreadMenu),
            KeyCode::Backspace => Some(Action::ThreadErase),
            _ => Self::moves(key).or_else(|| Self::typed(key).map(Action::ThreadType)),
        }
    }

    /// ↑↓ select, Tab completes, Esc closes; Enter falls through to Send, which runs
    /// the selected command.
    fn menu(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Up => Some(Action::PopupUp),
            KeyCode::Down => Some(Action::PopupDown),
            KeyCode::Tab => Some(Action::Complete),
            KeyCode::Esc => Some(Action::ClosePopup),
            _ => None,
        }
    }

    fn sheet(ctx: KeyContext, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => Some(Action::SheetClose),
            KeyCode::Enter => Some(Action::SheetPick),
            KeyCode::Left => Some(Action::SheetLeft),
            KeyCode::Right => Some(Action::SheetRight),
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Some(Action::SheetReload)
            }
            KeyCode::Backspace if ctx.sheet_filter => Some(Action::SheetErase),
            KeyCode::Char(' ') if !ctx.sheet_filter => Some(Action::SheetToggle),
            KeyCode::Char('x') | KeyCode::Delete if !ctx.sheet_filter => Some(Action::SheetRemove),
            _ => Self::moves(key).or_else(|| {
                Self::typed(key)
                    .filter(|_| ctx.sheet_filter)
                    .map(Action::SheetType)
            }),
        }
    }

    fn overlay(key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => Some(Action::CloseOverlay),
            KeyCode::Enter => Some(Action::OverlayPick),
            _ => Self::moves(key),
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
            KeyCode::Char('c') if ctrl || key.modifiers.contains(KeyModifiers::SUPER) => {
                Some(Action::SecretCancel)
            }
            KeyCode::Char(_) if ctrl => None,
            KeyCode::Char(c) => Some(Action::SecretType(c)),
            KeyCode::Backspace => Some(Action::SecretBackspace),
            KeyCode::Enter => Some(Action::SecretSubmit),
            KeyCode::Esc => Some(Action::SecretCancel),
            _ => None,
        }
    }

    /// ↑↓ and Enter, or a number. A letter never answers: on a request it starts a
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
            // Too early for an answer: then it does nothing, it is not text for a message.
            KeyCode::Char(c @ '1'..='9') => ctx
                .panel_ready
                .then_some(Action::PanelNumber(c as usize - '0' as usize)),
            KeyCode::Char(c) if ctx.panel_types => Some(Action::TypeInstead(c)),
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

    fn ctx(view: View) -> KeyContext {
        KeyContext {
            view,
            panel_ready: true,
            input_empty: true,
            ..KeyContext::default()
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn act(ctx: KeyContext, code: KeyCode) -> Option<Action> {
        KeyMap::action(ctx, key(code))
    }

    #[test]
    fn letters_always_type() {
        for c in ['q', 'n', 'c', 'f', 'd', 'a'] {
            let code = KeyCode::Char(c);
            assert_eq!(act(ctx(View::Chat), code), Some(Action::Insert(c)));
            assert_eq!(act(ctx(View::Threads), code), Some(Action::ThreadType(c)));
            assert_eq!(act(ctx(View::Changes), code), Some(Action::TypeInstead(c)));
            let overlay = KeyContext {
                overlay: true,
                ..ctx(View::Chat)
            };
            assert_eq!(act(overlay, code), None);
        }
        assert_eq!(act(ctx(View::Chat), KeyCode::Enter), Some(Action::Send));
        assert_eq!(act(ctx(View::Threads), KeyCode::Enter), Some(Action::Open));
        assert_eq!(
            act(ctx(View::Changes), KeyCode::Enter),
            Some(Action::FileMenu)
        );
        assert_eq!(
            KeyMap::action(
                ctx(View::Chat),
                KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)
            ),
            Some(Action::Newline)
        );
        let slash = KeyCode::Char('/');
        assert_eq!(act(ctx(View::Threads), slash), Some(Action::ThreadMenu));
        assert_eq!(act(ctx(View::Changes), slash), Some(Action::OpenMenu));
    }

    #[test]
    fn a_request_is_answered_by_enter_or_a_number_never_by_a_letter() {
        let panel = KeyContext {
            panel: true,
            panel_types: true,
            request: true,
            running: true,
            ..ctx(View::Chat)
        };
        for c in ['o', 'a', 'd', 'y', 'q'] {
            assert_eq!(act(panel, KeyCode::Char(c)), Some(Action::TypeInstead(c)));
        }
        assert_eq!(act(panel, KeyCode::Enter), Some(Action::PanelPick));
        assert_eq!(act(panel, KeyCode::Char('2')), Some(Action::PanelNumber(2)));
        assert_eq!(act(panel, KeyCode::PageUp), Some(Action::PageUp));
        // Just after it appeared, Enter and a number do nothing.
        let new = KeyContext {
            panel_ready: false,
            ..panel
        };
        assert_eq!(act(new, KeyCode::Enter), None);
        assert_eq!(act(new, KeyCode::Char('2')), None);
        let letter = act(new, KeyCode::Char('o'));
        assert_eq!(letter, Some(Action::TypeInstead('o')));
        // A confirmation ignores letters.
        let confirm = KeyContext {
            panel_types: false,
            ..panel
        };
        assert_eq!(act(confirm, KeyCode::Char('d')), None);
    }

    #[test]
    fn esc_closes_what_is_open_before_it_stops_a_run() {
        let running = KeyContext {
            running: true,
            ..ctx(View::Chat)
        };
        let esc = |ctx| act(ctx, KeyCode::Esc);
        assert_eq!(esc(running), Some(Action::Cancel));
        let open = |change: fn(&mut KeyContext)| {
            let mut ctx = running;
            change(&mut ctx);
            ctx
        };
        assert_eq!(esc(open(|c| c.overlay = true)), Some(Action::CloseOverlay));
        assert_eq!(esc(open(|c| c.sheet = true)), Some(Action::SheetClose));
        assert_eq!(esc(open(|c| c.menu = true)), Some(Action::ClosePopup));
        assert_eq!(esc(open(|c| c.panel = true)), Some(Action::PanelClose));
        assert_eq!(esc(open(|c| c.request = true)), Some(Action::PanelOpen));
        assert_eq!(esc(open(|c| c.view = View::Changes)), Some(Action::Back));
        assert_eq!(esc(open(|c| c.view = View::Threads)), Some(Action::Back));
        let overlay = open(|c| c.overlay = true);
        assert_eq!(KeyMap::action(overlay, ctrl('c')), Some(Action::Cancel));
        // Text in the message is cleared first; the run goes on.
        let draft = open(|c| {
            c.typing = true;
            c.input_empty = false;
        });
        let empty = open(|c| {
            c.typing = true;
            c.input_empty = true;
        });
        assert_eq!(KeyMap::action(draft, ctrl('c')), Some(Action::ClearInput));
        assert_eq!(KeyMap::action(empty, ctrl('c')), Some(Action::Cancel));
        assert_eq!(
            KeyMap::action(ctx(View::Threads), ctrl('c')),
            Some(Action::QuitAsk)
        );
    }

    #[test]
    fn the_menu_takes_arrows_tab_and_esc_and_question_mark_opens_help() {
        let menu = KeyContext {
            menu: true,
            input_empty: false,
            ..ctx(View::Chat)
        };
        for (code, want) in [
            (KeyCode::Down, Action::PopupDown),
            (KeyCode::Up, Action::PopupUp),
            (KeyCode::Tab, Action::Complete),
            (KeyCode::Esc, Action::ClosePopup),
            (KeyCode::Enter, Action::Send),
            (KeyCode::Char('h'), Action::Insert('h')),
        ] {
            assert_eq!(act(menu, code), Some(want));
        }
        // Without the menu Tab goes to the next view; `?` opens help only on an empty input.
        let typing = KeyContext {
            input_empty: false,
            ..ctx(View::Chat)
        };
        assert_eq!(act(typing, KeyCode::Tab), Some(Action::NextView));
        assert_eq!(act(typing, KeyCode::Char('?')), Some(Action::Insert('?')));
        assert_eq!(act(ctx(View::Chat), KeyCode::Char('?')), Some(Action::Help));
    }

    #[test]
    fn a_list_filters_by_letters_or_toggles_with_space() {
        let list = KeyContext {
            sheet: true,
            sheet_filter: true,
            ..ctx(View::Chat)
        };
        assert_eq!(act(list, KeyCode::Char('g')), Some(Action::SheetType('g')));
        assert_eq!(act(list, KeyCode::Char(' ')), Some(Action::SheetType(' ')));
        assert_eq!(act(list, KeyCode::Right), Some(Action::SheetRight));
        assert_eq!(act(list, KeyCode::Enter), Some(Action::SheetPick));
        assert_eq!(KeyMap::action(list, ctrl('r')), Some(Action::SheetReload));
        let fixed = KeyContext {
            sheet_filter: false,
            ..list
        };
        assert_eq!(act(fixed, KeyCode::Char('g')), None);
        assert_eq!(act(fixed, KeyCode::Char(' ')), Some(Action::SheetToggle));
        assert_eq!(act(fixed, KeyCode::Char('x')), Some(Action::SheetRemove));
        assert_eq!(act(fixed, KeyCode::Up), Some(Action::Up));
    }

    #[test]
    fn arrows_recall_history_and_search_takes_keys() {
        let input = ctx(View::Chat);
        assert_eq!(act(input, KeyCode::Up), Some(Action::InputUp));
        assert_eq!(act(input, KeyCode::Down), Some(Action::InputDown));
        let start = KeyContext {
            start: true,
            ..input
        };
        // ↓ opens the recent threads; until then ↑ and Enter are those of the message.
        assert_eq!(act(start, KeyCode::Down), Some(Action::RecentDown));
        assert_eq!(act(start, KeyCode::Up), Some(Action::InputUp));
        assert_eq!(act(start, KeyCode::Enter), Some(Action::Send));
        let recent = KeyContext {
            recent: true,
            ..start
        };
        assert_eq!(act(recent, KeyCode::Up), Some(Action::RecentUp));
        assert_eq!(act(recent, KeyCode::Enter), Some(Action::RecentOpen));
        assert_eq!(act(recent, KeyCode::Esc), Some(Action::RecentClose));
        let typing = KeyContext {
            input_empty: false,
            ..start
        };
        assert_eq!(act(typing, KeyCode::Enter), Some(Action::Send));
        assert_eq!(KeyMap::action(input, ctrl('r')), Some(Action::Search));
        assert_eq!(
            KeyMap::action(input, ctrl('g')),
            Some(Action::ExternalEditor)
        );
        assert_eq!(act(ctx(View::Threads), KeyCode::Up), Some(Action::Up));
        let search = KeyContext {
            search: true,
            running: true,
            ..input
        };
        assert_eq!(
            act(search, KeyCode::Char('x')),
            Some(Action::SearchType('x'))
        );
        assert_eq!(KeyMap::action(search, ctrl('r')), Some(Action::Search));
        assert_eq!(act(search, KeyCode::Esc), Some(Action::SearchCancel));
        assert_eq!(act(search, KeyCode::Enter), Some(Action::SearchAccept));
        for view in [View::Chat, View::Changes, View::Threads] {
            assert_eq!(act(ctx(view), KeyCode::BackTab), Some(Action::TogglePlan));
            assert_eq!(
                KeyMap::action(ctx(view), ctrl('o')),
                Some(Action::ToggleOutput)
            );
        }
    }

    #[test]
    fn mention_picker_redraw_suspend_stash_and_esc() {
        let input = ctx(View::Chat);
        assert_eq!(KeyMap::action(input, ctrl('l')), Some(Action::Redraw));
        assert_eq!(
            KeyMap::action(ctx(View::Threads), ctrl('z')),
            Some(Action::Suspend)
        );
        assert_eq!(KeyMap::action(input, ctrl('s')), Some(Action::Stash));
        assert_eq!(act(input, KeyCode::Esc), None, "nothing to close or stop");
        let no_match = KeyContext {
            mention_empty: true,
            input_empty: false,
            ..input
        };
        assert_eq!(act(no_match, KeyCode::Esc), Some(Action::MentionClose));
        assert_eq!(act(no_match, KeyCode::Enter), Some(Action::Send));
        let typing = KeyContext {
            input_empty: false,
            ..input
        };
        assert_eq!(act(typing, KeyCode::Esc), None);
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
            (KeyCode::Char('x'), Action::Insert('x')),
        ] {
            assert_eq!(act(picker, code), Some(want));
        }
    }

    #[test]
    fn the_login_prompt_takes_every_key_it_needs() {
        let secret = KeyContext {
            secret: true,
            ..ctx(View::Threads)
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
        assert_eq!(
            KeyMap::action(secret, ctrl('c')),
            Some(Action::SecretCancel)
        );
        assert_eq!(KeyMap::action(secret, ctrl('r')), None);
        assert_eq!(KeyMap::action(secret, ctrl('q')), Some(Action::Quit));
    }
}
