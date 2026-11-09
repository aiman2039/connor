//! OS sandbox for agent commands: reads anywhere, writes only to listed folders.
//!
//! - macOS: Seatbelt (`sandbox-exec`) with a deny-by-default write policy.
//! - Linux: bubblewrap (`bwrap`): the filesystem is mounted read-only and only the
//!   writable folders are bound read-write.
//! - Neither available: commands run unsandboxed and the caller says so.
//!
//! A write policy also protects files that decide what Connor runs or allows: component
//! specs, `.git`, `.connor-state` and the API baseline stay read-only inside a writable
//! scope. Seatbelt denies them by path. Bubblewrap can only re-bind paths that exist, so
//! a new spec file or baseline is found by comparing [`WritePolicy::spec_files`] after
//! the command.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::api::BASELINE_FILE;
use crate::scope::META_FILE;
use crate::spec::SPEC_FILE;

/// Folders the protected-file scan does not enter: build output and dependencies.
const UNSCANNED_DIRS: [&str; 4] = ["target", "node_modules", ".git", ".connor-state"];
/// Folders in the repo where a sandboxed command may write anything, also spec-named files.
const SCRATCH_DIRS: [&str; 2] = ["target", ".connor-cache"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sandbox {
    Seatbelt,
    Bubblewrap,
    None,
}

impl Sandbox {
    /// The sandbox this machine supports. `CONNOR_SANDBOX=off` disables it.
    pub fn detect() -> Self {
        if std::env::var("CONNOR_SANDBOX").is_ok_and(|v| v == "off") {
            return Self::None;
        }
        let exists = |p: &str| Path::new(p).is_file();
        if cfg!(target_os = "macos") && exists("/usr/bin/sandbox-exec") {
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
            let works = Command::new("bwrap")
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
        let dirs: Vec<String> = policy
            .writable
            .iter()
            .filter_map(|d| d.canonicalize().ok())
            .map(|d| d.display().to_string())
            .collect();
        match self {
            Self::None => argv.to_vec(),
            Self::Seatbelt => {
                let mut out = vec![
                    "/usr/bin/sandbox-exec".to_string(),
                    "-p".to_string(),
                    Self::seatbelt_profile(&dirs, &policy.seatbelt_rules()),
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
                for path in policy.read_only_paths() {
                    out.extend(["--ro-bind".to_string(), path.clone(), path]);
                }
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
    /// error: other programs print "Operation not permitted" for their own reasons.
    pub fn blocked_write(self, output: &str) -> bool {
        match self {
            Self::Seatbelt => output.contains("Operation not permitted"),
            Self::Bubblewrap => output.contains("Read-only file system"),
            Self::None => false,
        }
    }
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
    /// when it exists.
    pub fn spec_files(&self) -> BTreeSet<PathBuf> {
        let mut files: BTreeSet<PathBuf> = ignore::WalkBuilder::new(&self.scope)
            .standard_filters(false)
            .filter_entry(|entry| {
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                !(is_dir && UNSCANNED_DIRS.iter().any(|d| entry.file_name() == *d))
            })
            .build()
            .flatten()
            .filter(|entry| entry.file_name() == META_FILE || entry.file_name() == SPEC_FILE)
            .map(ignore::DirEntry::into_path)
            .collect();
        let baseline = self.root.join(BASELINE_FILE);
        if baseline.exists() {
            files.insert(baseline);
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

    /// The protected paths that exist today, for read-only binds.
    fn read_only_paths(&self) -> Vec<String> {
        [".git", ".connor-state"]
            .into_iter()
            .map(|name| self.root.join(name))
            .chain(self.spec_files())
            .filter_map(|path| path.canonicalize().ok())
            .map(|path| path.display().to_string())
            .collect()
    }

    /// Seatbelt rules after the writable folders. The last matching rule wins, so the
    /// scratch folders come last: Connor's own tests write spec files under `target`.
    fn seatbelt_rules(&self) -> String {
        let root = self.root.display().to_string();
        let specs = format!(
            "^{}/(.*/)?({}|{})$",
            Self::regex_escape(&root),
            Self::regex_escape(META_FILE),
            Self::regex_escape(SPEC_FILE)
        );
        let path = |name: &str| Sandbox::quote(&format!("{root}/{name}"));
        let scratch: Vec<String> = SCRATCH_DIRS
            .iter()
            .map(|dir| format!("(subpath {})", path(dir)))
            .collect();
        format!(
            "(deny file-write* (regex #\"{specs}\") (subpath {}) (subpath {}) (literal {}))(allow file-write* {})",
            path(".git"),
            path(".connor-state"),
            path(BASELINE_FILE),
            scratch.join(" ")
        )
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
            "connor-api.json",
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
    }

    /// A repo outside the temp folder with one of each protected path and a spec file in
    /// `target`.
    fn protected_repo(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sandbox-tests")
            .join(format!("protected-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["a", ".git/hooks", ".connor-state/threads", "target"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        for file in [
            "connor-api.json",
            "a/.connor.jsonc",
            "a/.connor.md",
            "target/.connor.jsonc",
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
        ] {
            assert!(!try_write(denied), "{denied} was written");
        }
        assert!(!root.join("new/deep/.connor.jsonc").exists());
        for allowed in ["a/ok.rs", "target/tests/.connor.jsonc"] {
            assert!(try_write(allowed), "{allowed} was refused");
        }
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
        let base = std::env::temp_dir().join(format!("connor-sandbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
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
