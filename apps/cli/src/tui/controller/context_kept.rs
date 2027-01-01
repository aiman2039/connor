//! How long a text or file of the `/context` list holds, and what depends on that: adding,
//! moving, changing and removing it. What holds for every thread is only this user's
//! (`KeptContext`), and the next start of Connor has it too.

use connor_backend::agent::{KeptContext, KeptFor, Lasting, LastingFrom, PromptParts};

use super::Controller;
use crate::tui::sheet::{Sheet, SheetChoice, SheetKind};
use crate::tui::system::external::{EditRequest, EditTarget};

/// How long it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    Next,
    Thread,
    Kept(KeptFor),
}

/// ← → goes through these; a file cannot go with one message only (`@path` does that).
const FOR_FILE: [Holds; 3] = [
    Holds::Thread,
    Holds::Kept(KeptFor::Project),
    Holds::Kept(KeptFor::Everywhere),
];
const FOR_TEXT: [Holds; 4] = [Holds::Next, FOR_FILE[0], FOR_FILE[1], FOR_FILE[2]];

impl Holds {
    fn all(kind: SheetKind) -> &'static [Self] {
        if kind == SheetKind::ContextText {
            &FOR_TEXT
        } else {
            &FOR_FILE
        }
    }

    /// Short: all of them fit in 44 columns.
    fn name(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::Thread => "thread",
            Self::Kept(KeptFor::Project) => "project",
            Self::Kept(KeptFor::Everywhere) => "everywhere",
        }
    }

    pub fn says(self) -> &'static str {
        match self {
            Self::Next => "goes with your next message only",
            Self::Thread => "goes with this thread only",
            Self::Kept(KeptFor::Project) => "every thread of this project",
            Self::Kept(KeptFor::Everywhere) => "every thread of every project",
        }
    }

    /// Where a part is kept; `None` for a file of `.connor.jsonc`.
    fn of(part: &Lasting) -> Option<Self> {
        match part.from {
            LastingFrom::Text | LastingFrom::Pin => Some(Self::Thread),
            LastingFrom::Kept(kept) => Some(Self::Kept(kept)),
            LastingFrom::Project => None,
        }
    }

    /// The choice at the bottom of "Add text" and "Add a file": for this project at first,
    /// so what the user adds is still there in the next thread.
    pub fn choice(kind: SheetKind) -> SheetChoice {
        let all = Self::all(kind);
        let project = Self::Kept(KeptFor::Project);
        SheetChoice {
            label: "For".to_string(),
            options: all.iter().map(|h| h.name().to_string()).collect(),
            selected: all.iter().position(|h| *h == project).unwrap_or(0),
        }
    }

    pub fn chosen(sheet: &Sheet) -> Self {
        let at = sheet.choice.as_ref().map_or(0, |c| c.selected);
        let all = Self::all(sheet.kind);
        all.get(at).copied().unwrap_or(Self::Thread)
    }
}

impl Controller {
    /// The text or file with this `source`, and where it is kept.
    pub(super) fn kept_part(&self, source: &str) -> Result<Option<(Lasting, Holds)>, String> {
        let (thread, root) = self.context_thread()?;
        let all = thread.prompt_parts.lasting(&root);
        let part = all.into_iter().find(|p| p.source == source);
        Ok(part.and_then(|part| Holds::of(&part).map(|holds| (part, holds))))
    }

    /// Adds a text; returns its source.
    pub(super) fn keep_text(&mut self, holds: Holds, text: &str) -> Result<String, String> {
        match holds {
            Holds::Next => {
                self.add_context(text)?;
                return Ok("notes".to_string());
            }
            Holds::Thread => {
                let mut parts = self.context_thread()?.0.prompt_parts;
                parts.set_text(None, text)?;
                self.change_parts(|old| *old = parts)?;
            }
            Holds::Kept(kept) => {
                let root = self.context_thread()?.1;
                KeptContext::change(&root, kept, |all| all.set_text(None, text))?;
            }
        }
        Ok(PromptParts::text_source(text.trim()))
    }

    /// Adds a file; returns its source.
    pub(super) fn keep_file(&mut self, holds: Holds, path: &str) -> Result<String, String> {
        let Holds::Kept(kept) = holds else {
            self.change_paths(|paths| paths.push(path.to_string()))?;
            // A file outside the repo is kept under its real path.
            let pins = self.context_thread()?.0.prompt_parts.pins;
            let same = pins.iter().find(|p| p.path == path).or(pins.last());
            return Ok(same.map_or_else(String::new, |pin| PromptParts::pin_source(&pin.path)));
        };
        let root = self.context_thread()?.1;
        let mut real = String::new();
        KeptContext::change(&root, kept, |all| {
            real = all.add_file(&root, kept, path)?;
            Ok(())
        })?;
        Ok(PromptParts::file_source(&real))
    }

