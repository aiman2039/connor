//! Commands that go on in the background while their caller does other work.
//!
//! Each runs in its own process group, without a time limit, and keeps the end of its
//! output. Dropping [`ProcessJobs`] kills them all.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio::task::AbortHandle;

use super::{Drive, GroupKiller, ProcessError, ProcessHelpers, Tail};

/// Runs at most this many commands at the same time.
const MAX_JOBS: usize = 8;
/// Keeps the output of this many commands whose end was told.
const KEEP_ENDED: usize = 8;

/// Runs once when the command ended; what it returns goes to the end of the output.
pub type JobEnd = Box<dyn FnOnce(&str) -> String + Send>;

pub struct JobRequest {
    /// What the frontends call it.
    pub name: String,
    /// Program and arguments; never empty.
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Environment variables set for the command, on top of Connor's own.
    pub env: Vec<(String, String)>,
    pub max_bytes: usize,
    pub at_end: JobEnd,
}

/// One command as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobView {
    pub id: String,
    pub name: String,
    /// `None` while it runs: "exit 0", "stopped".
    pub ended: Option<String>,
    /// The end of what it wrote.
    pub output: String,
}

struct Job {
    name: String,
    output: Arc<Mutex<Tail>>,
    ended: Option<String>,
    /// Its end was told to the one who started it.
    told: bool,
    task: AbortHandle,
}

#[derive(Default)]
struct Shared {
    jobs: Mutex<BTreeMap<usize, Job>>,
    news: Notify,
}

impl Shared {
    fn jobs(&self) -> MutexGuard<'_, BTreeMap<usize, Job>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self, at: usize, how: String) {
        if let Some(job) = self.jobs().get_mut(&at)
            && job.ended.is_none()
        {
            job.ended = Some(how);
        }
        self.news.notify_one();
    }
}

/// The background commands of one owner.
#[derive(Default)]
pub struct ProcessJobs {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for ProcessJobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.running()).finish()
    }
}

impl ProcessJobs {
    /// Starts a command; returns its id at once.
    pub fn start(&self, request: JobRequest) -> Result<String, ProcessError> {
        let refuse = |text: String| ProcessError::Spawn {
            source: std::io::Error::other(text),
        };
        if self.running().len() >= MAX_JOBS {
            return Err(refuse(format!(
                "{MAX_JOBS} commands run in the background already; stop one first"
            )));
        }
        let mut child = ProcessHelpers::spawn(&request.argv, &request.cwd, &request.env, false)?;
        let mut group = GroupKiller::track(child.id(), &request.cwd);
        let output = Arc::new(Mutex::new(Tail::new(request.max_bytes)));
        let mut jobs = self.shared.jobs();
        let over: Vec<usize> = jobs
            .iter()
            .rev()
            .filter(|(_, job)| job.ended.is_some() && job.told)
            .skip(KEEP_ENDED)
            .map(|(at, _)| *at)
            .collect();
        jobs.retain(|at, _| !over.contains(at));
        let at = jobs.last_key_value().map_or(1, |(at, _)| at + 1);
        let (shared, tail, at_end) = (
            Arc::clone(&self.shared),
            Arc::clone(&output),
            request.at_end,
        );
        let task = tokio::spawn(async move {
            let status = ProcessHelpers::drive(Drive {
                child: &mut child,
                stdin: None,
                out: &tail,
                err: &tail,
                group: &mut group,
            })
            .await;
            let more = at_end(&Tail::text(&tail));
            Tail::lock(&tail).push(more.as_bytes());
            shared.end(at, Self::how(status));
        });
        let job = Job {
            name: request.name,
            output,
            ended: None,
            told: false,
            task: task.abort_handle(),
        };
        jobs.insert(at, job);
        Ok(Self::id(at))
    }

    fn how(status: Result<ExitStatus, ProcessError>) -> String {
        match status {
            Ok(status) => status
                .code()
                .map_or("ended by a signal".to_string(), |code| {
                    format!("exit {code}")
                }),
            Err(err) => format!("failed: {err}"),
        }
    }

    fn id(at: usize) -> String {
        format!("bg{at}")
    }

    fn view((at, job): (&usize, &Job)) -> JobView {
        JobView {
            id: Self::id(*at),
            name: job.name.clone(),
            ended: job.ended.clone(),
            output: Tail::text(&job.output),
        }
    }

    pub fn running(&self) -> Vec<JobView> {
        let jobs = self.shared.jobs();
        jobs.iter()
            .filter(|(_, job)| job.ended.is_none())
            .map(Self::view)
            .collect()
    }

    /// The command `id`. Its end counts as told.
    pub fn look(&self, id: &str) -> Option<JobView> {
        let mut jobs = self.shared.jobs();
        let entry = jobs.iter_mut().find(|(at, _)| Self::id(**at) == id)?;
        entry.1.told |= entry.1.ended.is_some();
        Some(Self::view((entry.0, entry.1)))
    }

