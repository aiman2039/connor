//! `@path` mentions: the file picker over the input, and attaching the mentioned files
//! as `[context]` notes when a message is sent. A mentioned image (PNG, JPEG, GIF, WebP)
//! is attached as an image and shown as `[image: name (size)]`.

use std::path::PathBuf;

use connor_backend::agent::{
    AgentThread, FILE_SEARCH_LIMIT, FileQuery, FileSearch, MentionHelpers, MentionInput,
    PromptParts,
};
use connor_backend::llm::{ContentBlock, ImageRef, Role};

use super::Controller;
use crate::tui::mention::MentionPicker;
use crate::tui::sheet::{SheetItem, SheetRow};
use crate::tui::transcript::{Entry, Transcript};

/// At most this many names of a folder; the user types more of the name for the rest.
const MAX_ENTRIES: usize = 200;

impl Controller {
    /// Opens, updates or closes the picker for the word at the cursor. Called after
    /// every key; the file list is read once per mention.
    pub(super) fn refresh_mention(&mut self) {
        let active = MentionPicker::active(self.app.input.text(), self.app.input.cursor());
        let Some((start, query)) = active else {
            self.app.mention = None;
            self.mention_closed = None;
            return;
        };
        if self.mention_closed == Some(start) {
            self.app.mention = None;
            return;
        }
        self.mention_closed = None;
        let same = self.app.mention.as_ref().filter(|m| m.start == start);
        if same.is_some_and(|m| m.query == query) {
            return;
        }
        if same.is_none() {
            self.files = None;
        }
        let items = self.rank_files(&query);
        self.app.mention = Some(MentionPicker {
            start,
            query,
            items,
            selected: 0,
        });
    }

    pub(super) fn move_mention(&mut self, delta: isize) {
        if let Some(picker) = &mut self.app.mention {
            picker.move_by(delta);
        }
    }

    /// Tab / Enter: `@path ` replaces the typed mention.
    pub(super) fn pick_mention(&mut self) {
        let Some(picker) = self.app.mention.take() else {
            return;
        };
        if let Some(path) = picker.selection() {
            self.app
                .input
                .replace_before_cursor(picker.start, &format!("@{path} "));
        }
    }

    pub(super) fn close_mention(&mut self) {
        if let Some(picker) = self.app.mention.take() {
            self.mention_closed = Some(picker.start);
        }
    }

    /// Attaches the files `text` mentions to the open thread's next message and returns
    /// the text to send (`@@` → `@`). Says what was attached.
    pub(super) fn attach_mentions(&mut self, text: String) -> Result<String, String> {
        if !text.contains('@') {
            return Ok(text);
        }
        let open = self.open.as_mut().ok_or("no thread is open")?;
        let thread = open.run.thread_mut().ok_or("a run is in progress")?;
        let before = thread.messages.len();
        let pending_before = thread.pending_context();
        let images_before = Self::unsent_images(thread).len();
        let report = MentionHelpers::attach(MentionInput {
            thread,
            thread_root: &open.thread_root,
            text: &text,
        });
        let images: Vec<String> = Self::unsent_images(thread)
            .into_iter()
            .skip(images_before)
            .map(Transcript::image_line)
            .collect();
        if thread.messages.len() != before || thread.pending_context() != pending_before {
            open.saved = self
                .store
                .save(thread, open.saved)
                .map_err(|err| err.to_string())?;
        }
        if let Some(summary) = report.summary() {
            self.app.transcript.notice(summary);
        }
        for line in images {
            self.app.transcript.push(Entry::User(line));
        }
        Ok(report.message)
    }

