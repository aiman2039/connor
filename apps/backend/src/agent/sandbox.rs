//! OS sandbox for agent commands: reads anywhere, writes only to listed folders.
//!
//! - macOS: Seatbelt (`sandbox-exec`) with a deny-by-default write policy.
//! - Linux: bubblewrap (`bwrap`): the filesystem is mounted read-only and only the
//!   writable folders are bound read-write.
//! - Neither available: commands run unsandboxed and the caller says so.

use std::path::{Path, PathBuf};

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
        {
            Self::Bubblewrap
        } else {
            Self::None
        }
    }

    /// The argv that runs `argv` inside the sandbox. Writable folders that do not exist
    /// are skipped; symlinks are resolved so the policy matches the real paths.
    pub fn wrap(self, argv: &[String], writable: &[PathBuf]) -> Vec<String> {
        let dirs: Vec<String> = writable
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
                    Self::seatbelt_profile(&dirs),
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

    fn seatbelt_profile(dirs: &[String]) -> String {
        let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let mut allowed: Vec<String> = dirs
            .iter()
            .map(|d| format!("(subpath {})", quote(d)))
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
            "(version 1)(allow default)(deny file-write*)(allow file-write* {})",
            allowed.join(" ")
        )
    }

    /// True when command output shows a write the sandbox refused.
    pub fn blocked_write(output: &str) -> bool {
        output.contains("Operation not permitted") || output.contains("Read-only file system")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_quotes_paths_and_denies_by_default() {
        let profile = Sandbox::seatbelt_profile(&["/tmp/a \"b\"".to_string()]);
        assert!(profile.starts_with("(version 1)(allow default)(deny file-write*)(allow file-write* (subpath \"/tmp/a \\\"b\\\"\")"), "{profile}");
        assert!(profile.contains("(literal \"/dev/null\")"));
    }

    #[test]
    fn bubblewrap_binds_writable_dirs_read_write() {
        let dir = std::env::temp_dir();
        let argv = Sandbox::Bubblewrap.wrap(
            &["ls".to_string()],
            &[dir.clone(), PathBuf::from("/nonexistent/x")],
        );
        let real = dir.canonicalize().unwrap().display().to_string();
        assert_eq!(&argv[..3], ["bwrap", "--ro-bind", "/"]);
        assert!(
            argv.windows(3)
                .any(|w| w == ["--bind", real.as_str(), real.as_str()])
        );
        assert!(!argv.iter().any(|a| a.contains("nonexistent")));
        assert_eq!(&argv[argv.len() - 2..], ["--", "ls"]);
        assert_eq!(Sandbox::None.wrap(&["ls".to_string()], &[dir]), ["ls"]);
    }

    #[test]
    fn seatbelt_allows_only_listed_dirs() {
        if Sandbox::detect() != Sandbox::Seatbelt {
            eprintln!("skipped: no seatbelt");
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
            &[base.join("in")],
        );
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(base.join("in/a").exists());
        assert!(!base.join("out/b").exists());
        assert!(Sandbox::blocked_write(&String::from_utf8_lossy(
            &out.stderr
        )));
    }
}
