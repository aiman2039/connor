//! OS sandbox for agent commands: reads anywhere except secret files, writes only to
//! listed folders.
//!
//! - macOS: Seatbelt (`sandbox-exec`) with a deny-by-default write policy.
//! - Linux: bubblewrap (`bwrap`): the filesystem is mounted read-only and only the
//!   writable folders are bound read-write.
//! - Neither available: commands run unsandboxed and the caller says so.
//!
//! A write policy also protects files that decide what Connor runs or allows: component
//! specs, `.git`, `.connor-state`, the session data in `~/.connor/repos`, `.connor-cache` (the SCIP index and the evidence passes
//! the check and the turn gate trust), the API baseline and the repo-local settings file
//! (`.connor/settings.local.jsonc`, it may set worktree scripts) stay read-only inside a writable
//! scope. Seatbelt denies them by path. Bubblewrap can only re-bind paths that exist, so
//! a new spec file or baseline is found by comparing [`WritePolicy::spec_files`] after
//! the command.
//!
//! Secret files ([`ScopeHelpers::secret_name`]) cannot be read. Seatbelt denies them by
//! name at any path. Bubblewrap mounts an empty file or folder over each one found at the
//! start, so a file made later is not covered.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::api::BASELINE_FILE;
use crate::config::LOCAL_FILE;
use crate::scope::{GitHelpers, META_FILE, RepoTrust, SECRET_NAME_PREFIX, ScopeHelpers, UserState};
use crate::spec::SPEC_FILE;

