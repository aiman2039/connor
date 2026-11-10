//! The `gh` CLI: found on `PATH` (or `CONNOR_GH`), run in the repo with no prompts. Every
//! call is one REST request through `gh api`; Connor never uses GraphQL.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::ForgeError;
use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};

const TIMEOUT: Duration = Duration::from_mins(1);

/// A `gh` program.
#[derive(Clone, Debug)]
pub struct Gh {
    program: PathBuf,
}

impl Gh {
    /// `CONNOR_GH` when set, else `gh` on `PATH`.
    pub fn detect() -> Result<Self, ForgeError> {
        if let Some(path) = std::env::var_os("CONNOR_GH").filter(|v| !v.is_empty()) {
            return Ok(Self::at(PathBuf::from(path)));
        }
        which::which("gh")
            .map(Self::at)
            .map_err(|_| ForgeError::NoGh)
    }

    pub fn at(program: PathBuf) -> Self {
        Self { program }
    }

    /// `gh api <endpoint> <args…>` in `dir`, parsed as JSON.
    pub fn api(&self, dir: &Path, endpoint: &str, args: &[&str]) -> Result<Value, ForgeError> {
        let text = self.api_text(dir, endpoint, args)?;
        serde_json::from_str(&text).map_err(|err| ForgeError::Gh {
            reason: format!("`gh api {endpoint}` gave no JSON: {err}"),
        })
    }

    /// `gh api <endpoint> <args…>` in `dir`, as text (a job log).
    pub fn api_text(
        &self,
        dir: &Path,
        endpoint: &str,
        args: &[&str],
    ) -> Result<String, ForgeError> {
        let mut argv = vec![
            self.program.display().to_string(),
            "api".to_string(),
            endpoint.to_string(),
        ];
        argv.extend(args.iter().map(ToString::to_string));
        let env = [
            ("GH_PROMPT_DISABLED".to_string(), "1".to_string()),
            ("NO_COLOR".to_string(), "1".to_string()),
            ("GH_NO_UPDATE_NOTIFIER".to_string(), "1".to_string()),
        ];
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: dir,
            stdin: None,
            env: &env,
            timeout: TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| ForgeError::Gh {
            reason: format!("cannot run gh: {err}"),
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ForgeError::Gh {
                reason: format!("`gh api {endpoint}` failed: {}", stderr.trim()),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::Gh;

    /// A fake `gh` in `dir`: `script` is the body of a `case "$2" in … esac` on the
    /// endpoint (`$2`; `$1` is `api`). Every call is appended to `dir/gh.log`.
    pub(crate) fn fake_gh(dir: &Path, cases: &str) -> Gh {
        let path = dir.join("fake-gh");
        let log = dir.join("gh.log");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\ncase \"$2\" in\n{cases}\n*) echo \"no fake for $2\" >&2; exit 1;;\nesac\n",
            log.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Gh::at(path)
    }

    #[test]
    fn api_parses_json_and_reports_failures() {
        let dir = crate::scope::TestRepo::new("gh-fake");
        let gh = fake_gh(
            &dir,
            r#"repos/o/r) echo '{"a": 1}';;
bad) echo 'boom' >&2; exit 1;;"#,
        );
        assert_eq!(gh.api(&dir, "repos/o/r", &[]).unwrap()["a"], 1);
        let err = gh.api(&dir, "bad", &[]).unwrap_err().to_string();
        assert!(err.contains("boom"), "{err}");
    }
}