    /// Removes a text or file from where it is kept, and its switch.
    pub(super) fn unkeep(&mut self, part: &Lasting, holds: Holds) -> Result<(), String> {
        let source = part.source.clone();
        match holds {
            Holds::Kept(kept) => {
                let root = self.context_thread()?.1;
                KeptContext::change(&root, kept, |all| {
                    if part.is_file() {
                        all.files.retain(|path| *path != part.name);
                        Ok(())
                    } else {
                        all.set_text(Some(&source), "")
                    }
                })?;
            }
            _ if part.is_file() => self.change_paths(|paths| paths.retain(|p| *p != part.name))?,
            _ => {
                let mut parts = self.context_thread()?.0.prompt_parts;
                parts.set_text(Some(&source), "")?;
                self.change_parts(|old| *old = parts)?;
            }
        }
        self.change_parts(|parts| {
            parts.off.remove(&source);
        })
    }

    /// ← → on a text or file: it holds shorter or longer.
    pub(super) fn move_kept(&mut self, source: &str, delta: isize) -> Result<(), String> {
        let Some((part, holds)) = self.kept_part(source)? else {
            return Ok(());
        };
        self.not_running("move it")?;
        let at = FOR_FILE.iter().position(|h| *h == holds).unwrap_or(0);
        let Some(next) = at.checked_add_signed(delta).and_then(|at| FOR_FILE.get(at)) else {
            return Ok(());
        };
        let new = if part.is_file() {
            self.keep_file(*next, &part.name)?
        } else {
            self.keep_text(*next, &part.name)?
        };
        self.unkeep(&part, holds)?;
        if let Some(sheet) = &mut self.app.sheet {
            sheet.select(&format!("part:{new}"));
        }
        self.app.flash = Some(format!("Now for {}", next.says()));
        Ok(())
    }

    /// Opens one of the user's texts in the in-app editor; `false` when `source` is none.
    pub(super) fn edit_kept(&mut self, source: &str) -> Result<bool, String> {
        let Some((part, holds)) = self.kept_part(source)?.filter(|(p, _)| !p.is_file()) else {
            return Ok(false);
        };
        let kept = match holds {
            Holds::Kept(kept) => Some(kept),
            _ => None,
        };
        let texts = self.kept_texts(kept)?;
        let at = texts.iter().position(|t| *t == part.name);
        self.edit = Some(EditRequest {
            target: EditTarget::Lasting {
                at: at.ok_or("this text is not there any more")?,
                kept,
            },
            text: part.name,
        });
        Ok(true)
    }

    /// The context file that sets the text around the prompts: this project when it sets
    /// any of it, else all projects when that one does, else this project.
    pub(super) fn around_file(&self) -> Result<KeptFor, String> {
        let (_, root) = self.context_thread()?;
        let has = |kept| {
            KeptContext::load(&root, kept).is_ok_and(|all| {
                [
                    all.system_prefix,
                    all.system_suffix,
                    all.user_prefix,
                    all.user_suffix,
                ]
                .iter()
                .any(|text| !text.trim().is_empty())
            })
        };
        Ok(if has(KeptFor::Project) || !has(KeptFor::Everywhere) {
            KeptFor::Project
        } else {
            KeptFor::Everywhere
        })
    }

    /// A context file as it is now, for the in-app editor.
    pub(in crate::tui::controller) fn kept_file_text(
        &self,
        kept: KeptFor,
    ) -> Result<String, String> {
        let (_, root) = self.context_thread()?;
        KeptContext::file_text(&root, kept)
    }

    /// Saves a context file the user edited; refused when Connor cannot read it.
    pub(super) fn save_kept_file(&mut self, kept: KeptFor, text: &str) -> Result<(), String> {
        let (_, root) = self.context_thread()?;
        KeptContext::write_text(&root, kept, text)?;
        self.app.transcript.notice(match kept {
            KeptFor::Project => {
                "saved the context of this project; it counts from the next message".to_string()
            }
            KeptFor::Everywhere => {
                "saved your context for every project; it counts from the next message".to_string()
            }
        });
        if self.app.sheet.is_some() {
            self.refill_context()?;
        }
        Ok(())
    }

    /// The texts of the open thread, or those kept for every thread.
    fn kept_texts(&self, kept: Option<KeptFor>) -> Result<Vec<String>, String> {
        let (thread, root) = self.context_thread()?;
        match kept {
            Some(kept) => Ok(KeptContext::load(&root, kept)?.texts),
            None => Ok(thread.prompt_parts.texts),
        }
    }

    /// One text for every message as it is now, for the in-app editor.
    pub(super) fn lasting_text(&self, at: usize, kept: Option<KeptFor>) -> Result<String, String> {
        let texts = self.kept_texts(kept)?;
        let text = texts.get(at).ok_or("this text is not there any more")?;
        Ok(text.clone())
    }

    pub(super) fn save_lasting(
        &mut self,
        (at, kept): (usize, Option<KeptFor>),
        text: &str,
    ) -> Result<(), String> {
        if text.trim().is_empty() {
            return Err("the text is empty: x in the list removes it".to_string());
        }
        let was = PromptParts::text_source(&self.lasting_text(at, kept)?);
        let holds = if let Some(kept) = kept {
            let root = self.context_thread()?.1;
            KeptContext::change(&root, kept, |all| all.set_text(Some(&was), text))?;
            Holds::Kept(kept)
        } else {
            let mut parts = self.context_thread()?.0.prompt_parts;
            parts.set_text(Some(&was), text)?;
            self.change_parts(|old| *old = parts)?;
            Holds::Thread
        };
        let says = format!("saved: {}", holds.says());
        self.app.transcript.notice(says);
        Ok(())
    }
}
