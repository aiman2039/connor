//! What the user gives to every message, for a thread on an agent CLI. Its agent has its own
//! system prompt and keeps the conversation, so the texts and files go with the first
//! message, and after that only what changed (`CliThreadRecord::lasting` says what the
//! session has). The text before and after a message (`userPrefix`, `userSuffix` of the
//! user's context files) goes around each one.

use std::collections::BTreeMap;
use std::path::Path;

use crate::agent::{AgentThread, KeptContext, PromptParts};
use crate::scope::PromptWrap;

const FIRST: &str = "[context] Context for this conversation (the user's lasting context and Connor's scope context pack). Keep to it.";
const MORE: &str =
    "[context] Context for this conversation changed. This is new, or replaces what you have:";
const GONE: &str = "[context] This is no longer part of the context. Do not use it any more:";

/// So much of a text says which one it was.
const MARK_CHARS: usize = 200;

/// The lasting context of one turn: the user's texts and files, and the sections of the
/// scope context pack (#724, #960). A section the user turned off in `/context` is left out.
pub(super) struct LastingNote {
    wrap: PromptWrap,
    /// Source, mark and text of each part that is on. The mark is what the session's record
    /// keeps: how a text of the user starts, or a digest of a file or pack section.
    parts: Vec<(String, String, String)>,
}

impl LastingNote {
    pub fn of(thread_root: &Path, thread: &AgentThread) -> Self {
        let wrap = KeptContext::wrap(thread_root);
        let all = thread.prompt_parts.lasting(thread_root);
        let parts = all.into_iter().filter(|part| !part.off);
        let parts = parts.filter_map(|part| {
            let file = part.is_file();
            let text = part.text.ok()?;
            let mark = if file {
                PromptParts::digest(&text)
            } else {
                part.name.chars().take(MARK_CHARS).collect()
            };
            Some((part.source, mark, text))
        });
        let mut parts: Vec<(String, String, String)> = parts.collect();
        // The scope context pack, as the API prompt sends it: a session gets it once, and
        // again only when the scope's spec files or the code index change.
        let mut thread = thread.clone();
        crate::agent::AgentRunner::refresh_pack(thread_root, &mut thread);
        if let Some(pack) = &thread.scope_pack {
            for (source, text) in pack.parts() {
                if thread.prompt_parts.off.contains(&source) {
                    continue;
                }
                let mark = PromptParts::digest(&text);
                parts.push((source, mark, text));
            }
        }
        Self {
            parts,
            wrap: thread.prompt_parts.message_wrap(wrap),
        }
    }

    /// The text around the user's messages.
    pub fn wrap(&self) -> &PromptWrap {
        &self.wrap
    }

    /// The mark of each part by its source, for the session's record.
    pub fn sent(&self) -> BTreeMap<String, String> {
        let parts = self.parts.iter();
        parts
            .map(|(source, mark, _)| (source.clone(), mark.clone()))
            .collect()
    }

    /// What a session that has `before` does not know yet; `None` when it has everything.
    pub fn news(&self, before: &BTreeMap<String, String>) -> Option<String> {
        let now = self.sent();
        let new: Vec<&str> = self
            .parts
            .iter()
            .filter(|(source, ..)| before.get(source) != now.get(source))
            .map(|(.., text)| text.as_str())
            .collect();
        // A file that now holds for other threads too has another source, not another path.
        let path = |source: &str| {
            let (kind, path) = source.split_once(": ")?;
            matches!(kind, "file" | "pin").then(|| path.to_string())
        };
        let files: Vec<String> = now.keys().filter_map(|source| path(source)).collect();
        let still = |source: &str| path(source).is_some_and(|path| files.contains(&path));
        let gone: Vec<String> = before
            .iter()
            .filter(|(source, _)| !now.contains_key(*source) && !still(source))
            .map(|(source, mark)| match source.split_once(": ") {
                Some(("text", _)) => format!("- the text that starts with: {mark}"),
                Some(("file" | "pin", path)) => format!("- the file `{path}`"),
                Some(("pack", name)) => format!("- the context pack section `{name}`"),
                _ => format!("- {source}"),
            })
            .collect();
        let mut out = Vec::new();
        if !gone.is_empty() {
            out.push(format!("{GONE}\n{}", gone.join("\n")));
        }
        if !new.is_empty() {
            let head = if before.is_empty() { FIRST } else { MORE };
            out.push(format!("{head}\n\n{}", new.join("\n\n")));
        }
        (!out.is_empty()).then(|| out.join("\n\n"))
    }

