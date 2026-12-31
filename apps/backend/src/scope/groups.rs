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
    };
    struct Entry {
        pid: u32,
        owner: PathBuf,
        monitor: Option<Child>,
    }
    static GROUPS: Mutex<BTreeMap<u64, Entry>> = Mutex::new(BTreeMap::new());
    static NEXT: AtomicU64 = AtomicU64::new(1);

    // Normal completion writes a line for immediate cleanup. EOF means Connor
    // exited. Give the group one second to handle TERM before escalation.
    const WATCH: &str = "trap '' TERM HUP INT; if ! IFS= read -r line; then kill -TERM 0; /bin/sleep 1; fi; kill -KILL 0";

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
            .ok();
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

    fn signal(pid: u32, signal: &str) -> bool {
        Command::new("/bin/kill")
            .env_clear()
            .args([signal, "--", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    pub(super) fn finish(key: u64) {
        let entry = GROUPS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
        let Some(mut entry) = entry else { return };
        if let Some(mut child) = entry.monitor.take() {
            if let Some(mut pipe) = child.stdin.take() {
                let _ = pipe.write_all(b"stop\n");
            }
            let _ = std::thread::Builder::new()
                .name("group-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        } else {
            signal(entry.pid, "-KILL");
        }
    }

    pub(in crate::scope) fn shutdown() {
        let mut entries =
            std::mem::take(&mut *GROUPS.lock().unwrap_or_else(PoisonError::into_inner));
        if entries.is_empty() {
            return;
        }
        for entry in entries.values_mut() {
            if let Some(child) = &mut entry.monitor {
                drop(child.stdin.take());
            } else {
                signal(entry.pid, "-TERM");
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1100));
        for entry in entries.values_mut() {
            if let Some(child) = &mut entry.monitor {
                let _ = child.try_wait();
            } else {
                signal(entry.pid, "-KILL");
            }
            if signal(entry.pid, "-0") {
                let _ = writeln!(
                    std::io::stderr(),
                    "Connor: group {} still present after shutdown ({})",
                    entry.pid,
                    entry.owner.display()
                );
            }
        }
    }
}
