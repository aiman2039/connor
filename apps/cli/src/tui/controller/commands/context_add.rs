//! "+ Add text" and "+ Add a file" of the `/context` list: a small list of its own over it,
//! where the user types the text or finds the file. ← → chooses how long it holds, Enter adds
//! it, Esc goes back.

use connor_backend::agent::PromptParts;

use super::Controller;
use crate::tui::controller::context_kept::Holds;
use crate::tui::sheet::{Sheet, SheetItem, SheetKind, SheetRow};

impl Controller {
    /// "Add text" and "Add a file", with the choice how long it holds.
    pub(super) fn open_add(&mut self, kind: SheetKind) -> Result<(), String> {
        // Said before the user writes, not after.
        self.not_running("add to the context")?;
        let file = kind == SheetKind::ContextPin;
        let mut sheet = Sheet {
            kind,
            title: if file { "Add a file" } else { "Add text" }.to_string(),
            subtitle: String::new(),
            rows: if file { self.pin_rows("") } else { Vec::new() },
            query: Some(String::new()),
            selected: 0,
            choice: Some(Holds::choice(kind)),
            ask: None,
        };
        sheet.subtitle = Holds::chosen(&sheet).says().to_string();
        self.app.sheet = Some(sheet);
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
        let holds = Holds::chosen(sheet);
        let text = sheet.query.clone().unwrap_or_default().trim().to_string();
        if text.is_empty() {
            return Err("write the text first, or Esc to go back".to_string());
        }
        // A refusal leaves what the user wrote on screen.
        let source = self.keep_text(holds, &text)?;
        let row = match holds {
            Holds::Next => source,
            _ => format!("part:{source}"),
        };
        self.back_to_context(&row)?;
        self.app.flash = Some(format!("Added: {}", holds.says()));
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
        let holds = self.app.sheet.as_ref().map_or(Holds::Thread, Holds::chosen);
        let source = self.keep_file(holds, path)?;
        self.back_to_context(&format!("part:{source}"))?;
        self.app.flash = Some(format!("Added: {}", holds.says()));
        Ok(())
    }

    /// Esc in a list: from a note or a file back to the context list, else closed.
    pub(in crate::tui::controller) fn sheet_close(&mut self) -> Result<(), String> {
        match self.app.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::ContextText) => self.back_to_context("new-text"),
            Some(SheetKind::ContextOwn) => self.back_to_context("parts"),
            Some(SheetKind::ContextPin) => self.back_to_context("new-pin"),
            Some(SheetKind::Models) => {
                self.back_to_providers();
                Ok(())
            }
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
        if let Some(sheet) = &mut self.app.sheet {
            sheet.select(row);
        }
        Ok(())
    }
}
