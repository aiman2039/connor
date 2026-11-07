//! Enters and leaves the full-screen terminal; restores it on drop and on panic.

use std::io::stdout;

use crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::supports_keyboard_enhancement;
use ratatui::DefaultTerminal;

/// Raw mode and the alternate screen while alive.
pub struct TerminalGuard {
    pub terminal: DefaultTerminal,
    enhanced: bool,
}

impl TerminalGuard {
    /// `ratatui::try_init` enters raw mode and the alternate screen and installs a panic
    /// hook that restores them. Where the terminal supports it, keys are reported
    /// unambiguously (Shift+Enter differs from Enter); the extra hook undoes that first.
    pub fn enter() -> Result<Self, String> {
        let terminal =
            ratatui::try_init().map_err(|err| format!("cannot start the terminal UI: {err}"))?;
        let enhanced = supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok();
        Self::chain_panic_hook(enhanced);
        Ok(Self { terminal, enhanced })
    }

    fn chain_panic_hook(enhanced: bool) {
        let restore = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if enhanced {
                let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
            }
            restore(info);
        }));
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = ratatui::try_restore();
        let _ = self.terminal.show_cursor();
    }
}
