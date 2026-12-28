//! Enters and leaves the full-screen terminal; restores it on drop and on panic, and
//! suspends it while `$EDITOR` runs.

use std::io::stdout;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::Show;
use crossterm::event::{
    DisableFocusChange, EnableFocusChange, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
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
    /// The panic hook left the full screen: a background task panicked.
    left: Arc<AtomicBool>,
}

impl TerminalGuard {
    /// `ratatui::try_init` enters raw mode and the alternate screen and installs a panic
    /// hook that restores them. Where the terminal supports it, keys are reported
    /// unambiguously (Shift+Enter differs from Enter); the extra hook undoes that first.
    /// The terminal reports focus changes where it can (notifications for the open thread
    /// go out only while the terminal is not focused).
    pub fn enter() -> Result<Self, String> {
        let terminal =
            ratatui::try_init().map_err(|err| format!("cannot start the terminal UI: {err}"))?;
        let _ = execute!(stdout(), EnableFocusChange);
        let enhanced = supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
            .is_ok();
        let left = Arc::new(AtomicBool::new(false));
        Self::chain_panic_hook(enhanced, Arc::clone(&left));
        Ok(Self {
            terminal,
            enhanced,
            left,
        })
    }

    /// Enters the full screen again after a panic of a background task left it.
    pub fn recover(&mut self) -> Result<(), String> {
        if self.left.swap(false, Ordering::Relaxed) {
            self.resume()?;
        }
        Ok(())
    }

    /// Leaves the full screen while `run` runs (e.g. `$EDITOR`), then enters it again.
    pub fn suspended<T>(&mut self, run: impl FnOnce() -> T) -> Result<T, String> {
        self.suspend()?;
        let out = run();
        self.resume()?;
        Ok(out)
    }

    /// Leaves the full screen (for `$EDITOR`); [`Self::resume`] enters it again.
    pub fn suspend(&mut self) -> Result<(), String> {
        if self.enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout(), DisableFocusChange);
        execute!(stdout(), LeaveAlternateScreen, Show)
            .and_then(|()| disable_raw_mode())
            .map_err(|err| format!("cannot leave the terminal UI: {err}"))
    }

    pub fn resume(&mut self) -> Result<(), String> {
        enable_raw_mode()
            .and_then(|()| execute!(stdout(), EnterAlternateScreen))
            .and_then(|()| self.terminal.clear())
            .map_err(|err| format!("cannot restore the terminal UI: {err}"))?;
        let _ = execute!(stdout(), EnableFocusChange);
        if self.enhanced {
            let _ = execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }
        Ok(())
    }

    fn chain_panic_hook(enhanced: bool, left: Arc<AtomicBool>) {
        let restore = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if enhanced {
                let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
            }
            let _ = execute!(stdout(), DisableFocusChange);
            restore(info);
            left.store(true, Ordering::Relaxed);
        }));
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.enhanced {
            let _ = execute!(stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(stdout(), DisableFocusChange);
        let _ = ratatui::try_restore();
        let _ = self.terminal.show_cursor();
    }
}