    /// The commands that ended and whose end was not told yet; it is now.
    pub fn take_ended(&self) -> Vec<JobView> {
        let mut jobs = self.shared.jobs();
        jobs.iter_mut()
            .filter(|(_, job)| job.ended.is_some() && !job.told)
            .map(|(at, job)| {
                job.told = true;
                Self::view((at, job))
            })
            .collect()
    }

    /// Whether [`Self::take_ended`] has something.
    pub fn has_ended(&self) -> bool {
        let jobs = self.shared.jobs();
        jobs.values().any(|job| job.ended.is_some() && !job.told)
    }

    /// Kills the command `id` with its whole group. `false`: it does not run.
    pub fn stop(&self, id: &str) -> bool {
        let mut jobs = self.shared.jobs();
        let job = jobs
            .iter_mut()
            .find(|(at, job)| Self::id(**at) == id && job.ended.is_none());
        let Some((_, job)) = job else {
            return false;
        };
        // Dropping the task drops the group's killer.
        job.task.abort();
        job.ended = Some("stopped".to_string());
        job.told = true;
        true
    }

    /// Kills all; returns what ran.
    pub fn stop_all(&self) -> Vec<JobView> {
        let running = self.running();
        for job in &running {
            self.stop(&job.id);
        }
        running
    }

    /// Returns when a command ended since the last call.
    pub async fn news(&self) {
        self.shared.news.notified().await;
    }
}

impl Drop for ProcessJobs {
    fn drop(&mut self) {
        self.stop_all();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::*;

    fn sh(dir: &Path, script: &str) -> JobRequest {
        JobRequest {
            name: script.to_string(),
            argv: ["sh", "-c", script].map(str::to_string).to_vec(),
            cwd: dir.to_path_buf(),
            env: Vec::new(),
            max_bytes: 1000,
            at_end: Box::new(|_| "[end]".to_string()),
        }
    }

    /// Waits (at most 10 s) until `done` holds.
    async fn until(done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it did not come to that");
    }

    #[tokio::test]
    async fn a_command_shows_its_output_while_it_runs_and_tells_its_end_once() {
        let dir = crate::scope::TestRepo::new("jobs-output");
        let jobs = ProcessJobs::default();
        let script = "echo one; while [ ! -e go ]; do sleep 0.05; done; echo two; exit 3";
        let id = jobs.start(sh(&dir, script)).unwrap();
        assert_eq!(id, "bg1");
        until(|| jobs.look(&id).unwrap().output == "one\n").await;
        assert!(jobs.look(&id).unwrap().ended.is_none() && !jobs.has_ended());
        std::fs::write(dir.join("go"), "").unwrap();
        jobs.news().await;
        assert!(jobs.running().is_empty() && jobs.has_ended());
        let ended = jobs.take_ended();
        assert_eq!(ended[0].ended.as_deref(), Some("exit 3"));
        assert_eq!(ended[0].output, "one\ntwo\n[end]");
        assert!(jobs.take_ended().is_empty());
    }

    #[tokio::test]
    async fn only_the_last_ended_commands_are_kept() {
        let dir = crate::scope::TestRepo::new("jobs-kept");
        let jobs = ProcessJobs::default();
        for _ in 0..KEEP_ENDED + 3 {
            let id = jobs.start(sh(&dir, "true")).unwrap();
            until(|| jobs.look(&id).unwrap().ended.is_some()).await;
        }
        let last = jobs.start(sh(&dir, "true")).unwrap();
        assert_eq!(
            last,
            format!("bg{}", KEEP_ENDED + 4),
            "an id is not used again"
        );
        assert!(jobs.look("bg3").is_none() && jobs.look("bg4").is_some());
    }

    #[tokio::test]
    async fn a_stop_or_a_drop_kills_the_whole_group() {
        let dir = crate::scope::TestRepo::new("jobs-stop");
        let jobs = ProcessJobs::default();
        let script = |file: &str| format!("sleep 60 & echo $! > {file}; wait");
        let first = jobs.start(sh(&dir, &script("a"))).unwrap();
        jobs.start(sh(&dir, &script("b"))).unwrap();
        let written = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        until(|| written("a").ends_with('\n') && written("b").ends_with('\n')).await;
        let dead = |file: &str| {
            let mut kill = std::process::Command::new("kill");
            let kill = kill.args(["-0", written(file).trim()]);
            !kill
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        assert!(jobs.stop(&first) && !jobs.stop(&first));
        until(|| dead("a")).await;
        assert!(!dead("b") && !jobs.has_ended(), "a stop is no news");
        drop(jobs);
        until(|| dead("b")).await;
    }
}
