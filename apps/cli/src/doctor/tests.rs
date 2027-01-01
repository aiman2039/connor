use std::path::{Path, PathBuf};

use connor_backend::agent::Sandbox;
use connor_backend::scip::{IndexLanguage, IndexerNeed, MissingFix};

use super::probes::{GhFacts, InstanceFact, KeyFact, ProviderFacts, SandboxFacts, SettingsFacts};
use super::{Checks, Finding, Report, Status};

fn linux(detected: Sandbox) -> SandboxFacts {
    SandboxFacts {
        os: "linux",
        off: false,
        detected,
        bwrap_installed: true,
        apparmor_restricts_userns: false,
        userns_clone_off: false,
    }
}

fn need(language: IndexLanguage, fix: MissingFix) -> IndexerNeed {
    IndexerNeed {
        language,
        project: "web".to_string(),
        program: None,
        reason: Some("scip-typescript not found for web".to_string()),
        fix,
    }
}

#[test]
fn a_missing_indexer_fails_with_one_fix_per_line() {
    let fix = MissingFix {
        install: vec!["npm install -g @sourcegraph/scip-typescript".to_string()],
        fetchable: true,
        ..MissingFix::default()
    };
    let found = Checks::indexers(&[need(IndexLanguage::Typescript, fix)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].status, Status::Fail);
    assert_eq!(found[0].name, "indexer typescript (web)");
    assert_eq!(
        found[0].fix,
        [
            "npm install -g @sourcegraph/scip-typescript",
            "connor check --fetch-tools",
            "connor check --skip-index typescript   (skips this indexer on purpose)",
        ]
    );
}

#[test]
fn a_found_or_skipped_indexer_does_not_fail() {
    let found = IndexerNeed {
        language: IndexLanguage::Rust,
        project: ".".to_string(),
        program: Some(PathBuf::from("/bin/rust-analyzer")),
        reason: None,
        fix: MissingFix::default(),
    };
    let skipped = need(
        IndexLanguage::Typescript,
        MissingFix {
            skipped: true,
            ..MissingFix::default()
        },
    );
    let out = Checks::indexers(&[found, skipped]);
    assert_eq!(out[0].status, Status::Ok);
    assert_eq!(out[0].detail, "rust-analyzer at /bin/rust-analyzer");
    assert_eq!(out[1].status, Status::Warn);
    assert!(out[1].fix[0].contains("--skip-index typescript"));
    // A repo with no code to index is healthy.
    assert_eq!(Checks::indexers(&[])[0].status, Status::Ok);
}

#[test]
fn each_sandbox_failure_names_its_own_fix() {
    assert_eq!(
        Checks::sandbox(&linux(Sandbox::Bubblewrap)).status,
        Status::Ok
    );
    let apparmor = Checks::sandbox(&SandboxFacts {
        apparmor_restricts_userns: true,
        ..linux(Sandbox::None)
    });
    assert_eq!(apparmor.status, Status::Fail);
    assert_eq!(
        apparmor.fix[0],
        "sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0"
    );
    let userns = Checks::sandbox(&SandboxFacts {
        userns_clone_off: true,
        ..linux(Sandbox::None)
    });
    assert_eq!(
        userns.fix,
        ["sudo sysctl kernel.unprivileged_userns_clone=1"]
    );
    let missing = Checks::sandbox(&SandboxFacts {
        bwrap_installed: false,
        // Not the cause while bwrap is not there.
        apparmor_restricts_userns: true,
        ..linux(Sandbox::None)
    });
    assert_eq!(missing.fix[0], "sudo apt install bubblewrap");
    let unknown = Checks::sandbox(&linux(Sandbox::None));
    assert_eq!(unknown.status, Status::Fail);
    assert!(unknown.fix[0].starts_with("bwrap --ro-bind / /"));
    let mac = Checks::sandbox(&SandboxFacts {
        os: "macos",
        ..linux(Sandbox::Seatbelt)
    });
    assert_eq!(mac.status, Status::Ok);
    // Turned off on purpose: a warning, not a failure.
    let off = Checks::sandbox(&SandboxFacts {
        off: true,
        ..linux(Sandbox::None)
    });
    assert_eq!((off.status, off.fix.len()), (Status::Warn, 1));
}

#[test]
fn git_is_needed_and_gh_is_not() {
    assert_eq!(Checks::git(Some("git version 2.50.0")).status, Status::Ok);
    let git = Checks::git(None);
    assert_eq!(git.status, Status::Fail);
    assert!(!git.fix.is_empty());
    let none = Checks::gh(&GhFacts::Missing { named: None });
    assert_eq!(none.status, Status::Warn);
    let named = Checks::gh(&GhFacts::Missing {
        named: Some("/no/gh".to_string()),
    });
    assert_eq!(named.fix[0], "unset CONNOR_GH");
    let out = Checks::gh(&GhFacts::Found {
        program: "/bin/gh".to_string(),
        logged_in: false,
    });
    assert_eq!(
        (out.status, out.fix.as_slice()),
        (Status::Warn, &["gh auth login".to_string()][..])
    );
    let logged_in = Checks::gh(&GhFacts::Found {
        program: "/bin/gh".to_string(),
        logged_in: true,
    });
    assert_eq!(logged_in.status, Status::Ok);
}

