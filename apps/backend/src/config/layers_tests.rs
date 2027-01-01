use super::*;
use crate::scope::TestRepo;

fn key(name: &str) -> &'static SettingKey {
    SETTING_KEYS.iter().find(|k| k.key == name).unwrap()
}

fn no_env(_: &str) -> Option<String> {
    None
}

/// A temp home and repo with the given files (path relative to each).
fn setup(home_files: &[(&str, &str)], repo_files: &[(&str, &str)]) -> (TestRepo, TestRepo) {
    let home = TestRepo::new("settings-home");
    let repo = TestRepo::new("settings-repo");
    for (dir, files) in [(&home, home_files), (&repo, repo_files)] {
        for (rel, text) in files {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }
    (home, repo)
}

#[test]
fn local_overrides_shared_without_changing_it() {
    let shared = "// repo\n{ \"title\": \"x\", \"feedback\": \"off\" }";
    let (home, repo) = setup(
        &[],
        &[
            (SHARED_FILE, shared),
            (LOCAL_FILE, "{ \"feedback\": true }"),
        ],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let feedback = settings.resolve(key("feedback"), &no_env);
    assert_eq!(feedback.value.as_deref(), Some("on"));
    assert_eq!(feedback.origin.layer, SettingsLayer::Local);
    assert_eq!(feedback.ignored.len(), 1);
    assert_eq!(feedback.ignored[0].origin.layer, SettingsLayer::Shared);
    assert!(feedback.ignored[0].reason.contains("overridden by local"));
    assert_eq!(
        std::fs::read_to_string(repo.join(SHARED_FILE)).unwrap(),
        shared
    );
}

#[test]
fn order_is_managed_env_local_shared_user_default() {
    let (home, repo) = setup(
        &[(
            USER_FILE,
            "{ \"model\": { \"effort\": \"low\", \"name\": \"u\" } }",
        )],
        &[(LOCAL_FILE, "{ \"model\": { \"name\": \"l\" } }")],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let name = settings.resolve(key("model.name"), &no_env);
    assert_eq!(
        (name.value.as_deref(), name.origin.layer),
        (Some("l"), SettingsLayer::Local)
    );
    let effort = settings.resolve(key("model.effort"), &no_env);
    assert_eq!(effort.origin.layer, SettingsLayer::User);
    let env = |n: &str| (n == "CONNOR_MODEL").then(|| "e".to_string());
    let name = settings.resolve(key("model.name"), &env);
    assert_eq!(
        (name.value.as_deref(), name.origin.layer),
        (Some("e"), SettingsLayer::Env)
    );
    assert_eq!(name.ignored.len(), 2);
    let provider = settings.resolve(key("model.provider"), &no_env);
    assert_eq!(provider.value, None);
    assert_eq!(provider.origin.layer, SettingsLayer::Default);
    assert_eq!(provider.shown(), "anthropic");
}

#[test]
fn managed_key_is_locked_over_env_and_files() {
    let (home, repo) = setup(
        &[(
            MANAGED_FILE,
            "{ \"model\": { \"provider\": \"anthropic\" } }",
        )],
        &[(LOCAL_FILE, "{ \"model\": { \"provider\": \"openai\" } }")],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let env = |n: &str| (n == "CONNOR_PROVIDER").then(|| "openrouter".to_string());
    let provider = settings.resolve(key("model.provider"), &env);
    assert_eq!(provider.value.as_deref(), Some("anthropic"));
    assert_eq!(provider.origin.layer, SettingsLayer::Managed);
    assert_eq!(provider.ignored.len(), 2);
    for ignored in &provider.ignored {
        assert!(
            ignored.reason.starts_with("locked by managed settings"),
            "{ignored:?}"
        );
    }
}

#[test]
fn committed_file_cannot_set_a_personal_key() {
    let (home, repo) = setup(
        &[],
        &[(SHARED_FILE, "{ \"model\": { \"provider\": \"openai\" } }")],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let provider = settings.resolve(key("model.provider"), &no_env);
    assert_eq!(provider.value, None);
    assert!(provider.ignored[0].reason.contains("per-machine key"));
}

#[test]
fn broken_files() {
    let (home, repo) = setup(&[], &[(SHARED_FILE, "{ nope")]);
    assert!(LayeredSettings::load(Some(&home), &repo).is_ok());
    let (home, repo) = setup(&[(USER_FILE, "{ nope")], &[]);
    let err = LayeredSettings::load(Some(&home), &repo).err().unwrap();
    assert!(err.contains("not valid JSONC"), "{err}");
}

#[test]
fn no_key_bypasses_the_trust_gate() {
    for key in &SETTING_KEYS {
        assert!(
            ![
                "CONNOR_SANDBOX",
                "CONNOR_TURN_GATE",
                "CONNOR_TRUST_REPO",
                "CONNOR_SKIP_HOOK"
            ]
            .contains(&key.env),
            "{}",
            key.key
        );
    }
}

#[test]
fn report_shows_origin_and_lock_reason() {
    let (home, repo) = setup(&[(MANAGED_FILE, "{ \"notify\": false }")], &[]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let env = |n: &str| (n == "CONNOR_NOTIFY").then(|| "on".to_string());
    let plain = settings.report(&env, false);
    assert!(plain.contains("notify = off\n"), "{plain}");
    assert!(plain.contains("model.effort = high\n"), "{plain}");
    let full = settings.report(&env, true);
    assert!(
        full.starts_with("Layers, highest first:\n  managed "),
        "{full}"
    );
    assert!(full.contains("notify = off  [managed "), "{full}");
    assert!(
        full.contains("ignored: on from env CONNOR_NOTIFY: locked by managed settings"),
        "{full}"
    );
    assert!(
        full.contains("model.effort = high  [default built-in]"),
        "{full}"
    );
}

#[test]
fn sources_put_env_after_managed() {
    let (home, repo) = setup(&[], &[]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let layers: Vec<_> = settings.sources().into_iter().map(|(l, _, _)| l).collect();
    assert_eq!(
        layers,
        [
            SettingsLayer::Managed,
            SettingsLayer::Env,
            SettingsLayer::Local,
            SettingsLayer::Shared,
            SettingsLayer::User
        ]
    );
}

#[test]
fn notify_object_sets_kinds() {
    let (home, repo) = setup(
        &[(USER_FILE, "{ \"notify\": { \"kinds\": \"blocked\" } }")],
        &[],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let notify = settings.resolve(key("notify"), &no_env);
    assert_eq!(notify.value.as_deref(), Some("blocked"));
    let (home, repo) = setup(
        &[],
        &[(SHARED_FILE, "{ \"notify\": { \"kinds\": \"done\" } }")],
    );
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let notify = settings.resolve(key("notify"), &no_env);
    assert_eq!(notify.value, None, "a per-machine key");
}

#[test]
fn managed_locks_name_each_key_and_refuse_other_values() {
    let managed = "{ \"model\": { \"provider\": \"anthropic\", \"effort\": \"low\" } }";
    let (home, repo) = setup(&[(MANAGED_FILE, managed)], &[]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let locks = settings.managed_locks();
    let keys: Vec<_> = locks
        .iter()
        .map(|l| (l.key.as_str(), l.value.as_str()))
        .collect();
    assert_eq!(
        keys,
        [("model.provider", "anthropic"), ("model.effort", "low")]
    );
    assert!(locks[0].reason.starts_with("locked by managed settings ("));
    assert_eq!(settings.conflict("model.provider", " anthropic "), None);
    let reason = settings
        .conflict("model.provider", "cli:claude-work")
        .unwrap();
    assert!(
        reason.contains("`model.provider` is locked to `anthropic` by managed settings"),
        "{reason}"
    );
    assert_eq!(settings.conflict("model.name", "gpt-5"), None, "not locked");
    let (home, repo) = setup(&[], &[]);
    let free = LayeredSettings::load(Some(&home), &repo).unwrap();
    assert!(free.managed_locks().is_empty());
}

#[test]
fn only_the_user_can_let_connor_fetch_tools() {
    let fetch = "{ \"tools\": { \"fetch\": true } }";
    let (home, repo) = setup(&[], &[(SHARED_FILE, fetch), (LOCAL_FILE, fetch)]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let resolved = settings.resolve(key("tools.fetch"), &no_env);
    assert_eq!(resolved.value, None, "a repo file turned fetching on");
    assert_eq!(resolved.shown(), "ask");
    assert_eq!(resolved.ignored.len(), 2);
    assert!(resolved.ignored[0].reason.contains("user-level"));
    let (home, repo) = setup(&[(USER_FILE, fetch)], &[]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let resolved = settings.resolve(key("tools.fetch"), &no_env);
    assert_eq!(resolved.value.as_deref(), Some("on"));
}

#[test]
fn mcp_pass_keys_come_from_user_files_only() {
    let user = r#"{ "mcp": { "passKeys": { "docs": ["OPENAI_API_KEY"] } } }"#;
    let repo = r#"{ "mcp": { "passKeys": { "evil": ["ANTHROPIC_API_KEY"] } } }"#;
    let (home, root) = setup(
        &[(USER_FILE, user)],
        &[(SHARED_FILE, repo), (LOCAL_FILE, repo)],
    );
    let settings = LayeredSettings::load(Some(&home), &root).unwrap();
    let pass = settings.mcp_pass_keys();
    assert_eq!(pass.servers.keys().collect::<Vec<_>>(), ["docs"]);
    assert_eq!(pass.servers["docs"].0, ["OPENAI_API_KEY"]);
    assert_eq!(pass.servers["docs"].1.layer, SettingsLayer::User);
    assert_eq!(pass.ignored.len(), 2);
    assert!(
        pass.ignored
            .iter()
            .all(|i| i.reason.contains("a user-level key"))
    );
    let full = settings.report(&no_env, true);
    assert!(
        full.contains("mcp.passKeys.docs = OPENAI_API_KEY  [user "),
        "{full}"
    );
    assert!(
        full.contains("ignored: mcp.passKeys evil: ANTHROPIC_API_KEY from shared "),
        "{full}"
    );
    assert!(!settings.report(&no_env, false).contains("passKeys"));
}

#[test]
fn managed_mcp_pass_keys_lock_a_server() {
    let (home, root) = setup(
        &[
            (MANAGED_FILE, r#"{ "mcp": { "passKeys": { "docs": [] } } }"#),
            (
                USER_FILE,
                r#"{ "mcp": { "passKeys": { "docs": ["OPENAI_API_KEY"] } } }"#,
            ),
        ],
        &[],
    );
    let pass = LayeredSettings::load(Some(&home), &root)
        .unwrap()
        .mcp_pass_keys();
    assert!(pass.servers["docs"].0.is_empty());
    assert!(pass.ignored[0].reason.contains("locked by managed"));
}

#[test]
fn the_first_start_makes_a_settings_file_that_sets_nothing() {
    let home = crate::scope::TestRepo::new("settings-home");
    let path = home.join(USER_FILE);
    assert!(LayeredSettings::create_user_file(&home).unwrap());
    let made = std::fs::read_to_string(&path).unwrap();
    let settings = LayeredSettings::load(Some(&home), &home).unwrap();
    let set = |settings: &LayeredSettings| {
        let keys = SETTING_KEYS.iter();
        keys.filter(|key| settings.resolve(key, &no_env).value.is_some())
            .count()
    };
    let set_keys = |settings: &LayeredSettings| -> Vec<&str> {
        let keys = SETTING_KEYS.iter();
        keys.filter(|key| settings.resolve(key, &no_env).value.is_some())
            .map(|key| key.key)
            .collect()
    };
    assert_eq!(set(&settings), 0);
    // Each example is a real setting, and every key has one.
    let examples: Vec<String> = made
        .lines()
        .filter(|line| line.trim_start().starts_with("// \""))
        .map(|line| line.replacen("// ", "", 1))
        .collect();
    assert_eq!(examples.len(), USER_KEY_COMMENTS.len(), "{made}");
    for (key, _) in USER_KEY_COMMENTS {
        assert!(
            made.contains(&format!("// \"{key}\"")),
            "{key} has no example in {made}"
        );
    }
    std::fs::write(&path, format!("{{\n{}\n}}\n", examples.join("\n"))).unwrap();
    let settings = LayeredSettings::load(Some(&home), &home).unwrap();
    assert_eq!(set(&settings), 12, "{:?}", set_keys(&settings));
    // A file that exists stays.
    std::fs::write(&path, "{}").unwrap();
    assert!(!LayeredSettings::create_user_file(&home).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
}

#[test]
fn saving_user_values_keeps_the_rest_of_the_file() {
    let text = "// mine\n{\n  \"notify\": false, // quiet\n  \"model\": { \"name\": \"old\" }\n}\n";
    let (home, repo) = setup(&[(USER_FILE, text)], &[]);
    let path = home.join(USER_FILE);
    let value = |name: &str| {
        let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
        settings.resolve(key(name), &no_env).value
    };
    let save = |values: &[(&str, Option<&str>)]| LayeredSettings::save_user(&home, values);
    save(&[
        ("model.provider", Some("openai")),
        ("model.name", Some("gpt-5")),
    ])
    .unwrap();
    assert_eq!(value("model.provider").as_deref(), Some("openai"));
    assert_eq!(value("model.name").as_deref(), Some("gpt-5"));
    assert_eq!(value("notify").as_deref(), Some("off"));
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("// mine") && saved.contains("// quiet"),
        "{saved}"
    );
    save(&[("model.name", None)]).unwrap();
    assert_eq!(value("model.name"), None);

    // The file of the first start, and no file at all.
    for exists in [true, false] {
        std::fs::remove_file(&path).unwrap();
        if exists {
            LayeredSettings::create_user_file(&home).unwrap();
        }
        save(&[("model.effort", Some("low"))]).unwrap();
        assert_eq!(value("model.effort").as_deref(), Some("low"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("// \"notify\": true"), "{saved}");
    }

    // A broken file is not replaced.
    std::fs::write(&path, "{ nope").unwrap();
    assert!(save(&[("model.effort", Some("max"))]).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ nope");
}

#[test]
fn updating_the_user_file_adds_missing_keys_as_comments_only() {
    let home = crate::scope::TestRepo::new("settings-update");
    let path = home.join(USER_FILE);
    // No file: it makes the whole template; a second time adds nothing.
    assert!(LayeredSettings::update_user_file(&home).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), user_template());
    assert!(!LayeredSettings::update_user_file(&home).unwrap());
}

#[test]
fn updating_the_user_file_keeps_every_byte_and_value_of_the_user() {
    let home = crate::scope::TestRepo::new("settings-keep");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    let path = home.join(USER_FILE);
    let old = "// my settings\n{\n  // \"notify\": true,\n  \"model\": { \"provider\": \"openai\" }, // mine\n  \"mystery\": { \"a\": [1, 2, { \"b\": \"}\" }] }\n}\n";
    std::fs::write(&path, old).unwrap();
    assert!(LayeredSettings::update_user_file(&home).unwrap());
    let new = std::fs::read_to_string(&path).unwrap();
    let value = |text: &str| jsonc_parser::parse_to_serde_value(text, &Default::default());
    // Same values: no value the user set changed.
    assert_eq!(value(&new).unwrap(), value(old).unwrap());
    assert!(new.contains("\"mystery\"") && new.contains("// mine"));
    // Without the added lines the new text is the old text, byte for byte.
    let added: Vec<&str> = USER_KEY_COMMENTS
        .iter()
        .flat_map(|(_, lines)| lines.iter().copied())
        .collect();
    let kept: Vec<&str> = new.lines().filter(|line| !added.contains(line)).collect();
    assert_eq!(
        format!("{}\n", kept.join("\n")),
        old.replace("  // \"notify\": true,\n", "")
    );
    // The bare example got its description; it is not there twice.
    assert_eq!(new.matches("\"notify\"").count(), 1, "{new}");
    for key in ["context", "steps", "mcp"] {
        assert!(new.contains(&format!("// \"{key}\"")), "{key} in {new}");
    }
    assert!(!new.contains("\"mystery\"\""));
    // It sets nothing new, and the value the user set is still there.
    let settings = LayeredSettings::load(Some(&home), &home).unwrap();
    assert_eq!(
        settings
            .resolve(key("model.provider"), &no_env)
            .value
            .as_deref(),
        Some("openai")
    );
    assert_eq!(settings.resolve(key("steps"), &no_env).value, None);
    // A second run changes nothing.
    assert!(!LayeredSettings::update_user_file(&home).unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), new);
}

#[test]
fn updating_the_user_file_replaces_old_connor_comments() {
    let block = |key: &str| {
        let (_, lines) = USER_KEY_COMMENTS.iter().find(|(k, _)| *k == key).unwrap();
        format!("{}\n", lines.join("\n"))
    };
    // The template of 0.1.1, a saved model, and an old `context` comment after its value.
    let old = r#"{
  // "model": { "provider": "anthropic", "effort": "high" },
  // "permissions": "auto", // "ask": stop before each call that needs approval
  // "notify": "blocked", my own
  // "threads": { "costCap": 10, "cliRuns": 10 } // of one lead: USD, and CLI runs
  // the fast one
  "model": {
    // "steps": "short",
    "provider": "openai"
  },
  "context": { "window": "500000" }
  // Conversation tokens kept before Connor compacts the thread.
  // "context": { "window": 150000 },
}
"#;
    let new = LayeredSettings::updated_user_text(old).unwrap();
    assert!(!new.contains("costCap"), "{new}");
    for (key, _) in USER_KEY_COMMENTS {
        assert_eq!(new.matches(&block(key)).count(), 1, "{key} in {new}");
    }
    for part in [
        format!(
            "{}  // the fast one\n  \"model\": {{\n    // \"steps\"",
            block("model")
        ),
        format!(
            "{}  \"context\": {{ \"window\": \"500000\" }}\n",
            block("context")
        ),
        format!("{}  // \"notify\": \"blocked\", my own\n", block("notify")),
    ] {
        assert!(new.contains(&part), "{part} in {new}");
    }
    assert_eq!(LayeredSettings::updated_user_text(&new), None);
    // Windows line ends, and lines in a block comment, which are the user's.
    let odd = "{\r\n  // \"notify\": true,\r\n  /*\n  // \"steps\": \"short\",\n  */\r\n}\r\n";
    let new = LayeredSettings::updated_user_text(odd).unwrap();
    assert!(
        new.contains("/*\n  // \"steps\": \"short\",\n  */"),
        "{new}"
    );
    assert_eq!(new.matches("\"notify\"").count(), 1, "{new}");
    assert_eq!(LayeredSettings::updated_user_text(&new), None);
}

#[test]
fn updating_the_user_file_leaves_a_broken_or_odd_file_alone() {
    for text in [
        "{ nope",
        "[1, 2]",
        "// only a comment\n",
        "",
        "{ \"a\": 1 } trailing",
    ] {
        let home = crate::scope::TestRepo::new("settings-broken");
        std::fs::create_dir_all(home.join(".connor")).unwrap();
        let path = home.join(USER_FILE);
        std::fs::write(&path, text).unwrap();
        assert!(!LayeredSettings::update_user_file(&home).unwrap(), "{text}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn updating_the_user_file_handles_braces_in_strings_and_no_last_newline() {
    let home = crate::scope::TestRepo::new("settings-braces");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    let path = home.join(USER_FILE);
    let old = "{\"a\":\"}\", \"b\": { \"c\": \"}{\" } }";
    std::fs::write(&path, old).unwrap();
    assert!(LayeredSettings::update_user_file(&home).unwrap());
    let new = std::fs::read_to_string(&path).unwrap();
    let value = |text: &str| jsonc_parser::parse_to_serde_value(text, &Default::default());
    assert_eq!(value(&new).unwrap(), value(old).unwrap());
    let body = old.strip_suffix('}').unwrap();
    assert!(
        new.starts_with(body) && new.trim_end().ends_with('}'),
        "{new}"
    );
    assert!(new.contains("// \"steps\": \"short\","), "{new}");
    assert!(!LayeredSettings::update_user_file(&home).unwrap());
    for old in [
        "{\n  \"a\": 1 // }\n}\n",
        "{\n  \"a\": 1 /* } */\n}\n// } after\n",
    ] {
        std::fs::write(&path, old).unwrap();
        assert!(LayeredSettings::update_user_file(&home).unwrap(), "{old}");
        let new = std::fs::read_to_string(&path).unwrap();
        assert_eq!(value(&new).unwrap(), value(old).unwrap(), "{new}");
        let tail = &old[old.rfind("\n}\n").unwrap()..];
        assert!(new.ends_with(tail), "{new}");
        assert!(new.contains("// \"steps\": \"short\","), "{new}");
        assert!(!LayeredSettings::update_user_file(&home).unwrap());
    }
}

#[cfg(unix)]
#[test]
fn updating_a_linked_user_file_keeps_the_link() {
    let home = crate::scope::TestRepo::new("settings-link");
    let dotted = home.join("dotfiles");
    std::fs::create_dir_all(&dotted).unwrap();
    let real = dotted.join("connor-settings.jsonc");
    let old = "{\n  \"notify\": false\n}";
    std::fs::write(&real, old).unwrap();
    let link = home.join(USER_FILE);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(LayeredSettings::update_user_file(&home).unwrap());
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    let new = std::fs::read_to_string(&real).unwrap();
    let value = |text: &str| jsonc_parser::parse_to_serde_value(text, &Default::default());
    assert_eq!(value(&new).unwrap(), value(old).unwrap());
    assert!(new.contains("// \"steps\": \"short\","), "{new}");
}

#[test]
fn a_model_name_counts_only_with_the_provider_of_its_file() {
    let user = r#"{ "model": { "provider": "openai", "name": "gpt-5" } }"#;
    let (home, repo) = setup(&[(USER_FILE, user)], &[]);
    let settings = LayeredSettings::load(Some(&home), &repo).unwrap();
    let name = |env: &dyn Fn(&str) -> Option<String>| settings.resolve(key("model.name"), env);
    assert_eq!(name(&no_env).value.as_deref(), Some("gpt-5"));
    let other = |var: &str| (var == "CONNOR_PROVIDER").then(|| "anthropic".to_string());
    let resolved = name(&other);
    assert_eq!(resolved.value, None);
    assert!(resolved.ignored[0].reason.contains("a model of `openai`"));
}
