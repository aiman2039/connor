//! "+ Add text" and "+ Add a file" of the `/context` list: a small list of its own over it,
//! where the user types the text or finds the file. Enter does it, Esc goes back.

use connor_backend::agent::PromptParts;

use super::Controller;
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};

impl Controller {
    /// For the next message (`ContextNote`), or for every message (`ContextText`).
    pub(super) fn open_note(&mut self, kind: SheetKind) -> Result<(), String> {
        // Said before the user writes, not after.
        self.not_running("add text")?;
        let holds = if kind == SheetKind::ContextNote {
            "goes with your next message only"
        } else {
            "goes with every message of this thread"
        };
        self.app.sheet = Some(Sheet {
            kind,
            title: "Add text".to_string(),
            subtitle: holds.to_string(),
            rows: Vec::new(),
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        });
        Ok(())
    }

    pub(super) fn open_pin(&mut self) -> Result<(), String> {
        self.not_running("add a file")?;
        self.app.sheet = Some(Sheet {
            kind: SheetKind::ContextPin,
            title: "Add a file".to_string(),
            subtitle: "for every message; ~/ or / for other folders".to_string(),
            rows: self.pin_rows(""),
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        });
        Ok(())
    }

    /// The files that match `query`, best first; for `/…`, `~/…` and `../…` what is in that
    /// folder.
    pub(in crate::tui::controller) fn pin_rows(&mut self, query: &str) -> Vec<SheetRow> {
        if PromptParts::names_outside(query) {
            return self.folder_rows(query);
        }
        let files = self.rank_files(query);
        if files.is_empty() {
            return vec![SheetRow::Text("No file matches".to_string())];
        }
        let item = |path: String| {
            SheetRow::Item(SheetItem {
                id: path.clone(),
                label: path,
                ..SheetItem::default()
            })
        };
        files.into_iter().map(item).collect()
    }

    /// Enter in the text: saved, and the list shows it.
    pub(in crate::tui::controller) fn save_note(&mut self) -> Result<(), String> {
        let Some(sheet) = self.app.sheet.as_ref() else {
            return Ok(());
        };
        let next_only = sheet.kind == SheetKind::ContextNote;
        let text = sheet.query.clone().unwrap_or_default().trim().to_string();
        if text.is_empty() {
            return Err("write the text first, or Esc to go back".to_string());
        }
        if next_only {
            self.add_context(&text)?;
            self.back_to_context("notes")?;
            self.app.flash = Some("Added: it goes with your next message".to_string());
            return Ok(());
        }
        // Said here, with what the user wrote still on screen.
        let mut parts = self.context_thread()?.0.prompt_parts;
        parts.set_text(None, &text)?;
        self.app.sheet = None;
        self.change_parts(|old| *old = parts)?;
        self.back_to_context(&format!("part:{}", PromptParts::text_source(&text)))?;
        self.app.flash = Some("Added: it goes with every message of this thread".to_string());
        Ok(())
    }

    /// Enter on a file, or on a folder: the list goes into it.
    pub(in crate::tui::controller) fn pick_pin(&mut self, path: &str) -> Result<(), String> {
        if path.ends_with('/') {
            let rows = self.pin_rows(path);
            if let Some(sheet) = &mut self.app.sheet {
                sheet.query = Some(path.to_string());
                (sheet.rows, sheet.selected) = (rows, 0);
            }
            return Ok(());
        }
        self.pin(path)?;
        // A file outside the repo is kept under its real path.
        let pins = self.context_thread()?.0.prompt_parts.pins;
        let same = pins.iter().find(|p| p.path == path);
        if let Some(pin) = same.or(pins.last()) {
            self.select_context(&format!("part:{}", PromptParts::pin_source(&pin.path)));
        }
        Ok(())
    }

    /// Esc in a list: from a note or a file back to the context list, else closed.
    pub(in crate::tui::controller) fn sheet_close(&mut self) -> Result<(), String> {
        match self.app.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::ContextNote) => self.back_to_context("new-note"),
            Some(SheetKind::ContextText) => self.back_to_context("new-text"),
            Some(SheetKind::ContextOwn) => self.back_to_context("parts"),
            Some(SheetKind::ContextPin) => self.back_to_context("new-pin"),
            Some(SheetKind::ContextHistory) => self.back_to_context("history"),
            _ => {
                let ask = self.app.sheet.take().and_then(|s| s.ask);
                self.app.overlay = ask.and_then(|a| a.under).map(|under| *under);
                Ok(())
            }
        }
    }

    fn back_to_context(&mut self, row: &str) -> Result<(), String> {
        self.show_context()?;
        self.select_context(row);
        Ok(())
    }

    fn select_context(&mut self, row: &str) {
        if let Some(sheet) = &mut self.app.sheet {
            sheet.select(row);
        }
    }
}
