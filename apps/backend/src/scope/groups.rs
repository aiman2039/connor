//! Each Unix group has a monitor inside it. Its private pipe closes even on
//! SIGKILL. Signalling group zero from inside the group avoids stale PID kills.
use std::path::Path;

pub(crate) struct GroupKiller {
    #[cfg(unix)]
    key: Option<u64>,
}

impl GroupKiller {
    pub(crate) fn track(pid: Option<u32>, owner: &Path) -> Self {
        #[cfg(unix)]
        return Self {
            key: pid.and_then(|pid| unix::register(pid, owner)),
        };
        #[cfg(not(unix))]
        {
            let _ = (pid, owner);
            Self {}
        }
    }

    pub(crate) fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(key) = self.key.take() {
            unix::finish(key);
        }
    }
}

impl Drop for GroupKiller {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(unix)]
pub(super) mod unix {
    use std::{
        collections::BTreeMap,
        io::Write,
        os::unix::process::CommandExt,
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };
    struct Entry {
        pid: u32,
        owner: PathBuf,
        monitor: Child,
    }
    static GROUPS: Mutex<BTreeMap<u64, Entry>> = Mutex::new(BTreeMap::new());
    static NEXT: AtomicU64 = AtomicU64::new(1);

    /// Longest wait of `finish` for the monitor, which ends with its group.
    const END_LIMIT: Duration = Duration::from_millis(500);
    /// Longest wait of `shutdown`: the monitors send KILL one second after TERM.
    const SHUTDOWN_LIMIT: Duration = Duration::from_millis(1500);
    const POLL: Duration = Duration::from_millis(2);

    // Normal completion writes a line for immediate cleanup. EOF means Connor
    // exited. Give the group one second to handle TERM before escalation.
    const WATCH: &str = "trap '' TERM HUP INT; if ! IFS= read -r line; then kill -TERM 0; /bin/sleep 1; fi; kill -KILL 0";

