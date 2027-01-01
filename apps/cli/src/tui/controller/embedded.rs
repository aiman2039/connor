//! The embedded editor's controller side: open it on a `/context`, `/summary edit` or
//! `/spec edit` request, route keys to the vim engine, and apply its effects (save the
//! text, close, messages).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use editor::vim::{Effect, Key as VimKey};

use super::Controller;
use crate::tui::embedded::{self, EmbeddedEditor, Screen};
use crate::tui::system::external::{EditRequest, EditTarget};
use crate::tui::system::recovery::Draft;

const UNSAVED: &str = "E37: No write since last change (add ! to override)";
/// Fits in 48 columns.
const KEPT: &str = "Earlier unsaved text is kept: see the chat";
const CHANGED_ON_DISK: &str = "not saved: the file changed on disk (:w! overwrites, :e! reloads)";

impl Controller {
    /// Open the in-app editor on `request`.
    pub fn open_embedded(&mut self, request: EditRequest) {
        let on_disk = self.embedded_file(&request).ok();
        let mut ed = EmbeddedEditor::new(request, on_disk);
        let title = ed.title();
        let kept = self.unsaved.list();
        for text in kept.iter().filter(|k| k.title == title) {
            self.app.transcript.notice(text.notice());
            ed.set_message(KEPT);
        }
        self.app.embedded = Some(ed);
        self.app.flash = None;
    }

    /// Says where the unsaved texts of earlier ends of the process are.
    pub fn show_unsaved(&mut self) {
        for text in self.unsaved.list() {
            self.app.transcript.notice(text.notice());
        }
    }

    /// True while the in-app editor has the keys and the screen.
    pub fn embedded_open(&self) -> bool {
        self.app.embedded.is_some()
    }

    /// Apply one key to the open in-app editor and its effects.
    pub fn embedded_key(&mut self, key: KeyEvent) {
        let Some(ed) = &self.app.embedded else {
            return;
        };
        if key.code == KeyCode::Char('g') && key.modifiers == KeyModifiers::CONTROL {
            self.editor_request = Some(ed.text_for_save());
            return;
        }
        for vkey in embedded::map_keys(key, ed.mode()) {
            self.embedded_press(vkey);
        }
    }

    /// Ctrl+G came back from `$VISUAL` / `$EDITOR`: a changed text is saved, because the
    /// user saved it there. A refused save leaves it here.
    pub(super) fn embedded_edited(&mut self, text: Result<Option<String>, String>) {
        let Some(mut ed) = self.app.embedded.take() else {
            return;
        };
        match text {
            Ok(Some(text)) if text != ed.text_for_save() => {
                ed.replace_text(text);
                if self.save_embedded(&mut ed, false) {
                    self.unsaved.hold(None);
                    self.embedded_closed(&ed.request.target);
                    return;
                }
                self.unsaved.hold(Some(Draft {
                    title: ed.title(),
                    text: ed.doc.text(),
                }));
            }
            Ok(Some(_)) => ed.set_message("nothing changed"),
            Ok(None) => ed.set_message("the editor exited with an error; nothing changed"),
            Err(reason) => ed.set_message(reason),
        }
        self.app.embedded = Some(ed);
    }

    fn embedded_closed(&mut self, target: &EditTarget) {
        if *target == EditTarget::Plan {
            self.ask_plan();
        }
        if *target == EditTarget::Fleet {
            self.ask_fleet();
        }
        if let Err(reason) = self.context_edited() {
            self.app.flash = Some(reason);
        }
    }

