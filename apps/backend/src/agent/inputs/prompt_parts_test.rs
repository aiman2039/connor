use super::*;
use crate::agent::{AgentRunner, AgentThread, ContextItem};
use crate::llm::Role;
use crate::scope::{META_FILE, PromptWrap, TestRepo};
use crate::spec::SPEC_FILE;

const NOTE: &str = "[Connor] The scope context pack changed";

/// A repo with components `.` and `a`, an AGENTS.md in `a`, and a file to pin.
fn repo(tag: &str) -> TestRepo {
    let dir = TestRepo::new(tag).canonical();
    for (folder, prose) in [(".", "ROOT_PROSE"), ("a", "A_PROSE")] {
        let path = dir.join(folder);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(META_FILE), r#"{ "title": "T" }"#).unwrap();
        spec(&dir, folder, prose);
    }
    std::fs::write(dir.join("a/AGENTS.md"), "A_RULE_TEXT").unwrap();
    std::fs::write(dir.join("a/notes.txt"), "PINNED_NOTES").unwrap();
    dir
}

fn spec(dir: &Path, folder: &str, prose: &str) {
    std::fs::write(
        dir.join(folder).join(SPEC_FILE),
        format!("{prose}\n\n```connor\ncomponent {folder}\n```\n"),
    )
    .unwrap();
}

fn system(dir: &Path, thread: &mut AgentThread) -> (String, Vec<ContextItem>) {
    let wrap = PromptWrap::collect(dir, &thread.scope);
    AgentRunner::build_system(dir, thread, &wrap)
}

fn notes(thread: &AgentThread) -> usize {
    thread
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| &m.content)
        .filter(|b| matches!(b, crate::llm::ContentBlock::Text { text } if text.starts_with(NOTE)))
        .count()
}

#[test]
fn toggles_and_pins_change_the_prompt_only_when_the_user_changes_them() {
    let dir = repo("prompt-parts-toggles");
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    let (first, items) = system(&dir, &mut thread);
    assert!(first.contains("A_RULE_TEXT") && first.contains("SCOPE CONTEXT PACK"));
    assert!(items.iter().all(|i| !i.off));
    assert_eq!(
        system(&dir, &mut thread).0,
        first,
        "stable without a change"
    );

    let off = ["a/AGENTS.md".to_string(), "pack: findings".to_string()];
    thread.prompt_parts = thread
        .prompt_parts
        .update(&dir, off.into_iter().collect(), &["a/notes.txt".into()])
        .unwrap();
    let (second, items) = system(&dir, &mut thread);
    assert_ne!(second, first);
    assert!(!second.contains("A_RULE_TEXT"), "{second}");
    assert!(second.contains("PINNED FILE `a/notes.txt`") && second.contains("PINNED_NOTES"));
    let item = |source: &str| items.iter().find(|i| i.source == source).unwrap();
    assert!(item("a/AGENTS.md").off && item("a/AGENTS.md").tokens > 0);
    assert!(item("pack: findings").off);
    assert!(item("pin: a/notes.txt").pin);
    let total = AgentRunner::sent_tokens(&items);
    assert!(total < items.iter().map(|i| i.tokens).sum::<u64>());

    // The pin is the text of pin time: an edit to the file keeps the prompt (cache).
    std::fs::write(dir.join("a/notes.txt"), "EDITED_NOTES").unwrap();
    assert_eq!(system(&dir, &mut thread).0, second);
    let again = thread
        .prompt_parts
        .update(
            &dir,
            thread.prompt_parts.off.clone(),
            &["a/notes.txt".into()],
        )
        .unwrap();
    assert_eq!(again, thread.prompt_parts);

    // Instructions and the goal cannot be turned off.
    thread.prompt_parts.off.insert("instructions".into());
    assert!(system(&dir, &mut thread).0.contains("ACTIVE SCOPE"));
}

#[test]
fn pins_refuse_secrets_and_large_files() {
    let dir = repo("prompt-parts-refuse");
    std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
    std::fs::write(dir.join("big.txt"), "x".repeat(MAX_PIN_BYTES as usize + 1)).unwrap();
    let parts = PromptParts::default();
    for path in [
        "../no-such-file",
        "/",
        "~",
        ".env",
        ".git/config",
        "big.txt",
        "nope.txt",
        "a",
    ] {
        let refused = parts.update(&dir, BTreeSet::new(), &[path.to_string()]);
        assert!(refused.is_err(), "{path} was pinned");
    }
    let many: Vec<String> = (0..=MAX_PINS)
        .map(|n| {
            std::fs::write(dir.join(format!("f{n}.txt")), "x").unwrap();
            format!("f{n}.txt")
        })
        .collect();
    assert!(parts.update(&dir, BTreeSet::new(), &many).is_err());
}