#[test]
fn an_untrusted_repo_and_a_broken_settings_file_say_what_to_do() {
    assert_eq!(Checks::trust(true).status, Status::Ok);
    let untrusted = Checks::trust(false);
    assert_eq!(untrusted.status, Status::Warn);
    assert!(untrusted.fix[1].starts_with("connor check --trust"));
    let broken = Checks::settings(&SettingsFacts {
        loaded: Err("/h/.connor/settings.jsonc: expected a value at line 1".to_string()),
        broken_shared: Some("/r/.connor.jsonc".to_string()),
        unknown_skip: vec!["go".to_string()],
    });
    let states: Vec<Status> = broken.iter().map(|f| f.status).collect();
    assert_eq!(states, [Status::Fail, Status::Warn, Status::Warn]);
    assert!(broken[0].detail.contains("/h/.connor/settings.jsonc"));
    assert!(broken.iter().all(|f| !f.fix.is_empty()));
    let none = Checks::settings(&SettingsFacts {
        loaded: Ok(Vec::new()),
        broken_shared: None,
        unknown_skip: Vec::new(),
    });
    assert_eq!(none.len(), 1);
    assert_eq!(none[0].status, Status::Ok);
}

fn keys(set: bool) -> Vec<KeyFact> {
    vec![
        KeyFact {
            provider: "anthropic".to_string(),
            var: "ANTHROPIC_API_KEY".to_string(),
            set,
        },
        KeyFact {
            provider: "openai".to_string(),
            var: "OPENAI_API_KEY".to_string(),
            set: false,
        },
    ]
}

#[test]
fn providers_show_variable_names_and_warn_when_no_model_is_usable() {
    let none = Checks::providers(&ProviderFacts {
        keys: keys(false),
        file: "/h/.connor/providers.jsonc".to_string(),
        instances: Ok(vec![InstanceFact {
            label: "cli:claude".to_string(),
            available: false,
            detail: "`claude-agent-acp` not found".to_string(),
        }]),
    });
    let model = none.last().unwrap();
    assert_eq!((model.name.as_str(), model.status), ("model", Status::Warn));
    assert!(model.fix[0].starts_with("export ANTHROPIC_API_KEY=<key>"));
    assert_eq!(none[2].status, Status::Warn);
    assert!(none[2].fix[0].contains("/h/.connor/providers.jsonc"));
    // One usable provider is enough.
    let one = Checks::providers(&ProviderFacts {
        keys: keys(true),
        file: String::new(),
        instances: Ok(Vec::new()),
    });
    assert!(one.iter().all(|f| f.status == Status::Ok), "{one:?}");
    assert_eq!(one[0].detail, "ANTHROPIC_API_KEY is set");
    // A file that does not parse is a failure with its fix.
    let broken = Checks::providers(&ProviderFacts {
        keys: keys(true),
        file: "/h/p.jsonc".to_string(),
        instances: Err("/h/p.jsonc: unexpected token".to_string()),
    });
    assert_eq!(broken[2].status, Status::Fail);
    assert!(broken[2].fix[0].contains("/h/p.jsonc"));
}

#[test]
fn the_report_is_healthy_until_a_check_fails() {
    let ok = Finding::ok("git", "git", "git version 2".to_string());
    let warn = Checks::trust(false);
    let healthy = Report::new(Path::new("/r"), vec![ok.clone(), warn.clone()]);
    assert!(healthy.healthy);
    let text = healthy.text();
    assert!(text.starts_with("connor doctor: /r\nok    git: git version 2\nwarn  repo trust: "));
    assert!(text.contains("\n        fix: connor check   (in a terminal"));
    assert!(text.contains("\n         or: connor check --trust"));
    assert!(text.ends_with("healthy: 1 ok, 1 warning(s), 0 failure(s)\n"));
    let sick = Report::new(Path::new("/r"), vec![ok, warn, Checks::git(None)]);
    assert!(!sick.healthy);
    assert!(sick.text().contains("\nFAIL  git: git not found"));
    assert!(
        sick.text()
            .ends_with("not healthy: 1 ok, 1 warning(s), 1 failure(s)\n")
    );
    let json = serde_json::to_value(&sick).unwrap();
    assert_eq!(json["healthy"], false);
    assert_eq!(json["checks"][2]["status"], "fail");
    assert_eq!(json["checks"][2]["group"], "git");
    assert!(json["checks"][2]["fix"][0].is_string());
}