/// Folders the protected-file scan does not enter: build output and dependencies.
const UNSCANNED_DIRS: [&str; 4] = ["target", "node_modules", ".git", ".connor-state"];
/// Folders in the repo where a sandboxed command may write anything, also spec-named files.
const SCRATCH_DIRS: [&str; 1] = ["target"];
/// Repo folders a sandboxed command can never write. `.connor-cache` holds what the check
/// and the turn gate take as true without re-running it (the SCIP index, evidence passes):
/// a planted file there would pass the gate. The whole folder, so it cannot be renamed and
/// replaced by a symlink either.
pub(super) const PROTECTED_DIRS: [&str; 3] = [".git", ".connor-state", ".connor-cache"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sandbox {
    Seatbelt,
    Bubblewrap,
    None,
}

impl Sandbox {
    /// The sandbox this machine supports. `CONNOR_SANDBOX=off` disables it.
    pub fn detect() -> Self {
        if crate::config::EnvFlag::off("CONNOR_SANDBOX") {
            return Self::None;
        }
        let exists = |p: &str| Path::new(p).is_file();
        if cfg!(target_os = "macos") && exists("/usr/bin/sandbox-exec") && Self::seatbelt_works() {
            Self::Seatbelt
        } else if cfg!(target_os = "linux")
            && ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
                .iter()
                .any(|p| exists(p))
            && Self::bubblewrap_works()
        {
            Self::Bubblewrap
        } else {
            Self::None
        }
    }

    /// Runs `sandbox-exec` once per process: it cannot start inside another seatbelt sandbox
    /// (`sandbox_apply: Operation not permitted`), and then the commands run under the
    /// outer one.
    fn seatbelt_works() -> bool {
        static WORKS: OnceLock<bool> = OnceLock::new();
        *WORKS.get_or_init(|| {
            let works = crate::scope::ChildEnv::scrub(&mut Command::new("/usr/bin/sandbox-exec"))
                .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !works {
                tracing::warn!(
                    "sandbox-exec cannot run here; agent commands run without another OS sandbox"
                );
            }
            works
        })
    }

    /// Runs `bwrap` once per process. AppArmor can block user namespaces (Ubuntu 24.04), so
    /// the program exists but every command fails.
    fn bubblewrap_works() -> bool {
        static WORKS: OnceLock<bool> = OnceLock::new();
        *WORKS.get_or_init(|| {
            let args = [
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--die-with-parent",
                "--",
                "true",
            ];
            let works = crate::scope::ChildEnv::scrub(&mut Command::new("bwrap"))
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !works {
                tracing::warn!(
                    "bubblewrap is installed but cannot run; agent commands run without an OS sandbox. See docs/troubleshooting.md"
                );
            }
            works
        })
    }

    /// The argv that runs `argv` inside the sandbox. Writable folders that do not exist
    /// are skipped; symlinks are resolved so the policy matches the real paths.
    pub fn wrap(self, argv: &[String], policy: &WritePolicy) -> Vec<String> {
        // A git command that writes gets the git folder (not its `hooks` or `config`).
        let git = git_writable(argv, &policy.root);
        let dirs: Vec<String> = policy
            .writable
            .iter()
            .filter_map(|d| d.canonicalize().ok())
            .map(|d| d.display().to_string())
            .chain(git.iter().map(|d| d.display().to_string()))
            .collect();
        match self {
            Self::None => argv.to_vec(),
            Self::Seatbelt => {
                let mut out = vec![
                    "/usr/bin/sandbox-exec".to_string(),
                    "-p".to_string(),
                    Self::seatbelt_profile(&dirs, &policy.seatbelt_rules(git.as_deref())),
                ];
                out.extend_from_slice(argv);
                out
            }
            Self::Bubblewrap => {
                let mut out: Vec<String> = [
                    "bwrap",
                    "--ro-bind",
                    "/",
                    "/",
                    "--dev",
                    "/dev",
                    "--proc",
                    "/proc",
                    "--die-with-parent",
                ]
                .iter()
                .map(ToString::to_string)
                .collect();
                for dir in &dirs {
                    out.extend(["--bind".to_string(), dir.clone(), dir.clone()]);
                }
                // After the binds: a later mount wins.
                for path in policy.read_only_paths(git.as_deref()) {
                    out.extend(["--ro-bind".to_string(), path.clone(), path]);
                }
                out.extend(policy.secret_masks());
                out.push("--".to_string());
                out.extend_from_slice(argv);
                out
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Seatbelt => "seatbelt",
            Self::Bubblewrap => "bubblewrap",
            Self::None => "none",
        }
    }

    fn seatbelt_profile(dirs: &[String], rules: &str) -> String {
        let mut allowed: Vec<String> = dirs
            .iter()
            .map(|d| format!("(subpath {})", Self::quote(d)))
            .collect();
        allowed.extend(
            [
                "(literal \"/dev/null\")",
                "(literal \"/dev/tty\")",
                "(regex #\"^/dev/fd/\")",
                "(regex #\"^/dev/ttys\")",
            ]
            .map(str::to_string),
        );
        format!(
            "(version 1)(allow default)(deny file-write*)(allow file-write* {}){rules}",
            allowed.join(" ")
        )
    }

    fn quote(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// True when command output shows a write this sandbox refused. Each sandbox has one
    /// error: other programs print "Operation not permitted" for their own reasons. A line
    /// about a secret file does not count: that refusal is the policy, so the user is not
    /// asked to run the command without the sandbox.
    ///
    /// Some programs print only the kind of the error, `PermissionDenied`. It counts for
    /// Seatbelt, but not beside "Permission denied": that is a file mode, not the sandbox.
    pub fn blocked_write(self, output: &str) -> bool {
        let refused = |line: &str| match self {
            Self::Seatbelt => {
                line.contains("Operation not permitted")
                    || (line.contains("PermissionDenied") && !line.contains("Permission denied"))
            }
            Self::Bubblewrap => line.contains("Read-only file system"),
            Self::None => false,
        };
        output
            .lines()
            .any(|line| refused(line) && !Self::names_secret(line))
    }

    fn names_secret(line: &str) -> bool {
        line.split(['/', ':', '\'', '"', ' '])
            .any(ScopeHelpers::secret_name)
    }
}

/// `git` subcommands that write into the git folder: the index, objects and refs.
///
/// They get the git folder writable ([`git_writable`]) so `git add`, `commit` and `push`
/// run in the sandbox instead of asking for an unsandboxed run. A git command that is not
/// one of these, a shell command that writes into `.git` and any command in `.git/hooks`
/// or `.git/config` stay refused.
const GIT_WRITES: [&str; 19] = [
    "add",
    "branch",
    "checkout",
    "cherry-pick",
    "commit",
    "fetch",
    "merge",
    "mv",
    "pull",
    "push",
    "rebase",
    "reset",
    "restore",
    "revert",
    "rm",
    "stash",
    "switch",
    "tag",
    "worktree",
];

/// Options of `git` that take the next argument as their value.
const GIT_OPTIONS_WITH_VALUE: [&str; 8] = [
    "-c",
    "-C",
    "--config-env",
    "--git-dir",
    "--namespace",
    "--super-prefix",
    "--work-tree",
    "--exec-path",
];

/// The git folder (the main checkout's `.git` for a worktree) when `argv` is a git command
/// that writes into it, else `None`.
fn git_writable(argv: &[String], root: &Path) -> Option<PathBuf> {
    if argv.first().map(String::as_str) != Some("git") {
        return None;
    }
    let mut index = 1;
    while index < argv.len() {
        let arg = argv[index].as_str();
        if GIT_OPTIONS_WITH_VALUE.contains(&arg) {
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        return GIT_WRITES.contains(&arg).then(|| git_dir(root)).flatten();
    }
    None
}

/// The git folder of the repo at `root`: `git rev-parse --git-common-dir`, canonical. For a
/// linked worktree this is the main checkout's `.git`.
fn git_dir(root: &Path) -> Option<PathBuf> {
    let output = GitHelpers::output(root, ["rev-parse", "--git-common-dir"]).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let dir = PathBuf::from(text.trim());
    let dir = if dir.is_absolute() {
        dir
    } else {
        root.join(dir)
    };
    dir.canonicalize().ok()
}

/// What a sandboxed command may change.
pub struct WritePolicy {
    /// Canonical repo root.
    pub root: PathBuf,
    /// The active scope folder (absolute).
    pub scope: PathBuf,
    /// Folders the command may write.
    pub writable: Vec<PathBuf>,
}

impl WritePolicy {
    /// Spec files (`.connor.jsonc`, `.connor.md`) in the scope today, and the API baseline
    /// and the repo-local settings file (it may set worktree scripts) when they exist.
    pub fn spec_files(&self) -> BTreeSet<PathBuf> {
        let mut files: BTreeSet<PathBuf> = ignore::WalkBuilder::new(&self.scope)
            .standard_filters(false)
            .filter_entry(|entry| {
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                !(is_dir && UNSCANNED_DIRS.iter().any(|d| entry.file_name() == *d))
            })
            .build()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                name.eq_ignore_ascii_case(META_FILE) || name.eq_ignore_ascii_case(SPEC_FILE)
            })
            .map(ignore::DirEntry::into_path)
            .collect();
        for file in [BASELINE_FILE, LOCAL_FILE] {
            let path = self.root.join(file);
            if path.exists() {
                files.insert(path);
            }
        }
        files
    }

    /// Removes spec files that are not in `before` and returns them, repo-relative. Such
    /// a file was made by a sandboxed command in a way the OS policy could not stop.
    pub fn remove_new_spec_files(&self, before: &BTreeSet<PathBuf>) -> Vec<String> {
        self.spec_files()
            .difference(before)
            .filter_map(|path| {
                std::fs::remove_file(path).ok()?;
                let rel = path.strip_prefix(&self.root).unwrap_or(path);
                Some(rel.display().to_string())
            })
            .collect()
    }

    /// The spec files that are not in `before`, repo-relative.
    pub fn new_spec_files(&self, before: &BTreeSet<PathBuf>) -> Vec<String> {
        self.spec_files()
            .difference(before)
            .map(|path| path.strip_prefix(&self.root).unwrap_or(path))
            .map(|rel| rel.display().to_string())
            .collect()
    }

    /// The protected paths that exist today, for read-only binds. With `git`, the git
    /// folder is writable: its `hooks` and `config` are bound read-only instead.
    fn read_only_paths(&self, git: Option<&Path>) -> Vec<String> {
        let git_denied: Vec<PathBuf> =
            git.map_or_default(|dir| vec![dir.join("hooks"), dir.join("config")]);
        PROTECTED_DIRS
            .into_iter()
            .filter(|name| !(git.is_some() && *name == ".git"))
            .map(|name| self.root.join(name))
            .chain(git_denied)
            .chain(UserState::repos_dir(&self.root))
            .chain(self.spec_files())
            .filter_map(|path| path.canonicalize().ok())
            .map(|path| path.display().to_string())
            .collect()
    }

    /// The repo and, for a linked worktree, its main checkout: an ignored `.env` stays in
    /// the main checkout, not in the thread's worktree.
    fn secret_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.root.clone()];
        let main = RepoTrust::main_root(&self.root);
        if main != self.root {
            roots.push(main);
        }
        roots
    }

    fn has_secret_part(path: &Path) -> bool {
        path.components()
            .any(|part| ScopeHelpers::secret_name(&part.as_os_str().to_string_lossy()))
    }

    /// Secret names under `root`, without those inside a secret folder: the folder's mask
    /// covers them.
    fn secret_files(root: &Path) -> Vec<PathBuf> {
        let in_secret_folder = |path: &Path| {
            path.strip_prefix(root)
                .ok()
                .and_then(Path::parent)
                .is_some_and(Self::has_secret_part)
        };
        ignore::WalkBuilder::new(root)
            .standard_filters(false)
            .filter_entry(|entry| {
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                !(is_dir && UNSCANNED_DIRS.iter().any(|d| entry.file_name() == *d))
            })
            .build()
            .flatten()
            .filter(|entry| {
                entry.depth() > 0 && ScopeHelpers::secret_name(&entry.file_name().to_string_lossy())
            })
            .map(ignore::DirEntry::into_path)
            .filter(|path| !in_secret_folder(path))
            .collect()
    }

    /// Bubblewrap arguments that hide each secret that exists today: an empty read-only
    /// file, so a program that loads an optional `.env` goes on, or an empty folder.
    /// They come after every other bind: a later mount wins.
    fn secret_masks(&self) -> Vec<String> {
        let found: BTreeSet<PathBuf> = self
            .secret_roots()
            .iter()
            .flat_map(|root| Self::secret_files(root))
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        found
            .iter()
            .flat_map(|path| {
                let shown = path.display().to_string();
                if path.is_dir() {
                    vec!["--tmpfs".to_string(), shown]
                } else {
                    vec!["--ro-bind".to_string(), "/dev/null".to_string(), shown]
                }
            })
            .collect()
    }

    /// Paths with a secret-named part. Every folder on the disk counts, so moving a folder
    /// does not free its `.env`. A repo inside a secret-named folder is matched below its
    /// root only: otherwise each of its files would match.
    fn secret_regex(&self) -> String {
        let name = format!("{}[^/]*(/.*)?$", Self::any_case(SECRET_NAME_PREFIX));
        let roots = self.secret_roots();
        if !roots.iter().any(|root| Self::has_secret_part(root)) {
            return format!("^/(.*/)?{name}");
        }
        let roots: Vec<String> = roots
            .iter()
            .map(|root| Self::regex_escape(&root.display().to_string()))
            .collect();
        format!("^({})/(.*/)?{name}", roots.join("|"))
    }

    /// Seatbelt rules after the writable folders. The last matching rule wins, so the
    /// scratch folders come after the protected files: Connor's own tests write spec files
    /// under `target`. The secrets come last. Reading a secret's metadata stays allowed
    /// (`ls`, `test -f`); removing or renaming one is refused, or a rename would free it.
    fn seatbelt_rules(&self, git: Option<&Path>) -> String {
        let root = self.root.display().to_string();
        let specs = format!(
            "^{}/(.*/)?({}|{})$",
            Self::regex_escape(&root),
            Self::any_case(META_FILE),
            Self::any_case(SPEC_FILE)
        );
        let path = |name: &str| Sandbox::quote(&format!("{root}/{name}"));
        let scratch: Vec<String> = SCRATCH_DIRS
            .iter()
            .map(|dir| format!("(subpath {})", path(dir)))
            .collect();
        // Seatbelt matches real paths.
        let sessions = UserState::repos_dir(&self.root).and_then(|dir| dir.canonicalize().ok());
        let protected: Vec<String> = PROTECTED_DIRS
            .iter()
            .filter(|dir| !(git.is_some() && **dir == ".git"))
            .map(|dir| format!("(subpath {})", path(dir)))
            .chain(
                sessions
                    .map(|dir| format!("(subpath {})", Sandbox::quote(&dir.display().to_string()))),
            )
            .collect();
        let git_denied: String = git.map_or_default(Self::git_denied_rules);
        let secrets = self.secret_regex();
        format!(
            "(deny file-write* (regex #\"{specs}\") {} (literal {}) (literal {}))(allow file-write* {})(deny file-write* {}) (deny file-read-data file-write-unlink (regex #\"{secrets}\"))",
            protected.join(" "),
            path(BASELINE_FILE),
            path(LOCAL_FILE),
            scratch.join(" "),
            git_denied
        )
    }

    /// Inside the writable git folder, `hooks` (they run programs) and `config` (it names
    /// programs) stay read-only.
    fn git_denied_rules(git: &Path) -> String {
        let hooks = git.join("hooks");
        let config = git.join("config");
        format!(
            "(subpath {})(literal {})",
            Sandbox::quote(&hooks.display().to_string()),
            Sandbox::quote(&config.display().to_string())
        )
    }

    /// A regex for `text` in any case: on a disk that ignores it the names are one file.
    fn any_case(text: &str) -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphabetic() {
                    format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
                } else {
                    Self::regex_escape(&c.to_string())
                }
            })
            .collect()
    }

    fn regex_escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            if ".^$*+?()[]{}|\\\"".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(root: &Path, writable: &[PathBuf]) -> WritePolicy {
        WritePolicy {
            root: root.to_path_buf(),
            scope: root.to_path_buf(),
            writable: writable.to_vec(),
        }
    }

    #[test]
    fn blocked_write_looks_for_the_error_of_this_sandbox() {
        let eperm = "chown: x: Operation not permitted";
        let erofs = "touch: x: Read-only file system";
        assert!(Sandbox::Seatbelt.blocked_write(eperm));
        assert!(!Sandbox::Seatbelt.blocked_write(erofs));
        assert!(Sandbox::Bubblewrap.blocked_write(erofs));
        assert!(!Sandbox::Bubblewrap.blocked_write(eperm));
        assert!(!Sandbox::None.blocked_write(eperm));
    }

    #[test]
    fn a_bare_permission_denied_kind_is_a_blocked_write() {
        let kind = "not checked: .: PermissionDenied";
        assert!(Sandbox::Seatbelt.blocked_write(kind));
        assert!(!Sandbox::Bubblewrap.blocked_write(kind));
        for line in [
            "Os { code: 13, kind: PermissionDenied, message: \"Permission denied\" }",
            "cat: a: Permission denied",
            "open .env: PermissionDenied",
        ] {
            assert!(!Sandbox::Seatbelt.blocked_write(line), "{line}");
        }
    }

    #[test]
    fn a_refused_secret_is_not_a_blocked_write() {
        for line in [
            "cat: .env: Operation not permitted",
            "rg: ./a/.env.local: Operation not permitted (os error 1)",
        ] {
            assert!(!Sandbox::Seatbelt.blocked_write(line), "{line}");
        }
        let both = "grep: .env: Operation not permitted\ntouch: b: Operation not permitted";
        assert!(Sandbox::Seatbelt.blocked_write(both));
        assert!(!Sandbox::Bubblewrap.blocked_write("mv: .env: Read-only file system"));
    }

    #[test]
    fn seatbelt_secret_regex_follows_the_read_file_rule() {
        let open = policy(Path::new("/w/repo"), &[]).secret_regex();
        assert_eq!(open, "^/(.*/)?\\.[eE][nN][vV][^/]*(/.*)?$");
        let inside = policy(Path::new("/w/.envs/repo"), &[]).secret_regex();
        assert_eq!(
            inside,
            "^(/w/\\.envs/repo)/(.*/)?\\.[eE][nN][vV][^/]*(/.*)?$"
        );
        assert!(ScopeHelpers::secret_name(SECRET_NAME_PREFIX));
        assert!(ScopeHelpers::secret_name(".ENV.local") && !ScopeHelpers::secret_name(".en"));
    }

    #[test]
    fn bubblewrap_masks_secrets_after_every_bind() {
        let root = protected_repo("bwrap-secret");
        std::fs::create_dir_all(root.join("a/.env.d/deep")).unwrap();
        for file in [".env", "a/.env.local", "a/.env.d/deep/.env", "target/.env"] {
            std::fs::write(root.join(file), "s").unwrap();
        }
        let argv = Sandbox::Bubblewrap.wrap(
            &["ls".to_string()],
            &policy(&root, std::slice::from_ref(&root)),
        );
        let last_bind = argv
            .windows(3)
            .rposition(|w| w[0] == "--ro-bind" && w[1] == w[2])
            .unwrap();
        let full = |tail: &str| root.join(tail).display().to_string();
        for file in [".env", "a/.env.local"] {
            let full = full(file);
            let at = argv
                .windows(3)
                .position(|w| w == ["--ro-bind", "/dev/null", full.as_str()]);
            assert!(at.unwrap_or(0) > last_bind, "{file}: {argv:?}");
        }
        let folder = full("a/.env.d");
        let at = argv
            .windows(2)
            .position(|w| w == ["--tmpfs", folder.as_str()]);
        assert!(at.unwrap_or(0) > last_bind, "{argv:?}");
        assert!(!argv.iter().any(|a| a.ends_with("deep/.env")), "{argv:?}");
        assert!(!argv.iter().any(|a| a.ends_with("target/.env")), "{argv:?}");
    }

    #[test]
    fn a_linked_worktree_also_hides_the_secrets_of_its_main_checkout() {
        let main = protected_repo("bwrap-main");
        let tree = main.join(".connor-state/worktrees/t1");
        let admin = main.join(".git/worktrees/t1");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", tree.join(".git").display()),
        )
        .unwrap();
        std::fs::write(main.join(".env"), "s").unwrap();
        let argv = Sandbox::Bubblewrap.wrap(
            &["ls".to_string()],
            &policy(&tree, std::slice::from_ref(&tree)),
        );
        let shown = main.join(".env").display().to_string();
        assert!(
            argv.windows(3)
                .any(|w| w == ["--ro-bind", "/dev/null", shown.as_str()]),
            "{argv:?}"
        );
    }

    /// The real sandbox of this machine. The fixture holds a marker, not a real value.
    #[test]
    fn a_sandboxed_command_cannot_read_a_secret_but_runs_next_to_it() {
        let sandbox = Sandbox::detect();
        if sandbox == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = protected_repo("secret-real");
        let marker = "MARKER_NOT_A_SECRET";
        std::fs::create_dir_all(root.join("a/.env.d")).unwrap();
        for file in [".env", "a/.env.local", "a/.env.d/key"] {
            std::fs::write(root.join(file), marker).unwrap();
        }
        std::fs::write(root.join("a/plain.txt"), "plain").unwrap();
        std::os::unix::fs::symlink(root.join(".env"), root.join("a/link")).unwrap();
        let policy = policy(&root, std::slice::from_ref(&root));
        let run = |script: &str| {
            let argv = sandbox.wrap(&["sh".into(), "-c".into(), script.into()], &policy);
            let out = std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(&root)
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            (out.status.success(), text)
        };
        for script in [
            "cat .env",
            "cat a/.env.local",
            "cat a/.env.d/key",
            "cat a/link",
            "cat .ENV",
            "cp .env a/copy; cat a/copy",
            "mv .env a/moved; cat a/moved",
            "ln .env a/hard; cat a/hard",
            "mv a b; cat b/.env.local; mv b a",
            "grep -r MARKER .",
        ] {
            let (_, output) = run(script);
            assert!(!output.contains(marker), "{script}: {output}");
        }
        assert_eq!(std::fs::read_to_string(root.join(".env")).unwrap(), marker);
        let (ok, output) = run("cat a/plain.txt && ls -a && test -e .env && echo x > a/new");
        assert!(ok, "{output}");
        assert!(
            output.contains("plain") && output.contains(".env"),
            "{output}"
        );
        assert!(root.join("a/new").exists());
    }

    #[test]
    fn profile_quotes_paths_and_denies_by_default() {
        let profile = Sandbox::seatbelt_profile(&["/tmp/a \"b\"".to_string()], "");
        assert!(profile.starts_with("(version 1)(allow default)(deny file-write*)(allow file-write* (subpath \"/tmp/a \\\"b\\\"\")"), "{profile}");
        assert!(profile.contains("(literal \"/dev/null\")"));
    }

    #[test]
    fn bubblewrap_binds_writable_dirs_read_write() {
        let dir = std::env::temp_dir();
        let argv = Sandbox::Bubblewrap.wrap(
            &["ls".to_string()],
            &policy(
                Path::new("/nonexistent/repo"),
                &[dir.clone(), PathBuf::from("/nonexistent/x")],
            ),
        );
        let real = dir.canonicalize().unwrap().display().to_string();
        assert_eq!(&argv[..3], ["bwrap", "--ro-bind", "/"]);
        assert!(
            argv.windows(3)
                .any(|w| w == ["--bind", real.as_str(), real.as_str()])
        );
        assert!(!argv.iter().any(|a| a.contains("nonexistent")));
        assert_eq!(&argv[argv.len() - 2..], ["--", "ls"]);
        assert_eq!(
            Sandbox::None.wrap(&["ls".to_string()], &policy(Path::new("/x"), &[dir])),
            ["ls"]
        );
    }

    #[test]
    fn bubblewrap_rebinds_protected_paths_read_only_after_the_scope() {
        let root = protected_repo("bwrap");
        let argv = Sandbox::Bubblewrap.wrap(
            &["ls".to_string()],
            &policy(&root, std::slice::from_ref(&root)),
        );
        let at = |tail: &str| {
            let full = root.join(tail).display().to_string();
            argv.windows(3)
                .position(|w| w == ["--ro-bind", full.as_str(), full.as_str()])
        };
        let scope = root.display().to_string();
        let bind = argv
            .windows(3)
            .position(|w| w == ["--bind", scope.as_str(), scope.as_str()])
            .unwrap();
        for tail in [
            ".git",
            ".connor-state",
            ".connor-cache",
            "connor-api.json",
            ".connor/settings.local.jsonc",
            "a/.connor.jsonc",
            "a/.connor.md",
        ] {
            assert!(at(tail).unwrap_or(0) > bind, "{tail}: {argv:?}");
        }
        assert!(at("target/.connor.jsonc").is_none(), "{argv:?}");
    }

    #[test]
    fn new_spec_files_are_found_and_removed() {
        let root = protected_repo("scan");
        let policy = policy(&root, std::slice::from_ref(&root));
        let before = policy.spec_files();
        assert!(before.contains(&root.join("a/.connor.jsonc")));
        assert!(!before.contains(&root.join("target/.connor.jsonc")));
        std::fs::create_dir_all(root.join("a/new")).unwrap();
        std::fs::write(root.join("a/new/.connor.jsonc"), "{}").unwrap();
        std::fs::write(root.join("a/new/x.rs"), "").unwrap();
        assert_eq!(
            policy.remove_new_spec_files(&before),
            ["a/new/.connor.jsonc"]
        );
        assert!(!root.join("a/new/.connor.jsonc").exists());
        assert!(root.join("a/.connor.jsonc").exists());
        assert!(root.join("a/new/x.rs").exists());
        std::fs::remove_file(root.join("connor-api.json")).unwrap();
        let before = policy.spec_files();
        std::fs::write(root.join("connor-api.json"), "{}").unwrap();
        assert_eq!(policy.remove_new_spec_files(&before), ["connor-api.json"]);
        assert!(!root.join("connor-api.json").exists());
        let local = root.join(LOCAL_FILE);
        std::fs::remove_file(&local).unwrap();
        let before = policy.spec_files();
        std::fs::write(&local, "{ \"scripts\": { \"setup\": \"x\" } }").unwrap();
        assert_eq!(policy.remove_new_spec_files(&before), [LOCAL_FILE]);
        assert!(!local.exists());
    }

    #[test]
    fn seatbelt_profile_denies_the_trusted_caches_after_the_scope() {
        let root = Path::new("/w/repo");
        let rules = policy(root, &[]).seatbelt_rules(None);
        let deny = rules.find("(deny file-write*").unwrap();
        let cache = rules.find("(subpath \"/w/repo/.connor-cache\")").unwrap();
        let scratch = rules.find("(allow file-write* (subpath \"/w/repo/target\"))");
        assert!(deny < cache, "{rules}");
        assert!(scratch.is_some_and(|at| at > cache), "{rules}");
        assert_eq!(rules.matches(".connor-cache").count(), 1, "{rules}");
    }

    /// A sandboxed command cannot plant, replace or remove a cached index or evidence
    /// pass, nor swap the cache folder for one it wrote: the check would trust it.
    #[test]
    fn a_sandboxed_command_cannot_forge_the_trusted_caches() {
        let sandbox = Sandbox::detect();
        if sandbox == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = protected_repo("cache-real");
        let policy = policy(&root, std::slice::from_ref(&root));
        let run = |script: &str| {
            let argv = sandbox.wrap(&["sh".into(), "-c".into(), script.into()], &policy);
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success()
        };
        for script in [
            "echo x > .connor-cache/scip/rust/k.scip",
            "echo x > .connor-cache/scip/rust/planted.scip",
            "mkdir .connor-cache/scip/ts-root",
            "echo pass > .connor-cache/evidence/key",
            "rm .connor-cache/scip/rust/k.scip",
            "mv .connor-cache moved",
            "rm -rf .connor-cache",
        ] {
            assert!(!run(script), "{script} ran");
        }
        assert_eq!(
            std::fs::read_to_string(root.join(".connor-cache/scip/rust/k.scip")).unwrap(),
            "{}"
        );
        assert!(!root.join(".connor-cache/scip/rust/planted.scip").exists());
        assert!(!root.join(".connor-cache/evidence/key").exists());
        assert!(run(
            "cat .connor-cache/scip/rust/k.scip && echo x > target/out"
        ));
    }

    /// A temp git repo with a staged-nothing file: `.git` and `a/x.txt`.
    fn git_repo(name: &str) -> PathBuf {
        let root = protected_repo(name);
        std::fs::write(root.join("a/x.txt"), "x").unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(init.success(), "git init failed");
        root
    }

    /// `git add` and `git commit` get the git folder writable, but not `hooks` or `config`;
    /// other commands get nothing.
    #[test]
    fn git_writes_get_the_git_folder_but_not_its_hooks_or_config() {
        let root = git_repo("git-write");
        let policy = policy(&root, std::slice::from_ref(&root));
        let real = |tail: &str| {
            (root.join(".git").join(tail))
                .canonicalize()
                .unwrap()
                .display()
                .to_string()
        };
        let git = real("");
        let hooks = real("hooks");
        let config = real("config");
        let has = |argv: &[String], kind: &str, path: &str| {
            argv.windows(3)
                .any(|w| w[0] == kind && w[1] == path && w[2] == path)
        };
        for argv in [
            vec!["git", "add", "a/x.txt"],
            vec!["git", "commit", "-m", "x"],
            vec!["git", "-c", "user.name=x", "commit", "-m", "x"],
            vec!["git", "-C", ".", "push"],
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_string).collect();
            let out = Sandbox::Bubblewrap.wrap(&argv, &policy);
            assert!(has(&out, "--bind", &git), "{argv:?}: {out:?}");
            assert!(has(&out, "--ro-bind", &hooks), "{argv:?}: {out:?}");
            assert!(has(&out, "--ro-bind", &config), "{argv:?}: {out:?}");
        }
        for argv in [
            vec!["git", "status"],
            vec!["sh", "-c", "touch .git/x"],
            vec!["git", "-c", "core.pager=cat", "log"],
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_string).collect();
            let out = Sandbox::Bubblewrap.wrap(&argv, &policy);
            assert!(!has(&out, "--bind", &git), "{argv:?}: {out:?}");
            assert!(has(&out, "--ro-bind", &git), "{argv:?}: {out:?}");
        }
        let rules = policy.seatbelt_rules(Some(Path::new(&git)));
        assert!(
            rules.contains(&format!("(subpath {})", Sandbox::quote(&hooks))),
            "{rules}"
        );
        assert!(
            rules.contains(&format!("(literal {})", Sandbox::quote(&config))),
            "{rules}"
        );
        assert!(
            !rules.contains(&format!("(subpath {})", Sandbox::quote(&git))),
            "{rules}"
        );
    }

    /// In the OS sandbox, `git add` and `git commit` write the index and the objects; a
    /// shell write into `.git` and a new hook file stay refused.
    #[test]
    fn a_sandboxed_git_add_writes_the_index() {
        let sandbox = Sandbox::detect();
        if sandbox == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = git_repo("git-add-real");
        let policy = policy(&root, std::slice::from_ref(&root));
        let run = |argv: &[String]| {
            let wrapped = sandbox.wrap(argv, &policy);
            std::process::Command::new(&wrapped[0])
                .args(&wrapped[1..])
                .current_dir(&root)
                .output()
                .unwrap()
        };
        let argv = |parts: &[&str]| {
            parts
                .iter()
                .map(|p| (*p).to_string())
                .collect::<Vec<String>>()
        };
        let add = run(&argv(&["git", "add", "a/x.txt"]));
        assert!(add.status.success(), "{add:?}");
        let commit = run(&argv(&[
            "git",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "x",
        ]));
        assert!(commit.status.success(), "{commit:?}");
        assert!(!root.join(".git/x").exists());
        let shell = run(&argv(&["sh", "-c", "touch .git/x"]));
        assert!(!shell.status.success(), "{shell:?}");
        let hook = run(&argv(&[
            "sh",
            "-c",
            "echo 'exit 0' > .git/hooks/pre-commit",
        ]));
        assert!(!hook.status.success(), "{hook:?}");
    }

    /// A repo outside the temp folder with one of each protected path and a spec file in
    /// `target`.
    fn protected_repo(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sandbox-tests")
            .join(format!("protected-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in [
            "a",
            ".git/hooks",
            ".connor-state/threads",
            ".connor-cache/scip/rust",
            ".connor-cache/evidence",
            "target",
            ".connor",
        ] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for file in [
            "connor-api.json",
            ".connor/settings.local.jsonc",
            "a/.connor.jsonc",
            "a/.connor.md",
            "target/.connor.jsonc",
            ".connor-cache/scip/rust/k.scip",
        ] {
            std::fs::write(dir.join(file), "{}").unwrap();
        }
        dir.canonicalize().unwrap()
    }

    #[test]
    fn seatbelt_denies_protected_paths_in_a_writable_scope() {
        if !cfg!(target_os = "macos") {
            return;
        }
        if Sandbox::detect() != Sandbox::Seatbelt {
            crate::scope::test_skip::skipped("no seatbelt");
            return;
        }
        let root = protected_repo("seatbelt");
        let policy = policy(&root, std::slice::from_ref(&root));
        let try_write = |target: &str| {
            let script = format!("mkdir -p \"$(dirname '{target}')\" && echo x > '{target}'");
            let argv = Sandbox::Seatbelt.wrap(&["sh".into(), "-c".into(), script], &policy);
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success()
        };
        for denied in [
            "a/.connor.jsonc",
            "a/.connor.md",
            "new/deep/.connor.jsonc",
            ".git/hooks/pre-commit",
            ".git/config",
            ".connor-state/threads/t.jsonl",
            "connor-api.json",
            ".connor/settings.local.jsonc",
            ".connor-cache/scip/rust/k.scip",
            ".connor-cache/scip/rust/planted.scip",
            ".connor-cache/scip/ts-root/k.scip",
            ".connor-cache/evidence/key",
        ] {
            assert!(!try_write(denied), "{denied} was written");
        }
        assert_eq!(
            std::fs::read_to_string(root.join(".connor-cache/scip/rust/k.scip")).unwrap(),
            "{}"
        );
        assert!(!root.join("new/deep/.connor.jsonc").exists());
        for allowed in ["a/ok.rs", "target/tests/.connor.jsonc"] {
            assert!(try_write(allowed), "{allowed} was refused");
        }
    }

    /// The session data is out of reach also when a writable folder holds the home folder.
    #[test]
    fn a_sandboxed_command_cannot_write_the_session_data() {
        let sandbox = Sandbox::detect();
        if sandbox == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = crate::scope::TestRepo::new("sandbox-sessions").canonical();
        let data = UserState::ensure(&root).unwrap();
        let home = crate::scope::TestRepo::home_of(&root).unwrap();
        let policy = policy(&root, std::slice::from_ref(&home));
        let write = |path: PathBuf| {
            let argv = sandbox.wrap(&["touch".into(), path.display().to_string()], &policy);
            std::process::Command::new(&argv[0])
                .args(&argv[1..])
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(write(home.join("ok")));
        assert!(!write(data.join("planted.jsonl")));
        assert!(!write(home.join(".connor/repos/planted")));
    }

    #[test]
    fn seatbelt_allows_only_listed_dirs() {
        if !cfg!(target_os = "macos") {
            return;
        }
        if Sandbox::detect() != Sandbox::Seatbelt {
            crate::scope::test_skip::skipped("no seatbelt");
            return;
        }
        let base = crate::scope::TestRepo::new("sandbox");
        std::fs::create_dir_all(base.join("in")).unwrap();
        std::fs::create_dir_all(base.join("out")).unwrap();
        let script = format!(
            "echo ok > '{0}/in/a' && echo ok > '{0}/out/b'",
            base.display()
        );
        let argv = Sandbox::Seatbelt.wrap(
            &["sh".to_string(), "-c".to_string(), script],
            &policy(Path::new("/nonexistent/repo"), &[base.join("in")]),
        );
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(base.join("in/a").exists());
        assert!(!base.join("out/b").exists());
        assert!(Sandbox::Seatbelt.blocked_write(&String::from_utf8_lossy(&out.stderr)));
    }
}
