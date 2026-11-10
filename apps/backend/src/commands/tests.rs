use std::collections::BTreeSet;

use super::*;

fn command(input: &str, surface: Surface) -> ParsedCommand {
    match CommandHelpers::parse(input, surface) {
        Ok(CommandLine::Command(cmd)) => cmd,
        other => panic!("`{input}` is not a command: {other:?}"),
    }
}

#[test]
fn names_and_aliases_are_unique_lowercase_words() {
    let mut seen = BTreeSet::new();
    for spec in CommandHelpers::catalog() {
        for word in std::iter::once(spec.name).chain(spec.aliases.iter().copied()) {
            assert!(seen.insert(word), "`/{word}` is defined twice");
            assert!(
                !word.is_empty()
                    && word
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "`/{word}` must be a lowercase word"
            );
        }
    }
}

#[test]
fn every_command_has_a_summary_a_surface_and_sane_args() {
    for spec in CommandHelpers::catalog() {
        assert!(
            !spec.summary.trim().is_empty(),
            "/{} has no summary",
            spec.name
        );
        assert!(
            spec.surfaces.tui || spec.surfaces.web,
            "/{} is on no surface",
            spec.name
        );
        let required: Vec<bool> = spec.args.iter().map(|a| a.required).collect();
        assert!(
            required.windows(2).all(|w| w[0] || !w[1]),
            "/{}: a required argument follows an optional one",
            spec.name
        );
        let texts = spec.args.iter().filter(|a| a.kind == ArgKind::Text).count();
        assert!(
            texts == 0 || (texts == 1 && spec.args.last().map(|a| a.kind) == Some(ArgKind::Text)),
            "/{}: only the last argument may be free text",
            spec.name
        );
    }
}

#[test]
fn every_group_file_is_registered_once_and_holds_only_its_group() {
    let registered: Vec<CommandGroup> = GROUPS.iter().map(|(group, _)| *group).collect();
    assert_eq!(registered, CommandGroup::ALL);
    for (group, commands) in GROUPS {
        for spec in *commands {
            assert_eq!(spec.group, *group, "/{} is in the wrong file", spec.name);
        }
    }
    let view = CommandHelpers::catalog_view(CustomCommandSet::default());
    assert_eq!(view.groups.len(), CommandGroup::ALL.len());
    assert_eq!(view.commands.len(), CommandHelpers::catalog().len());
}

#[test]
fn thread_group_has_the_core_commands() {
    for name in ["help", "new", "fork", "clear", "threads", "quit"] {
        let spec = CommandHelpers::find(name).unwrap();
        assert_eq!(spec.group, CommandGroup::Thread);
    }
    assert!(!CommandHelpers::find("quit").unwrap().surfaces.web);
    assert!(CommandHelpers::find("fork").unwrap().needs_thread);
    assert!(CommandHelpers::find("help").unwrap().read_only);
    assert!(!CommandHelpers::find("new").unwrap().read_only);
}

#[test]
fn plain_text_and_the_double_slash_escape_are_messages() {
    assert_eq!(
        CommandHelpers::parse("fix /help docs", Surface::Tui),
        Ok(CommandLine::Message("fix /help docs".into()))
    );
    assert_eq!(
        CommandHelpers::parse("//help is a path", Surface::Tui),
        Ok(CommandLine::Message("/help is a path".into()))
    );
    assert_eq!(
        CommandHelpers::parse("/", Surface::Tui),
        Err(CommandError::Empty)
    );
}

#[test]
fn parses_names_aliases_and_text_args() {
    let cmd = command("/new fix the parser's bug", Surface::Tui);
    assert_eq!(cmd.name(), "new");
    assert_eq!(cmd.args, ["fix the parser's bug"]);
    let cmd = command("  /NEW \"quoted goal\"  ", Surface::Web);
    assert_eq!(cmd.args, ["quoted goal"]);
    assert!(command("/new", Surface::Tui).args.is_empty());
    assert_eq!(command("/exit", Surface::Tui).name(), "quit");
    assert_eq!(command("/resume", Surface::Web).name(), "threads");
    assert_eq!(command("/help fork", Surface::Tui).arg(0), Some("fork"));
}