    /// `None` when no monitor can join the group. Nothing then holds the group's number, so
    /// nothing signals it later: the number could belong to another group by then.
    pub(super) fn register(pid: u32, owner: &Path) -> Option<u64> {
        let group = i32::try_from(pid).ok().filter(|p| *p > 1)?;
        let monitor = Command::new("/bin/sh")
            .env_clear()
            .args(["-c", WATCH])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(group)
            .spawn()
            .inspect_err(|err| tracing::debug!("no monitor for process group {pid}: {err}"))
            .ok()?;
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                key,
                Entry {
                    pid,
                    owner: owner.to_owned(),
                    monitor,
                },
            );
        Some(key)
    }

    impl Entry {
        /// Sends KILL to the group. The monitor is a member and our child, so until it is
        /// waited for, also when it is dead, the system gives the group's number to no other
        /// process or group. Call this only before a wait that found it ended.
        fn kill_group(&self) {
            let _ = Command::new("/bin/kill")
                .env_clear()
                .args(["-KILL", "--", &format!("-{}", self.pid)])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }

        /// Ends the group and waits for its monitor: when that one is gone, each member has
        /// got its KILL. After [`END_LIMIT`] a thread waits on.
        fn finish(mut self) {
            let pipe = self.monitor.stdin.take();
            let told = pipe.is_some_and(|mut pipe| pipe.write_all(b"stop\n").is_ok());
            if !told {
                self.kill_group();
            }
            let deadline = Instant::now() + END_LIMIT;
            while let Ok(None) = self.monitor.try_wait() {
                if Instant::now() >= deadline {
                    // It is stopped or very slow.
                    self.kill_group();
                    let _ = std::thread::Builder::new()
                        .name("group-reaper".into())
                        .spawn(move || self.monitor.wait());
                    return;
                }
                std::thread::sleep(POLL);
            }
        }

        /// A member of the group still runs, in a listing of [`processes`]. The monitor and
        /// its `sleep` do not count, and a zombie is dead.
        fn runs(&self, processes: &[Process]) -> bool {
            let monitor = self.monitor.id();
            processes.iter().any(|process| {
                process.group == self.pid
                    && !process.zombie
                    && process.pid != monitor
                    && process.parent != monitor
            })
        }
    }

    struct Process {
        pid: u32,
        parent: u32,
        group: u32,
        zombie: bool,
    }

    /// The processes of the machine; `None` when `ps` does not say.
    fn processes() -> Option<Vec<Process>> {
        let out = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,pgid=,stat="])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let parse = |line: &str| {
            let mut fields = line.split_whitespace();
            let mut number = || fields.next()?.parse().ok();
            let (pid, parent, group) = (number()?, number()?, number()?);
            Some(Process {
                pid,
                parent,
                group,
                zombie: fields.next()?.starts_with('Z'),
            })
        };
        Some(text.lines().filter_map(parse).collect())
    }

    pub(super) fn finish(key: u64) {
        let entry = GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        if let Some(entry) = entry {
            entry.finish();
        }
    }

    pub(in crate::scope) fn shutdown() {
        let entries = std::mem::take(&mut *GROUPS.lock().unwrap_or_else(PoisonError::into_inner));
        for entry in end(entries.into_values().collect()) {
            let _ = writeln!(
                std::io::stderr(),
                "Connor: group {} still present after shutdown ({})",
                entry.pid,
                entry.owner.display()
            );
        }
    }

    /// Ends the groups with TERM, then KILL after one second, and returns as soon as they are
    /// gone. Gives those that still run.
    fn end(mut entries: Vec<Entry>) -> Vec<Entry> {
        // EOF: each monitor sends TERM.
        for entry in &mut entries {
            drop(entry.monitor.stdin.take());
        }
        let deadline = Instant::now() + SHUTDOWN_LIMIT;
        while !entries.is_empty() {
            let Some(processes) = processes() else {
                // Nobody can say who runs: give the monitors their time.
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                return Vec::new();
            };
            let (running, gone): (Vec<_>, Vec<_>) = entries
                .into_iter()
                .partition(|entry| entry.runs(&processes));
            // Only the monitor is left.
            gone.into_iter().for_each(Entry::finish);
            entries = running;
            if Instant::now() >= deadline {
                break;
            }
            if !entries.is_empty() {
                std::thread::sleep(10 * POLL);
            }
        }
        entries
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A group of its own that runs `script`, which must print a line when it is ready.
        fn group(script: &str) -> (Child, String, Entry) {
            let mut child = Command::new("/bin/sh")
                .args(["-c", script])
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            let out = child.stdout.take().unwrap();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut line).unwrap();
            let key = register(child.id(), Path::new("/")).unwrap();
            let entry = GROUPS.lock().unwrap().remove(&key).unwrap();
            (child, line.trim().to_string(), entry)
        }

        /// SIGKILL is sent, but the system can need a moment to end the process.
        fn ends(pid: &str) -> bool {
            (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(10));
                let all = processes().unwrap();
                !all.iter().any(|p| p.pid.to_string() == pid && !p.zombie)
            })
        }

        #[test]
        fn a_finish_waits_for_the_monitor() {
            let (mut child, grandchild, entry) = group("sleep 60 & echo $!; wait");
            let monitor = entry.monitor.id();
            entry.finish();
            let all = processes().unwrap();
            assert!(!all.iter().any(|p| p.pid == monitor), "the monitor is left");
            assert!(ends(&grandchild));
            child.wait().unwrap();
        }

        #[test]
        fn a_group_whose_monitor_is_dead_is_killed_directly() {
            let (mut child, grandchild, mut entry) = group("sleep 60 & echo $!; wait");
            let monitor = entry.monitor.id();
            entry.monitor.kill().unwrap();
            let dead = || {
                let all = processes().unwrap();
                all.iter().any(|p| p.pid == monitor && p.zombie)
            };
            assert!((0..500).any(|_| {
                std::thread::sleep(Duration::from_millis(10));
                dead()
            }));
            entry.finish();
            assert!(ends(&grandchild));
            child.wait().unwrap();
        }

        #[test]
        fn a_shutdown_ends_when_the_groups_do_and_a_zombie_does_not_count() {
            // Nobody waits for `child` until the end, so it stays as a zombie.
            let (mut child, grandchild, entry) = group("sleep 60 & echo $!; wait");
            let start = Instant::now();
            assert!(end(vec![entry]).is_empty());
            assert!(start.elapsed() < Duration::from_secs(1), "waited for KILL");
            assert!(ends(&grandchild));
            child.wait().unwrap();
        }

        #[test]
        fn a_shutdown_kills_a_group_that_ignores_term() {
            let (mut child, grandchild, entry) = group("trap '' TERM; sleep 60 & echo $!; wait");
            assert!(end(vec![entry]).is_empty());
            assert!(ends(&grandchild));
            child.wait().unwrap();
        }
    }
}
