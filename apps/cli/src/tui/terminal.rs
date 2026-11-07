//! Enters and leaves the full-screen terminal; restores it on drop and on panic.

use std::io::stdout;

use crossterm::cursor::Show;
use crossterm::event::{
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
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

    /// Leaves the full screen while `run` runs (e.g. `$EDITOR`), then enters it again
    /// and redraws.
    pub fn suspend<T>(&mut self, run: impl FnOnce() -> T) -> Result<T, String> {
        let io = |err: std::io::Error| format!("terminal: {err}");
        if self.enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        execute!(stdout(), LeaveAlternateScreen, Show).map_err(io)?;
        disable_raw_mode().map_err(io)?;
        let out = run();
        enable_raw_mode().map_err(io)?;
        execute!(stdout(), EnterAlternateScreen).map_err(io)?;
        if self.enhanced {
            let _ = execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        self.terminal.clear().map_err(io)?;
        Ok(out)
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