#[test]
fn quoted_tokens_and_argument_errors() {
    assert_eq!(
        CommandHelpers::token("\"a b\"c d"),
        Some(("a bc".to_string(), " d"))
    );
    assert_eq!(CommandHelpers::token("'open"), None);
    let err = CommandHelpers::parse("/help new fork", Surface::Tui).unwrap_err();
    assert!(
        matches!(err, CommandError::TooManyArgs { max: 1, .. }),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        "`/help` takes at most 1 argument(s); usage: /help [command]"
    );
    let err = CommandHelpers::parse("/help \"new", Surface::Tui).unwrap_err();
    assert_eq!(err, CommandError::OpenQuote { name: "help" });
    assert_eq!(
        CommandHelpers::parse("/fork now", Surface::Tui).unwrap_err(),
        CommandError::TooManyArgs {
            name: "fork",
            max: 0,
            usage: "/fork".into()
        }
    );
}

#[test]
fn unknown_commands_suggest_the_closest_name() {
    let err = CommandHelpers::parse("/hepl", Surface::Tui).unwrap_err();
    assert_eq!(
        err.to_string(),
        "unknown command `/hepl`; did you mean `/help`?"
    );
    assert_eq!(
        CommandHelpers::suggest("thr", Surface::Tui),
        Some("threads")
    );
    assert_eq!(CommandHelpers::suggest("exot", Surface::Tui), Some("quit"));
    assert_eq!(CommandHelpers::suggest("zzzzzz", Surface::Tui), None);
    let err = CommandHelpers::parse("/quit", Surface::Web).unwrap_err();
    assert_eq!(err.to_string(), "`/quit` is not available in the web UI");
}

#[test]
fn completion_ranks_name_prefix_then_alias_then_substring() {
    let names = |prefix: &str, surface| -> Vec<&str> {
        CommandHelpers::complete(prefix, surface)
            .into_iter()
            .map(|c| c.name)
            .collect()
    };
    let tui = CommandHelpers::catalog()
        .iter()
        .filter(|c| c.surfaces.tui)
        .count();
    assert_eq!(names("/", Surface::Tui).len(), tui);
    assert!(!names("", Surface::Web).contains(&"quit"));
    assert!(!names("", Surface::Tui).contains(&"claims"));
    assert!(names("", Surface::Web).contains(&"claims"));
    assert_eq!(names("/f", Surface::Tui).first(), Some(&"fork"));
    assert_eq!(names("ex", Surface::Tui).first(), Some(&"export"));
    assert_eq!(names("exi", Surface::Tui).first(), Some(&"quit"));
    assert_eq!(names("res", Surface::Tui).first(), Some(&"threads"));
    assert_eq!(names("EAD", Surface::Tui).first(), Some(&"threads"));
    assert!(names("zz", Surface::Tui).is_empty());
}

#[test]
fn usage_shows_required_and_optional_args() {
    const ARGS: &[ArgSpec] = &[
        ArgSpec::required("path", ArgKind::Path),
        ArgSpec::optional("note", ArgKind::Text),
    ];
    let spec = CommandSpec::new("x", CommandGroup::Thread, "s").args(ARGS);
    assert_eq!(spec.usage(), "/x <path> [note]");
}

#[test]
fn catalog_view_carries_the_custom_commands_next_to_the_built_ins() {
    let dir = crate::scope::TestRepo::new("catalog-custom");
    std::fs::create_dir_all(dir.join(".connor/commands")).unwrap();
    std::fs::write(
        dir.join(".connor/commands/ship.md"),
        "---\ndescription: Ship it\nargument-hint: <version>\n---\nRelease $1",
    )
    .unwrap();
    std::fs::write(dir.join(".connor/commands/init.md"), "shadow").unwrap();
    let view = CommandHelpers::catalog_view(CustomCommands::load(&dir, "."));
    assert!(view.commands.iter().any(|c| c.name == "init"));
    let names: Vec<&str> = view
        .custom
        .commands
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["ship"]);
    assert!(view.custom.warnings[0].contains("`/init` is a built-in command"));
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["custom"]["commands"][0]["argumentHint"], "<version>");
    assert_eq!(json["custom"]["commands"][0]["description"], "Ship it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn init_is_in_the_setup_group() {
    let spec = CommandHelpers::find("init").unwrap();
    assert_eq!(spec.group, CommandGroup::Setup);
    assert!(!spec.read_only);
    assert_eq!(spec.usage(), "/init [component]");
}
