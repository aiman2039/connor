//! Which processes work in a folder, and how much disk a folder takes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};

const TIMEOUT: Duration = Duration::from_mins(1);

/// A process and the folder it works in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Worker {
    pid: u32,
    name: String,
    dir: PathBuf,
}

pub(super) struct Machine;

impl Machine {
    /// The working folders of the user's processes. An error when they cannot be read: then
    /// nobody can say that a folder is free.
    pub(super) fn workers() -> Result<Vec<Worker>, String> {
        if cfg!(target_os = "linux") {
            return Self::proc_workers();
        }
        // It exits 1 when it cannot read one process, and still lists the others.
        let (text, _) = Self::run(&["lsof", "-w", "-d", "cwd", "-Fpcn"])?;
        let workers = Self::parse(&text);
        if workers.is_empty() {
            return Err("`lsof` listed no process".to_string());
        }
        Ok(workers)
    }

    fn proc_workers() -> Result<Vec<Worker>, String> {
        let entries = std::fs::read_dir("/proc").map_err(|err| format!("/proc: {err}"))?;
        Ok(entries
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let dir = std::fs::read_link(entry.path().join("cwd")).ok()?;
                let name = std::fs::read_to_string(entry.path().join("comm")).ok()?;
                let name = name.trim().to_string();
                Some(Worker { pid, name, dir })
            })
            .collect())
    }

    /// `lsof -F`: a `p<pid>` line, a `c<name>` line, then `n<folder>`.
    fn parse(text: &str) -> Vec<Worker> {
        let (mut pid, mut name) = (0, String::new());
        let mut workers = Vec::new();
        for line in text.lines() {
            let Some((kind, value)) = line.split_at_checked(1) else {
                continue;
            };
            match kind {
                "p" => pid = value.parse().unwrap_or(0),
                "c" => name = value.to_string(),
                "n" => workers.push(Worker {
                    pid,
                    name: name.clone(),
                    dir: PathBuf::from(value),
                }),
                _ => {}
            }
        }
        workers
    }

    /// The process that works in `dir`, for people.
    pub(super) fn worker_in(workers: &[Worker], dir: &Path) -> Option<String> {
        let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        workers
            .iter()
            .find(|worker| worker.dir.starts_with(&real))
            .map(|worker| format!("{} (pid {})", worker.name, worker.pid))
    }

    /// The lock names a process (`… (pid 24838 …`) that is gone. `false` when in doubt.
    pub(super) fn lock_is_dead(reason: &str) -> bool {
        let Some(pid) = reason.split("pid ").nth(1).and_then(|rest| {
            let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
            digits.parse::<u32>().ok().filter(|pid| *pid > 0)
        }) else {
            return false;
        };
        matches!(
            Self::run(&["ps", "-p", &pid.to_string(), "-o", "pid="]),
            Ok((text, Some(1))) if text.trim().is_empty()
        )
    }

    /// Bytes on disk of `paths` together; `None` when they cannot be measured. Files that
    /// share their blocks with others (clones) count in full.
    pub(super) fn disk(paths: &[PathBuf]) -> Option<u64> {
        if paths.is_empty() {
            return Some(0);
        }
        let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
        let mut args = vec!["du", "-sk", "--"];
        args.extend(paths.iter().map(String::as_str));
        let (text, _) = Self::run(&args).ok()?;
        let sizes: Vec<u64> = text
            .lines()
            .filter_map(|line| line.split_whitespace().next()?.parse().ok())
            .collect();
        (!sizes.is_empty()).then(|| sizes.iter().sum::<u64>() * 1024)
    }

    /// The output and the exit code.
    fn run(args: &[&str]) -> Result<(String, Option<i32>), String> {
        let argv: Vec<String> = args.iter().map(ToString::to_string).collect();
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: Path::new("/"),
            stdin: None,
            env: &[],
            timeout: TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES * 16,
        })
        .map_err(|err| format!("cannot run `{}`: {err}", args[0]))?;
        if output.dropped > 0 {
            return Err(format!("`{}` printed too much", args[0]));
        }
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok((text, output.status.code()))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn workers_are_found_by_folder() {
        let workers = Machine::parse("p12\nczsh\nfcwd\nn/a/b\np13\ncvim\nfcwd\nn/a/bc\n");
        assert_eq!(
            Machine::worker_in(&workers, Path::new("/a/b")).as_deref(),
            Some("zsh (pid 12)")
        );
        assert_eq!(Machine::worker_in(&workers, Path::new("/a/b/c")), None);
    }

    #[test]
    fn only_a_lock_of_a_process_that_is_gone_is_dead() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        assert!(Machine::lock_is_dead(&format!(
            "agent x (pid {gone} start)"
        )));
        let me = std::process::id();
        assert!(!Machine::lock_is_dead(&format!("agent x (pid {me} start)")));
        assert!(!Machine::lock_is_dead("on a USB disk"));
        assert!(!Machine::lock_is_dead(""));
    }
}