/// The user may pin a file outside the repo; a repo's own `prompt.files` may not name one.
#[test]
fn only_the_user_reaches_a_file_outside_the_repo() {
    let dir = repo("prompt-parts-outside");
    let other = repo("prompt-parts-other");
    std::fs::write(other.join("notes.md"), "OTHER").unwrap();
    std::fs::write(other.join(".env"), "SECRET=1").unwrap();
    std::fs::write(dir.join("in.md"), "IN").unwrap();
    let real = other.join("notes.md").canonicalize().unwrap();
    let real = real.to_string_lossy().to_string();
    let up = format!(
        "../{}/notes.md",
        other.file_name().unwrap().to_string_lossy()
    );
    let inside = dir.join("in.md").to_string_lossy().to_string();

    let parts = PromptParts::default();
    let pinned = parts
        .update(&dir, BTreeSet::new(), &[up, real.clone(), inside])
        .unwrap();
    let paths: Vec<&str> = pinned.pins.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(paths, [real.as_str(), "in.md"]);
    assert_eq!(pinned.pins[0].text, "OTHER");

    let link = other.join("plain.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(other.join(".env"), &link).unwrap();
    for secret in [other.join(".env"), other.join(".git/config"), link] {
        let secret = secret.to_string_lossy().to_string();
        let refused = parts.update(&dir, BTreeSet::new(), std::slice::from_ref(&secret));
        assert!(refused.is_err(), "{secret} was pinned");
    }
    let files = parts.lasting(&dir, &[real, "~/x".to_string(), "../x".to_string()]);
    assert!(files.iter().all(|f| f.text.is_err()), "{files:?}");
}

#[test]
fn a_spec_change_mid_thread_refreshes_the_pack_with_a_note() {
    let dir = repo("prompt-parts-spec-change");
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    let (first, _) = system(&dir, &mut thread);
    assert!(first.contains("A_PROSE"));
    assert!(thread.pack_digest.is_some());
    system(&dir, &mut thread);
    assert_eq!(notes(&thread), 0, "no change, no note");

    spec(&dir, "a", "CHANGED_PROSE");
    let (second, _) = system(&dir, &mut thread);
    assert!(second.contains("CHANGED_PROSE") && !second.contains("A_PROSE"));
    assert_eq!(notes(&thread), 1);
    assert_eq!(system(&dir, &mut thread).0, second);
    assert_eq!(notes(&thread), 1, "one note per change");

    // A reopened thread (no pack in memory) notes a change made while it was closed.
    thread.scope_pack = None;
    spec(&dir, ".", "ROOT_CHANGED");
    let (third, _) = system(&dir, &mut thread);
    assert!(third.contains("ROOT_CHANGED"));
    assert_eq!(notes(&thread), 2);
}

#[test]
fn the_message_prefix_and_suffix_can_be_turned_off_one_by_one() {
    let dir = repo("prompt-parts-message");
    std::fs::write(
        dir.join("a").join(META_FILE),
        r#"{ "title": "T", "prompt": { "userPrefix": "BE_BRIEF", "userSuffix": "RUN_TESTS" } }"#,
    )
    .unwrap();
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    let sent = |thread: &AgentThread| AgentRunner::preview(&dir, thread, "hi");
    let both = sent(&thread);
    assert_eq!(both.user_message, "BE_BRIEF\n\nhi\n\nRUN_TESTS");
    let sources: Vec<&str> = both
        .message
        .iter()
        .map(|(i, _)| i.source.as_str())
        .collect();
    assert_eq!(sources, [MESSAGE_PREFIX, MESSAGE_SUFFIX]);
    assert!(both.message.iter().all(|(i, _)| PromptParts::toggleable(i)));
    assert_eq!(both.items.len(), both.texts.len());

    thread.prompt_parts.off.insert(MESSAGE_PREFIX.to_string());
    let one = sent(&thread);
    assert_eq!(one.user_message, "hi\n\nRUN_TESTS");
    // The part that is off is still listed, with its text.
    assert!(one.message[0].0.off && one.message[0].1 == "BE_BRIEF");
    let wrap = thread
        .prompt_parts
        .message_wrap(PromptWrap::collect(&dir, "a"));
    assert!(wrap.user_prefix.is_empty() && wrap.user_suffix == "RUN_TESTS");
}

#[test]
fn texts_and_project_files_go_with_every_message_until_they_are_off_or_gone() {
    let dir = repo("prompt-parts-lasting");
    let meta =
        r#"{ "title": "T", "prompt": { "files": ["style.md", "../out.md", "a/notes.txt"] } }"#;
    std::fs::write(dir.join(META_FILE), meta).unwrap();
    std::fs::write(dir.join("style.md"), "STYLE_ONE").unwrap();
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    let parts = &mut thread.prompt_parts;
    parts.set_text(None, " BE_SHORT ").unwrap();
    parts.set_text(None, "SECOND").unwrap();
    assert!(parts.set_text(None, "BE_SHORT").is_err(), "not twice");
    assert!(parts.set_text(None, "  ").is_err());
    *parts = parts
        .update(&dir, BTreeSet::new(), &["a/notes.txt".into()])
        .unwrap();
    let (prompt, items) = system(&dir, &mut thread);
    for text in ["BE_SHORT", "SECOND", "PINNED_NOTES", "STYLE_ONE"] {
        assert_eq!(prompt.matches(text).count(), 1, "{text}: {prompt}");
    }
    let short = PromptParts::text_source("BE_SHORT");
    assert!(items.iter().any(|i| i.source == short && i.pin));

    // The list names a file that cannot be read, with the reason.
    let wrap = PromptWrap::collect(&dir, "a");
    let all = thread.prompt_parts.lasting(&dir, &wrap.files);
    let names: Vec<_> = all
        .iter()
        .map(|p| (p.name.as_str(), p.text.is_ok()))
        .collect();
    assert_eq!(
        names,
        [
            ("BE_SHORT", true),
            ("SECOND", true),
            ("a/notes.txt", true),
            ("style.md", true),
            ("../out.md", false)
        ]
    );

    // Off, changed, removed; a project file is read again.
    std::fs::write(dir.join("style.md"), "STYLE_TWO").unwrap();
    let parts = &mut thread.prompt_parts;
    parts.off.insert(short.clone());
    parts.off.insert("pin: a/notes.txt".into());
    let second = PromptParts::text_source("SECOND");
    parts.set_text(Some(&second), "THIRD").unwrap();
    let (prompt, _) = system(&dir, &mut thread);
    assert!(prompt.contains("THIRD") && prompt.contains("STYLE_TWO"));
    for text in ["BE_SHORT", "SECOND", "PINNED_NOTES", "STYLE_ONE"] {
        assert!(!prompt.contains(text), "{text}: {prompt}");
    }
    let parts = &mut thread.prompt_parts;
    parts.set_text(Some(&short), "").unwrap();
    assert_eq!(parts.texts, ["THIRD"]);
    assert!(!parts.off.contains(&short));
    assert!(parts.set_text(Some(&short), "x").is_err());
}

#[test]
fn a_worktree_thread_gets_the_main_memory_once_until_it_is_off() {
    let main = repo("prompt-parts-memory");
    let tree = main.join(".connor-state/worktrees/t1");
    std::fs::create_dir_all(tree.join("a")).unwrap();
    std::fs::write(tree.join(MEMORY_FILE), "- OLD_LINE\n").unwrap();
    MemoryHelpers::add(&main, "NEW_LINE").unwrap();
    let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
    let (text, _) = system(&tree, &mut thread);
    assert_eq!(text.matches("NEW_LINE").count(), 1, "{text}");
    assert!(!text.contains("OLD_LINE"), "{text}");

    // `prompt.files` that names it reads the same file.
    let named = PromptParts::default().lasting(&tree, &[MEMORY_FILE.to_string()]);
    assert_eq!(named.len(), 1, "{named:?}");
    assert!(named[0].text.as_ref().unwrap().contains("NEW_LINE"));

    let source = PromptParts::file_source(MEMORY_FILE);
    thread.prompt_parts.off.insert(source);
    let (text, _) = system(&tree, &mut thread);
    assert!(!text.contains("NEW_LINE"), "{text}");
}

#[test]
fn a_refused_memory_file_gives_a_notice_unless_it_is_off() {
    let dir = repo("prompt-parts-memory-refused");
    let mut parts = PromptParts::default();
    assert_eq!(parts.memory_refused(&dir), None, "no file");
    std::fs::write(dir.join(MEMORY_FILE), b"\xe9").unwrap();
    let why = parts.memory_refused(&dir).unwrap();
    assert!(why.contains(MEMORY_FILE), "{why}");
    assert!(parts.lasting(&dir, &[])[0].text.is_err());
    parts.off.insert(PromptParts::file_source(MEMORY_FILE));
    assert_eq!(parts.memory_refused(&dir), None);
}