    fn embedded_press(&mut self, vkey: VimKey) {
        let Some(mut ed) = self.app.embedded.take() else {
            return;
        };
        let screen = Screen::new(self.app.size);
        ed.begin_key(screen.body_rows());
        let effects = ed.press(vkey);
        let mut keep = true;
        for effect in effects {
            match effect {
                Effect::Save | Effect::SaveAll => {
                    self.save_embedded(&mut ed, false);
                }
                Effect::SaveForce => {
                    self.save_embedded(&mut ed, true);
                }
                Effect::WriteQuit { force } | Effect::WriteQuitAll { force } => {
                    if self.save_embedded(&mut ed, force) {
                        keep = false;
                    }
                }
                Effect::Quit | Effect::QuitAll { force: false } if ed.dirty() => {
                    ed.set_message(UNSAVED);
                }
                Effect::Quit | Effect::QuitAll { .. } | Effect::QuitForce => keep = false,
                Effect::Reload { force: false } if ed.dirty() => ed.set_message(UNSAVED),
                Effect::Reload { .. } => match self.embedded_file(&ed.request) {
                    Ok(text) => ed.reload(text),
                    Err(reason) => ed.set_message(reason),
                },
                Effect::Message(text) => ed.set_message(text),
                // The jump effects only mean "no older / newer jump in this file".
                Effect::Bell | Effect::JumpBack | Effect::JumpForward => {}
                // Panes, tabs, other files and language servers: this editor has one file.
                _ => ed.set_message("not available here: this editor has one file"),
            }
        }
        self.unsaved.hold((keep && ed.dirty()).then(|| Draft {
            title: ed.title(),
            text: ed.doc.text(),
        }));
        if keep {
            ed.after_key(screen);
            self.app.embedded = Some(ed);
        } else {
            self.embedded_closed(&ed.request.target);
        }
    }

    /// Re-fit the editor's scroll position after the terminal resized.
    pub fn embedded_resize(&mut self) {
        let screen = Screen::new(self.app.size);
        if let Some(ed) = self.app.embedded.as_mut() {
            ed.after_key(screen);
        }
    }

    /// The editor's text as it is on disk or in the thread now.
    fn embedded_file(&self, request: &EditRequest) -> Result<String, String> {
        match &request.target {
            EditTarget::Spec { folder } => self.spec_file_text(folder),
            EditTarget::Meta { folder } => self.meta_file_text(folder),
            EditTarget::Kept(kept) => self.kept_file_text(*kept),
            EditTarget::File { path } => self.context_file_text(path),
            EditTarget::History { place, .. } => self.conversation_text(*place),
            EditTarget::Lasting { at, kept } => self.lasting_text(*at, *kept),
            EditTarget::Plan => self.plan_text(),
            EditTarget::Fleet => Ok(self.fleet.text()),
            EditTarget::Summary => Ok(self.context_thread()?.0.summary.unwrap_or_default()),
            EditTarget::Context => Ok(self
                .context_thread()?
                .0
                .pending_context()
                .unwrap_or_default()),
        }
    }

