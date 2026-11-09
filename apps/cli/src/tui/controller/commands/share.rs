//! History group, part 2: `/copy [N]` (a reply to the clipboard) and `/export [file]
//! [--force]` (the thread as Markdown).

use std::path::{Path, PathBuf};

use connor_backend::agent::{AgentThread, ThreadExport, ThreadHeader};

use super::Controller;
use crate::tui::clipboard::ClipboardHelpers;

impl Controller {
    /// `/copy [N]`: the Nth-latest finished reply (default 1) to the clipboard.
    pub(super) fn copy_reply(&mut self, arg: Option<&str>) -> Result<(), String> {
        let n = Self::reply_number(arg)?;
        let (_, thread) = self.saved_thread()?;
        let replies = Self::finished_replies(&thread);
        let count = replies.len();
        let reply = count
            .checked_sub(n)
            .and_then(|at| replies.get(at))
            .ok_or_else(|| match count {
                0 => "no finished reply to copy yet".to_string(),
                _ => format!("there are only {count} finished replies"),
            })?;
        let how = ClipboardHelpers::copy(self.clipboard.as_ref(), &reply.text)?;
        let which = if n == 1 {
            "the last reply".to_string()
        } else {
            format!("reply {n} from the end")
        };
        self.app.transcript.notice(format!(
            "copied {which} ({} chars) {how}",
            reply.text.chars().count()
        ));
        Ok(())
    }

    /// `/export [file] [--force]`: writes the thread as Markdown in the current folder.
    pub(super) fn export_thread(&mut self, args: &[String]) -> Result<(), String> {
        let force = args.iter().any(|a| a.trim() == "--force");
        let file = args
            .iter()
            .map(|a| a.trim())
            .find(|a| *a != "--force" && !a.is_empty());
        let (header, thread) = self.saved_thread()?;
        let cwd = std::env::current_dir().map_err(|err| format!("no current folder: {err}"))?;
        let path = Self::export_path(&cwd, file, &header.id);
        if path.exists() && !force {
            return Err(format!(
                "{} exists; add --force to overwrite it",
                path.display()
            ));
        }
        let markdown = ThreadExport::markdown(&thread, &header);
        std::fs::write(&path, &markdown)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        self.app.transcript.notice(format!(
            "exported the thread to {} ({} bytes)",
            path.display(),
            markdown.len()
        ));
        Ok(())
    }

    /// Where `/export` writes: `file` (relative to `cwd`; a folder gets the default
    /// name inside it), else `connor-thread-<id>.md` in `cwd`.
    pub(in crate::tui::controller) fn export_path(
        cwd: &Path,
        file: Option<&str>,
        id: &str,
    ) -> PathBuf {
        let name = ThreadExport::file_name(id);
        match file {
            None => cwd.join(name),
            Some(file) => {
                let path = cwd.join(file);
                if path.is_dir() { path.join(name) } else { path }
            }
        }
    }

    /// `N` of `/copy [N]`: a whole number from 1.
    fn reply_number(arg: Option<&str>) -> Result<usize, String> {
        match arg.map(str::trim).filter(|a| !a.is_empty()) {
            None => Ok(1),
            Some(text) => text
                .parse::<usize>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or_else(|| {
                    format!("`/copy {text}`: N is a number from 1 (1 = the last reply)")
                }),
        }
    }

    /// The open thread as shown, or as last saved while a run holds it.
    fn saved_thread(&self) -> Result<(ThreadHeader, AgentThread), String> {
        let open = self.open.as_ref().ok_or("open a thread first")?;
        if let Some(thread) = open.run.thread() {
            return Ok((open.header.clone(), thread.clone()));
        }
        let (header, thread, _) = self
            .store
            .load(&open.header.id)
            .map_err(|err| err.to_string())?;
        Ok((header, thread))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use connor_backend::llm::{ModelSettings, Provider};
    use serde_json::json;

    use crate::tui::clipboard::tests::FakeClipboard;
    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::keys::Action;
    use crate::tui::transcript::Entry;
    use crate::tui::{ScriptedTurn, TuiCommand};

    fn repo() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-tui-share-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir.canonicalize().unwrap()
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
                worktree: false,
            },
            clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
            max_steps: 10,
            compact_at_tokens: 0,
        })
    }

    fn enter(c: &mut Controller, line: &str) {
        c.app.input.restore(line.to_string());
        c.dispatch(Action::Send);
    }

    async fn settle(c: &mut Controller) {
        while c.app.status.running {
            assert!(c.next().await, "bridge closed during a run");
        }
    }

    fn last_notice(c: &Controller) -> String {
        c.app
            .transcript
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                Entry::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copy_picks_the_nth_reply_and_reports_the_tool() {
        let root = repo();
        let mut c = controller(&root, &["first answer", "second answer"]);
        c.set_clipboard(Box::new(FakeClipboard {
            programs: vec!["xclip"],
            env: vec![("DISPLAY", ":0")],
            ..FakeClipboard::default()
        }));
        enter(&mut c, "one");
        settle(&mut c).await;
        enter(&mut c, "two");
        settle(&mut c).await;
        enter(&mut c, "/copy");
        assert_eq!(
            last_notice(&c),
            "copied the last reply (13 chars) with xclip and OSC 52"
        );
        enter(&mut c, "/copy 2");
        assert!(last_notice(&c).starts_with("copied reply 2 from the end (12 chars)"));
        enter(&mut c, "/copy 3");
        assert_eq!(
            c.app.flash.as_deref(),
            Some("there are only 2 finished replies")
        );
        c.app.input.take();
        enter(&mut c, "/copy x");
        assert!(
            c.app
                .flash
                .as_deref()
                .unwrap()
                .contains("N is a number from 1")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn export_writes_markdown_and_refuses_to_overwrite() {
        let root = repo();
        let mut c = controller(&root, &["the answer"]);
        enter(&mut c, "question");
        settle(&mut c).await;
        let id = c.app.status.thread_id.clone().unwrap();
        let file = root.join("out.md");
        enter(&mut c, &format!("/export {}", file.display()));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# g\n"), "{text}");
        assert!(text.contains("### Assistant\n\nthe answer\n"));
        enter(&mut c, &format!("/export {}", file.display()));
        assert!(c.app.flash.as_deref().unwrap().contains("add --force"));
        c.app.input.take();
        std::fs::write(&file, "old").unwrap();
        enter(&mut c, &format!("/export {} --force", file.display()));
        assert!(std::fs::read_to_string(&file).unwrap().starts_with("# g"));
        assert_eq!(
            Controller::export_path(&root, None, &id),
            root.join(format!("connor-thread-{id}.md"))
        );
        assert_eq!(
            Controller::export_path(&root, Some("a"), &id),
            root.join("a").join(format!("connor-thread-{id}.md"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
