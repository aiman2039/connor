//! "+ Add a note" and "+ Pin a file" of the `/context` list: a small list of its own over
//! it, where the user types the note or finds the file. Enter does it, Esc goes back.

use super::Controller;
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};

impl Controller {
    pub(super) fn open_note(&mut self) -> Result<(), String> {
        // Said before the user writes, not after.
        self.not_running("add a note")?;
        self.app.sheet = Some(Sheet {
            kind: SheetKind::ContextNote,
            title: "Add a note".to_string(),
            subtitle: "goes with your next message only".to_string(),
            rows: Vec::new(),
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        });
        Ok(())
    }

    pub(super) fn open_pin(&mut self) -> Result<(), String> {
        self.not_running("pin a file")?;
        self.app.sheet = Some(Sheet {
            kind: SheetKind::ContextPin,
            title: "Pin a file".to_string(),
            subtitle: "goes with every message".to_string(),
            rows: self.pin_rows(""),
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        });
        Ok(())
    }

    /// The files that match `query`, best first.
    pub(in crate::tui::controller) fn pin_rows(&mut self, query: &str) -> Vec<SheetRow> {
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

    /// Enter in the note: saved, and the list shows it.
    pub(in crate::tui::controller) fn save_note(&mut self) -> Result<(), String> {
        let sheet = self.app.sheet.as_ref();
        let text = sheet.and_then(|s| s.query.clone()).unwrap_or_default();
        if text.trim().is_empty() {
            return Err("write the note first, or Esc to go back".to_string());
        }
        self.add_context(&text)?;
        self.back_to_context("notes")?;
        self.app.flash = Some("Added: it goes with your next message".to_string());
        Ok(())
    }

    /// Enter on a file.
    pub(in crate::tui::controller) fn pick_pin(&mut self, path: &str) -> Result<(), String> {
        self.pin(path)?;
        self.select_context(&format!("part:pin: {path}"));
        Ok(())
    }

    /// Esc in a list: from a note or a file back to the context list, else closed.
    pub(in crate::tui::controller) fn sheet_close(&mut self) -> Result<(), String> {
        match self.app.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::ContextNote) => self.back_to_context("new-note"),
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