    /// Save the buffer through [`Controller::finish_edit`] and show its notice; false
    /// and a message in the editor when the write fails, the `.connor.jsonc` check rejects the
    /// text, or (without `force`) the file changed on disk since the editor read it.
    fn save_embedded(&mut self, ed: &mut EmbeddedEditor, force: bool) -> bool {
        if !force && self.embedded_file(&ed.request).ok() != ed.on_disk {
            ed.set_message(CHANGED_ON_DISK);
            return false;
        }
        let text = ed.text_for_save();
        let before = self.app.transcript.entries.len();
        match self.finish_edit(&ed.request, Ok(text)) {
            None => {
                ed.mark_saved();
                ed.on_disk = self.embedded_file(&ed.request).ok();
                let notice = self.new_notice(before);
                ed.set_message(notice.unwrap_or_else(|| "saved".to_string()));
                true
            }
            Some(reason) => {
                ed.set_message(reason);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use connor_backend::llm::{ModelSettings, Provider};
    use connor_backend::scope::TestRepo;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::tui::TuiCommand;
    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::keys::KeyMap;
    use crate::tui::system::external::{EditRequest, EditTarget};

    fn repo() -> TestRepo {
        let dir = TestRepo::new("tui-embedded");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            r#"{ "title": "A", "oneLiner": "the a" }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            "# A\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n",
        )
        .unwrap();
        dir.canonical()
    }

    fn controller(root: &std::path::Path) -> Controller {
        Controller::new(ControllerInput {
            handle: tokio::runtime::Handle::current(),
            root: root.to_path_buf(),
            defaults: NewThreadDefaults {
                scope: "a".into(),
                goal: "g".into(),
                settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
                instance: None,
                worktree: false,
            },
            clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(Vec::new()))),
            max_steps: 10,
            compact_at: Some(0),
        })
    }

    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_text(c: &mut Controller, text: &str) {
        for ch in text.chars() {
            c.embedded_key(plain(KeyCode::Char(ch)));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spec_edit_opens_in_the_app_and_wq_saves_it() {
        let dir = repo();
        let mut c = controller(&dir);
        let text = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: text.clone(),
        });
        assert!(c.embedded_open());
        // Append a line at the end and save: `G`, `o`, text, Esc, `:wq`.
        type_text(&mut c, "Goedited line");
        let after_typing = c.app.embedded.as_ref().map(|e| e.doc.text());
        assert!(
            after_typing
                .as_deref()
                .unwrap_or("")
                .contains("edited line"),
            "doc: {after_typing:?}"
        );
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":wq");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(!c.embedded_open());
        let saved = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert!(saved.contains("edited line"), "saved: {saved:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn q_refuses_unsaved_changes_and_q_bang_discards_them() {
        let dir = repo();
        let mut c = controller(&dir);
        let original = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: original.clone(),
        });
        type_text(&mut c, "Gochanged");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":q");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(c.embedded_open(), "a dirty buffer stays open on :q");
        assert_eq!(
            std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
            original
        );
        type_text(&mut c, ":q!");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(!c.embedded_open());
        assert_eq!(
            std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
            original
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unsaved_text_is_held_for_the_end_of_the_process_and_named_later() {
        let dir = repo();
        let mut c = controller(&dir);
        let path = dir.join("a/.connor.md");
        let original = std::fs::read_to_string(&path).unwrap();
        let request = EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: original.clone(),
        };
        c.open_embedded(request.clone());
        type_text(&mut c, "Gomine");
        // Discarded text is not kept.
        let unsaved = c.unsaved();
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":q!");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(unsaved.keep().is_none());

        // The process ends in the middle of an edit.
        c.open_embedded(request.clone());
        type_text(&mut c, "Gomine");
        let kept = unsaved.keep().unwrap().unwrap();
        assert!(
            std::fs::read_to_string(&kept.path)
                .unwrap()
                .contains("mine")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        // The next start says where it is, and so does the next edit of that file.
        let mut c = controller(&dir);
        c.show_unsaved();
        let place = kept.path.display().to_string();
        let said = |c: &Controller| {
            let entries = format!("{:?}", c.app.transcript.entries);
            entries.matches(&place).count()
        };
        assert_eq!(said(&c), 1);
        c.open_embedded(request);
        assert_eq!(said(&c), 2);
        let ed = c.app.embedded.as_ref().unwrap();
        let message = ed.message.clone().unwrap();
        assert!(message.contains("kept") && message.len() <= 46, "{message}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spec_edit_command_still_produces_a_request_the_loop_routes() {
        let dir = repo();
        let mut c = controller(&dir);
        for ch in "/spec edit a".chars() {
            let key = plain(KeyCode::Char(ch));
            if let Some(action) = KeyMap::action(c.app.key_context(), key) {
                c.dispatch(action);
            }
        }
        c.dispatch(crate::tui::keys::Action::Send);
        let request = c.take_edit().unwrap();
        assert!(matches!(request.target, EditTarget::Spec { .. }));
    }

    /// A terminal sends Esc and the next key as one event when they are typed fast.
    #[tokio::test(flavor = "multi_thread")]
    async fn esc_and_a_fast_colon_leave_insert_mode() {
        let dir = repo();
        let mut c = controller(&dir);
        let path = dir.join("a/.connor.md");
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: std::fs::read_to_string(&path).unwrap(),
        });
        type_text(&mut c, "Gofast");
        c.embedded_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::ALT));
        type_text(&mut c, "wq");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(!c.embedded_open());
        assert!(std::fs::read_to_string(&path).unwrap().ends_with("fast\n"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ctrl_g_edits_the_text_in_the_users_editor_and_saves_it() {
        let dir = repo();
        let mut c = controller(&dir);
        let path = dir.join("a/.connor.md");
        let text = std::fs::read_to_string(&path).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: text.clone(),
        });
        let ctrl_g = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        c.embedded_key(ctrl_g);
        let sent = c.take_editor_request().unwrap();
        assert_eq!(sent, text.trim_end());
        // Not saved there, or an error: the text stays open here.
        c.editor_finished(Ok(Some(sent.clone())));
        c.editor_finished(Ok(None));
        assert!(c.embedded_open());
        c.editor_finished(Ok(Some(format!("{sent}\nfrom vim"))));
        assert!(!c.embedded_open());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .ends_with("from vim\n")
        );
        assert!(c.app.input.text().is_empty(), "the message is not touched");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn qa_bang_discards_changes_and_qa_refuses_them() {
        let dir = repo();
        let mut c = controller(&dir);
        let original = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: original.clone(),
        });
        type_text(&mut c, "Gochanged");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":qa");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(c.embedded_open(), ":qa refuses a dirty buffer");
        type_text(&mut c, ":qa!");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(!c.embedded_open(), ":qa! closes a dirty buffer");
        assert_eq!(
            std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
            original
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reload_reads_the_file_on_disk() {
        let dir = repo();
        let mut c = controller(&dir);
        let text = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: text.clone(),
        });
        let changed = format!("{text}\nextra\n");
        std::fs::write(dir.join("a/.connor.md"), &changed).unwrap();
        type_text(&mut c, "Gojunk");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":e!");
        c.embedded_key(plain(KeyCode::Enter));
        let ed = c.app.embedded.as_ref().unwrap();
        assert_eq!(ed.doc.text(), changed);
        assert!(!ed.dirty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn meta_save_with_invalid_json_keeps_the_editor_open_with_the_error() {
        let dir = repo();
        let mut c = controller(&dir);
        c.open_embedded(EditRequest {
            target: EditTarget::Meta { folder: ".".into() },
            text: "{\n}\n".into(),
        });
        type_text(&mut c, "Go{{{");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":w");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(c.embedded_open(), "failed validation keeps the editor open");
        assert!(
            c.app
                .embedded
                .as_ref()
                .and_then(|e| e.message.clone())
                .is_some()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn w_refuses_a_file_that_changed_on_disk_and_w_bang_overwrites_it() {
        let dir = repo();
        let mut c = controller(&dir);
        let path = dir.join("a/.connor.md");
        let text = std::fs::read_to_string(&path).unwrap();
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: text.clone(),
        });
        let theirs = format!("{text}\ntheirs\n");
        std::fs::write(&path, &theirs).unwrap();
        type_text(&mut c, "Gomine");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":wq");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(c.embedded_open(), "a refused save keeps the editor open");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
        type_text(&mut c, ":w!");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(std::fs::read_to_string(&path).unwrap().contains("mine"));
        // The editor's own save is the new baseline.
        type_text(&mut c, "Goagain");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":w");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(std::fs::read_to_string(&path).unwrap().contains("again"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_editor_shows_what_a_save_found_and_what_it_cannot_do() {
        let dir = repo();
        let mut c = controller(&dir);
        let message = |c: &Controller| {
            let ed = c.app.embedded.as_ref().unwrap();
            ed.message.clone().unwrap_or_default()
        };
        c.open_embedded(EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
        });
        type_text(&mut c, ":sp");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(message(&c).contains("not available"), "{}", message(&c));
        // A line the block does not know, before `purpose`.
        type_text(&mut c, "/purpose");
        c.embedded_key(plain(KeyCode::Enter));
        type_text(&mut c, "Obogus line");
        c.embedded_key(plain(KeyCode::Esc));
        type_text(&mut c, ":w");
        c.embedded_key(plain(KeyCode::Enter));
        assert!(message(&c).contains("problem(s)"), "{}", message(&c));
    }
}