    /// The images in the thread's unsent user turn.
    fn unsent_images(thread: &AgentThread) -> Vec<&ImageRef> {
        thread
            .messages
            .last()
            .filter(|m| m.role == Role::User)
            .map_or_default(|m| {
                m.content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Image(image) => Some(image),
                        _ => None,
                    })
                    .collect()
            })
    }

    /// The picker's files for `query`, from the open thread's root (its worktree).
    pub(super) fn rank_files(&mut self, query: &str) -> Vec<String> {
        let root = self.search_root();
        if self.files.as_ref().is_none_or(|(at, _)| *at != root) {
            let files = FileSearch::list(&root);
            self.files = Some((root, files));
        }
        let scope = self.scope();
        let files = self.files.as_ref().map_or(&[][..], |(_, f)| f.as_slice());
        FileSearch::rank(
            files,
            &FileQuery {
                query,
                scope: &scope,
                limit: FILE_SEARCH_LIMIT,
            },
        )
    }

    /// The folders and files of the folder in `query` whose names start with its last part.
    pub(super) fn folder_rows(&self, query: &str) -> Vec<SheetRow> {
        let typed = match query {
            "~" | ".." => format!("{query}/"),
            _ => query.to_string(),
        };
        let (folder, start) = typed.split_at(typed.rfind('/').map_or(0, |at| at + 1));
        let root = self.search_root();
        let found = FileSearch::in_folder(&PromptParts::expand(&root, folder), start);
        let mut names = match found {
            Ok(names) => names,
            Err(err) => return vec![SheetRow::Text(format!("Cannot read {folder}: {err}"))],
        };
        if names.is_empty() {
            return vec![SheetRow::Text("No file matches".to_string())];
        }
        names.truncate(MAX_ENTRIES);
        let item = |name: String| {
            SheetRow::Item(SheetItem {
                id: format!("{folder}{name}"),
                label: name,
                ..SheetItem::default()
            })
        };
        names.into_iter().map(item).collect()
    }

    fn search_root(&self) -> PathBuf {
        self.open
            .as_ref()
            .map_or_else(|| self.root.clone(), |o| o.thread_root.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use connor_backend::agent::ThreadStore;
    use connor_backend::llm::{ModelSettings, Provider};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use serde_json::json;

    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::keys::KeyMap;
    use crate::tui::state::PickKind;
    use crate::tui::transcript::Entry;
    use crate::tui::{ScriptedTurn, TuiCommand};

    fn repo() -> connor_backend::scope::TestRepo {
        let dir = connor_backend::scope::TestRepo::new("tui-mention");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("notes.md"), "notes\n").unwrap();
        dir.canonical()
    }

    fn controller(root: &Path, texts: &[&str]) -> Controller {
        let turns: Vec<ScriptedTurn> = texts
            .iter()
            .map(|t| {
                serde_json::from_value(json!({
                    "content": [{ "type": "text", "text": t }], "stop": "end_turn"
                }))
                .unwrap()
            })
            .collect();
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
            clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
            max_steps: 10,
            compact_at_tokens: 0,
        })
    }

    fn key(c: &mut Controller, code: KeyCode, modifiers: KeyModifiers) {
        if let Some(action) = KeyMap::action(c.app.key_context(), KeyEvent::new(code, modifiers)) {
            c.dispatch(action);
        }
    }

    fn press(c: &mut Controller, code: KeyCode) {
        key(c, code, KeyModifiers::NONE);
    }

    fn type_text(c: &mut Controller, text: &str) {
        for ch in text.chars() {
            press(c, KeyCode::Char(ch));
        }
    }

    async fn settle(c: &mut Controller) {
        while c.app.status.running {
            assert!(c.next().await, "bridge closed during a run");
        }
    }

    fn notices(c: &Controller) -> String {
        c.app
            .transcript
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Notice(n) => Some(n.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn at_opens_the_file_picker_and_send_attaches_the_files() {
        let root = repo();
        let mut c = controller(&root, &["ok"]);
        type_text(&mut c, "read @");
        let picker = c.app.mention.clone().unwrap();
        // Scope `a` first.
        assert_eq!(picker.items, ["a/main.rs", "notes.md"]);
        type_text(&mut c, "no");
        assert_eq!(c.app.mention.as_ref().unwrap().items, ["notes.md"]);
        press(&mut c, KeyCode::Backspace);
        press(&mut c, KeyCode::Backspace);
        press(&mut c, KeyCode::Down);
        assert_eq!(
            c.app.mention.as_ref().unwrap().selection(),
            Some("notes.md")
        );
        press(&mut c, KeyCode::Up);
        press(&mut c, KeyCode::Tab);
        assert_eq!(c.app.input.text(), "read @a/main.rs ");
        assert!(c.app.mention.is_none());

        // Esc closes the picker for this `@`; a new `@` opens it again.
        type_text(&mut c, "@");
        assert!(c.app.mention.is_some());
        press(&mut c, KeyCode::Esc);
        assert!(c.app.mention.is_none());
        type_text(&mut c, "n");
        assert!(c.app.mention.is_none(), "stays closed for this mention");
        press(&mut c, KeyCode::Backspace);
        press(&mut c, KeyCode::Backspace);
        type_text(&mut c, "and @@me");
        assert!(c.app.mention.is_none(), "`@@` is not a mention");

        press(&mut c, KeyCode::Enter);
        assert!(c.app.status.running);
        settle(&mut c).await;
        assert!(
            notices(&c).contains("attached: 1 file (a/main.rs)"),
            "{}",
            notices(&c)
        );
        let id = c.app.status.thread_id.clone().unwrap();
        let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
        let first = format!("{:?}", thread.messages[0].content);
        assert!(
            first.contains("[context] [file a/main.rs]\\nfn main() {}"),
            "{first}"
        );
        assert!(first.contains("read @a/main.rs and @me"), "{first}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn image_mentions_attach_the_image() {
        let root = repo();
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png.extend(b"IHDR");
        png.extend(4u32.to_be_bytes());
        png.extend(5u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(root.join("a/shot.png"), &png).unwrap();
        let mut c = controller(&root, &["a picture"]);
        type_text(&mut c, "what is @");
        assert!(
            c.app
                .mention
                .as_ref()
                .unwrap()
                .items
                .contains(&"a/shot.png".to_string())
        );
        type_text(&mut c, "a/shot.png");
        press(&mut c, KeyCode::Esc);
        press(&mut c, KeyCode::Enter);
        settle(&mut c).await;
        assert!(
            notices(&c).contains("attached: 1 image (a/shot.png)"),
            "{}",
            notices(&c)
        );
        let line = format!("[image: shot.png ({} B)]", png.len());
        let entries = &c.app.transcript.entries;
        assert_eq!(entries[1], Entry::User(line.clone()), "{entries:?}");
        assert_eq!(entries[2], Entry::User("what is @a/shot.png".into()));
        let id = c.app.status.thread_id.clone().unwrap();
        let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
        let image = match &thread.messages[0].content[0] {
            connor_backend::llm::ContentBlock::Image(image) => image,
            other => unreachable!("no image: {other:?}"),
        };
        assert_eq!((image.width, image.height), (Some(4), Some(5)));
        assert!(
            connor_backend::scope::UserState::dir(&root)
                .join(&image.path)
                .is_file()
        );
        // Reopened: the saved history shows the same line.
        let reopened = crate::tui::transcript::Transcript::from_thread(&thread);
        assert_eq!(reopened.entries[0], Entry::User(line));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn esc_esc_on_an_empty_input_rewinds_into_a_fork() {
        let root = repo();
        let mut c = controller(&root, &["first answer", "second answer"]);
        type_text(&mut c, "one");
        press(&mut c, KeyCode::Enter);
        settle(&mut c).await;
        type_text(&mut c, "two");
        press(&mut c, KeyCode::Enter);
        settle(&mut c).await;
        let old = c.app.status.thread_id.clone().unwrap();

        press(&mut c, KeyCode::Esc);
        assert!(c.app.overlay.is_none());
        assert!(c.app.flash.as_deref().unwrap().contains("Esc again"));
        // Another key between the two Esc presses disarms it.
        type_text(&mut c, "x");
        press(&mut c, KeyCode::Backspace);
        press(&mut c, KeyCode::Esc);
        assert!(c.app.overlay.is_none());
        press(&mut c, KeyCode::Esc);
        let overlay = c.app.overlay.as_ref().unwrap();
        assert_eq!(overlay.title, "Go back to an earlier reply");
        assert_eq!(overlay.picker.as_ref().unwrap().kind, PickKind::Rewind);
        let text = overlay.lines.join("\n");
        assert!(
            text.contains(" 1. second answer\n 2. first answer"),
            "{text}"
        );

        // Pick the older reply: a fork with the history up to it.
        press(&mut c, KeyCode::Down);
        press(&mut c, KeyCode::Enter);
        let new = c.app.status.thread_id.clone().unwrap();
        assert_ne!(new, old);
        let (header, fork, _) = ThreadStore::new(&root).load(&new).unwrap();
        assert_eq!(header.origin.parent(), Some(old.as_str()));
        assert_eq!(fork.messages.len(), 2);
        let (_, source, _) = ThreadStore::new(&root).load(&old).unwrap();
        assert_eq!(source.messages.len(), 4, "the old thread is unchanged");
        assert!(notices(&c).contains("at the picked reply"));

        // `/rewind` on a thread without replies says so.
        c.app.input.restore("/new".into());
        press(&mut c, KeyCode::Enter);
        c.app.input.restore("/rewind".into());
        press(&mut c, KeyCode::Enter);
        assert!(
            c.app
                .flash
                .as_deref()
                .unwrap()
                .contains("no finished reply")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ctrl_s_stashes_and_restores_drafts() {
        let root = repo();
        let mut c = controller(&root, &[]);
        type_text(&mut c, "draft one");
        key(&mut c, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(c.app.input.text(), "");
        assert_eq!(c.app.stashed, 1);
        type_text(&mut c, "draft two");
        key(&mut c, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(c.app.stashed, 2);
        key(&mut c, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(c.app.input.text(), "draft two");
        assert_eq!(c.app.stashed, 1);
        c.app.input.take();
        key(&mut c, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(c.app.input.text(), "draft one");
        c.app.input.take();
        key(&mut c, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(c.app.flash.as_deref().unwrap().contains("no stashed draft"));

        key(&mut c, KeyCode::Char('l'), KeyModifiers::CONTROL);
        assert!(c.take_redraw());
        assert!(!c.take_redraw());
        key(&mut c, KeyCode::Char('z'), KeyModifiers::CONTROL);
        assert_eq!(c.take_suspend(), cfg!(unix));
    }
}