    /// `/compact …`: a command of the agent CLI, which knows it only at the start of a
    /// message. A path (`/usr/lib is …`) is none.
    pub fn is_command(text: &str) -> bool {
        let word = text.split_whitespace().next().unwrap_or_default();
        word.strip_prefix('/').is_some_and(|name| {
            let known = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':');
            !name.is_empty() && name.chars().all(known)
        })
    }

    /// The user's `text` with the text around it; a command of the agent CLI stays as it is.
    pub fn around(wrap: &PromptWrap, text: &str) -> String {
        if Self::is_command(text) {
            text.to_string()
        } else {
            wrap.wrap_user(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::KeptFor;
    use crate::scope::{META_FILE, TestRepo};

    fn repo() -> TestRepo {
        let root = TestRepo::new("cli-lasting").canonical();
        KeptContext::change(&root, KeptFor::Project, |all| {
            all.user_prefix = "PRE".into();
            all.user_suffix = "POST".into();
            all.files = vec!["style.md".into(), "gone.md".into()];
            Ok(())
        })
        .unwrap();
        std::fs::write(root.join("style.md"), "STYLE_ONE\n").unwrap();
        std::fs::write(root.join("api.md"), "API_TEXT\n").unwrap();
        root
    }

    #[test]
    fn a_session_gets_the_lasting_context_once_and_then_only_what_changed() {
        let root = repo();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread
            .prompt_parts
            .set_text(None, "Answer in short sentences")
            .unwrap();
        let pins = ["api.md".to_string()];
        thread.prompt_parts = thread
            .prompt_parts
            .update(&root, std::collections::BTreeSet::default(), &pins)
            .unwrap();
        let first = LastingNote::of(&root, &thread);
        let news = first.news(&BTreeMap::new()).unwrap();
        assert!(news.starts_with(FIRST), "{news}");
        for text in ["Answer in short", "API_TEXT", "STYLE_ONE"] {
            assert!(news.contains(text), "{text}: {news}");
        }
        assert!(!news.contains("gone.md"), "a missing file is left out");
        let had = first.sent();
        assert_eq!(first.news(&had), None, "nothing twice");

        // Only the file that changed goes again.
        std::fs::write(root.join("style.md"), "STYLE_TWO\n").unwrap();
        let next = LastingNote::of(&root, &thread);
        let news = next.news(&had).unwrap();
        assert!(news.starts_with(MORE) && news.contains("STYLE_TWO"));
        assert!(!news.contains("API_TEXT"), "{news}");

        // A file that now holds for every thread is not gone.
        let had = next.sent();
        thread.prompt_parts.pins.clear();
        KeptContext::change(&root, KeptFor::Project, |all| {
            all.add_file(&root, KeptFor::Project, "api.md").map(|_| ())
        })
        .unwrap();
        let next = LastingNote::of(&root, &thread);
        let news = next.news(&had).unwrap();
        assert!(!news.contains(GONE) && news.contains("API_TEXT"), "{news}");

        // Off or removed: the agent is told.
        let had = next.sent();
        thread.prompt_parts.off.insert("file: style.md".into());
        KeptContext::change(&root, KeptFor::Project, |all| {
            all.files.clear();
            Ok(())
        })
        .unwrap();
        let news = LastingNote::of(&root, &thread).news(&had).unwrap();
        assert_eq!(
            news,
            format!("{GONE}\n- the file `api.md`\n- the file `style.md`")
        );
    }

    #[test]
    fn a_cli_session_gets_the_scope_context_pack_once_and_again_when_it_changes() {
        let root = repo();
        std::fs::write(
            root.join(META_FILE),
            r#"{ "title": "Root", "oneLiner": "The repo." }"#,
        )
        .unwrap();
        std::fs::write(
            root.join(".connor.md"),
            "PACK_NOTES\n\n```connor\ncomponent .\npurpose \"The repo.\"\n```\n",
        )
        .unwrap();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let first = LastingNote::of(&root, &thread);
        let news = first.news(&BTreeMap::new()).unwrap();
        assert!(news.starts_with(FIRST), "{news}");
        assert!(news.contains("PACK_NOTES"), "{news}");
        assert!(news.contains("\"title\": \"Root\""), "meta too: {news}");
        let had = first.sent();
        assert_eq!(first.news(&had), None, "nothing twice");

        // A section the user turned off is left out, and turning it off says so.
        thread.prompt_parts.off.insert("pack: spec".into());
        let next = LastingNote::of(&root, &thread).news(&had).unwrap();
        assert!(
            next.starts_with(GONE) && next.contains("context pack section `spec`"),
            "{next}"
        );
        thread.prompt_parts.off.clear();

        // A changed spec sends the new section, and only what changed.
        let had = LastingNote::of(&root, &thread).sent();
        std::fs::write(
            root.join(".connor.md"),
            "CHANGED_PACK_NOTES\n\n```connor\ncomponent .\npurpose \"The repo.\"\n```\n",
        )
        .unwrap();
        let news = LastingNote::of(&root, &thread).news(&had).unwrap();
        assert!(
            news.starts_with(MORE) && news.contains("CHANGED_PACK_NOTES"),
            "{news}"
        );
    }

    #[test]
    fn the_text_around_a_message_leaves_the_agents_commands_alone() {
        let root = repo();
        let thread = AgentThread::new("t".into(), ".".into(), String::new());
        let note = LastingNote::of(&root, &thread);
        let around = |text| LastingNote::around(note.wrap(), text);
        assert_eq!(around("hi"), "PRE\n\nhi\n\nPOST");
        assert_eq!(around("/compact now"), "/compact now");
        assert_eq!(
            around("/usr/lib is gone"),
            "PRE\n\n/usr/lib is gone\n\nPOST"
        );
    }
}
