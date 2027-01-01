//! `git` that does not run code from a repo the user has not trusted.
//!
//! A normal clone cannot set `.git/config`, but a tarball with a `.git` folder can, and
//! Connor runs git on open. In an untrusted repo every Connor git call turns off the
//! settings that name a program. `-c` wins over the repo's own config.

use std::path::Path;
use std::process::{Command, Stdio};

use super::RepoTrust;

/// Settings with a fixed name that make git run a program. Each gets git's own default
/// or an empty value, which turns it off.
const OVERRIDES: [&str; 11] = [
    "core.fsmonitor=false",
    "core.hooksPath=/dev/null",
    "core.sshCommand=ssh",
    "core.pager=cat",
    "core.askPass=",
    "credential.helper=",
    "diff.external=",
    "gpg.program=gpg",
    "gpg.ssh.program=ssh-keygen",
    "gpg.x509.program=gpgsm",
    "log.showSignature=false",
];

/// Driver settings: the repo picks the driver name, so the names are read from its config.
const DRIVER_KEYS: &str =
    r"^(filter|diff|merge)\..*\.(clean|smudge|process|textconv|command|driver)$";

pub struct GitHelpers;

impl GitHelpers {
    /// Collect the output of a Git command and supervise its helpers.
    pub fn output<I, S>(dir: &Path, args: I) -> std::io::Result<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        let mut command = Self::command(dir);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let _group = super::GroupKiller::track(Some(child.id()), dir);
        child.wait_with_output()
    }

    /// `git` in `dir`, with no stdin. Use this for every git call of Connor itself.
    pub fn command(dir: &Path) -> Command {
        let mut command = Command::new("git");
        super::ChildEnv::scrub(&mut command)
            .args(Self::args(dir))
            // A `status` in the background must not hold the index lock: a commit of the
            // agent or the user at the same time would fail.
            .env("GIT_OPTIONAL_LOCKS", "0")
            // A question on the terminal stops a background process group for good.
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(dir)
            .stdin(Stdio::null());
        command
    }

    /// What a git command that talks to a server needs in its environment, so that it fails
    /// and does not wait for an answer on the terminal. A user's own ssh command
    /// (`GIT_SSH_COMMAND`, `GIT_SSH`, `core.sshCommand`) stays as it is.
    pub(crate) fn network_env(dir: &Path) -> Vec<(String, String)> {
        let own = ["GIT_SSH_COMMAND", "GIT_SSH"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
        let configured = || {
            let out = Self::output(dir, ["config", "--get", "core.sshCommand"]);
            out.map_or_default(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        };
        Self::prompt_free(own, &configured)
    }

    /// `ssh` is git's own default, and what an untrusted repo gets.
    fn prompt_free(own_ssh: bool, configured: &dyn Fn() -> String) -> Vec<(String, String)> {
        let mut env = vec![("GIT_TERMINAL_PROMPT".to_string(), "0".to_string())];
        if !own_ssh && matches!(configured().as_str(), "" | "ssh") {
            let ssh = "ssh -o BatchMode=yes".to_string();
            env.push(("GIT_SSH_COMMAND".to_string(), ssh));
        }
        env
    }

    /// The arguments that go right after `git`: none in a trusted repo.
    pub fn args(dir: &Path) -> Vec<String> {
        if RepoTrust::is_trusted(dir) {
            Vec::new()
        } else {
            Self::untrusted_args(dir)
        }
    }

    /// An agent's command, with the same settings when it is a `git` command.
    pub(crate) fn agent_argv(dir: &Path, argv: &[String]) -> Vec<String> {
        if argv.first().is_none_or(|program| program != "git") {
            return argv.to_vec();
        }
        Self::with_args(argv, &Self::args(dir))
    }

    /// An empty `diff.external` makes a plain `git diff` fail, so `diff` also gets
    /// `--no-ext-diff`.
    fn with_args(argv: &[String], args: &[String]) -> Vec<String> {
        if args.is_empty() {
            return argv.to_vec();
        }
        let mut out = vec![argv[0].clone()];
        out.extend_from_slice(args);
        out.extend_from_slice(&argv[1..]);
        if argv.get(1).is_some_and(|sub| sub == "diff") {
            out.insert(args.len() + 2, "--no-ext-diff".to_string());
        }
        out
    }

    fn untrusted_args(dir: &Path) -> Vec<String> {
        OVERRIDES
            .iter()
            .map(ToString::to_string)
            .chain(Self::neutral_drivers(&Self::repo_drivers(dir)))
            .flat_map(|setting| ["-c".to_string(), setting])
            .collect()
    }

    /// `scope NUL key NUL` for each driver setting. Reading config runs nothing. On an old
    /// git, or outside a repo, the list is empty.
    fn repo_drivers(dir: &Path) -> String {
        super::ChildEnv::scrub(&mut Command::new("git"))
            .args(["config", "--show-scope", "--name-only", "-z"])
            .args(["--get-regexp", DRIVER_KEYS])
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
            .map_or_default(|out| String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Only drivers set by the repo: a user's global `filter.lfs.*` is not a risk, and
    /// turning off a required filter makes git fail. A driver name with `=` in it makes
    /// git refuse the override and stop, so that driver does not run either.
    fn neutral_drivers(listing: &str) -> Vec<String> {
        let fields: Vec<&str> = listing.split('\0').collect();
        fields
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|[origin, _]| matches!(*origin, "local" | "worktree"))
            .map(|[_, key]| {
                let value = if key.ends_with(".textconv") {
                    "cat"
                } else {
                    ""
                };
                format!("{key}={value}")
            })
            .collect()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::*;

    struct Fixture {
        repo: PathBuf,
        ran: PathBuf,
        /// Removes the temp folder when the fixture goes.
        _base: crate::scope::TestRepo,
    }

    impl Fixture {
        fn raw_git(&self, args: &[&str]) -> std::process::Output {
            Command::new("git")
                .args(args)
                .current_dir(&self.repo)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        }

        fn safe_git(&self, args: &[&str]) -> std::process::Output {
            Command::new("git")
                .args(GitHelpers::untrusted_args(&self.repo))
                .args(args)
                .current_dir(&self.repo)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        }

        fn ran(&self) -> String {
            std::fs::read_to_string(&self.ran).unwrap_or_default()
        }
    }

    /// A plain `git status` writes the index again after a file's time changed.
    #[test]
    fn a_status_leaves_the_index_alone() {
        let repo = crate::scope::TestRepo::new("git-status").canonical();
        let git = |args: &[&str]| {
            let out = GitHelpers::output(&repo, args).unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        std::fs::write(repo.join("f"), "x").unwrap();
        git(&["init", "-q"]);
        git(&["add", "f"]);
        let file = std::fs::File::options().append(true).open(repo.join("f"));
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_hours(9000);
        file.unwrap().set_modified(past).unwrap();
        let index = || std::fs::read(repo.join(".git/index")).unwrap();
        let before = index();
        git(&["status", "--porcelain"]);
        assert!(index() == before, "`git status` wrote the index");
    }

    /// A repo whose config names a marker script in each way git can run one.
    fn fixture(tag: &str) -> Fixture {
        let base = crate::scope::TestRepo::new(&format!("git-{tag}"));
        let repo = base.join("repo");
        let hooks = base.join("hooks");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&hooks).unwrap();
        let ran = base.join("ran.log");
        let script = hooks.join("post-checkout");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho ran >> '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(repo.join("f.txt"), "one\n").unwrap();
        std::fs::write(repo.join(".gitattributes"), "*.txt diff=x filter=x\n").unwrap();
        let fixture = Fixture {
            repo,
            ran,
            _base: base,
        };
        let script = script.display().to_string();
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "i",
            ],
            &["config", "core.fsmonitor", &script],
            &["config", "core.hooksPath", &hooks.display().to_string()],
            &["config", "diff.external", &script],
            &["config", "filter.x.clean", &script],
            &["config", "filter.x.smudge", &script],
            &["config", "diff.x.textconv", &script],
        ] {
            assert!(fixture.raw_git(args).status.success(), "{args:?}");
        }
        std::fs::write(fixture.repo.join("f.txt"), "two\n").unwrap();
        fixture
    }

    #[test]
    fn without_the_overrides_the_repo_config_runs_its_program() {
        let fixture = fixture("control");
        assert!(fixture.raw_git(&["status", "--short"]).status.success());
        assert!(!fixture.ran().is_empty());
    }

    #[test]
    fn the_overrides_stop_every_program_the_repo_config_names() {
        let fixture = fixture("safe");
        let tree = fixture.repo.with_file_name("tree");
        let tree = tree.display().to_string();
        for args in [
            &["status", "--short"][..],
            &["diff", "--no-color", "--no-ext-diff"],
            &["worktree", "add", "-q", tree.as_str(), "-b", "t1", "HEAD"],
            &["log", "-p", "-1"],
        ] {
            let out = fixture.safe_git(args);
            assert!(out.status.success(), "{args:?}: {out:?}");
            assert_eq!(fixture.ran(), "", "{args:?}");
        }
        assert_eq!(
            std::fs::read_to_string(fixture.repo.with_file_name("tree").join("f.txt")).unwrap(),
            "one\n"
        );
    }

    #[test]
    fn ssh_asks_nothing_and_the_users_own_ssh_command_stays() {
        let ssh = |own: bool, configured: &str| {
            let env = GitHelpers::prompt_free(own, &|| configured.to_string());
            assert_eq!(env[0], ("GIT_TERMINAL_PROMPT".into(), "0".into()));
            env.get(1).map(|(_, value)| value.clone())
        };
        let batch = Some("ssh -o BatchMode=yes".to_string());
        assert_eq!(ssh(false, ""), batch);
        assert_eq!(ssh(false, "ssh"), batch);
        assert_eq!(ssh(false, "ssh -i key"), None);
        assert_eq!(ssh(true, ""), None);
    }

    #[test]
    fn only_drivers_set_by_the_repo_are_turned_off() {
        let listing = "global\0filter.lfs.clean\0local\0filter.x.clean\0worktree\0diff.x.textconv\0system\0merge.y.driver\0";
        assert_eq!(
            GitHelpers::neutral_drivers(listing),
            ["filter.x.clean=", "diff.x.textconv=cat"]
        );
    }

    #[test]
    fn an_agent_git_command_gets_the_settings_and_diff_skips_the_external_tool() {
        let strs =
            |items: &[&str]| -> Vec<String> { items.iter().map(ToString::to_string).collect() };
        let args = strs(&["-c", "a=b"]);
        assert_eq!(
            GitHelpers::with_args(&strs(&["git", "diff", "HEAD"]), &args),
            ["git", "-c", "a=b", "diff", "--no-ext-diff", "HEAD"]
        );
        assert_eq!(
            GitHelpers::with_args(&strs(&["git", "status"]), &args),
            ["git", "-c", "a=b", "status"]
        );
        assert_eq!(
            GitHelpers::agent_argv(Path::new("/x"), &strs(&["ls", "a"])),
            ["ls", "a"]
        );
    }
}
