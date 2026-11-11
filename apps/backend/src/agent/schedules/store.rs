//! `.connor-state/schedules.json`: the schedules and which threads they started. Every
//! change is a read-modify-write under a file lock (`.connor-state/schedules.lock`), so
//! `connor schedule`, the TUI and `connor serve` can change it at the same time.

use std::fs::File;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    Schedule, ScheduleClock, ScheduleError, ScheduleInput, ScheduleOutcome, ScheduledRun, Timer,
};
use crate::agent::{CLI_PROVIDER_PREFIX, ThreadSummary};
use crate::scope::{AtomicFile, ScopeHelpers};

/// The schedules file, repo-relative.
pub const SCHEDULES_FILE: &str = ".connor-state/schedules.json";
const LOCK_FILE: &str = ".connor-state/schedules.lock";
/// Most thread marks kept; the oldest go first.
const MAX_MARKS: usize = 1_000;
const MAX_NAME_CHARS: usize = 80;
const MAX_PROMPT_CHARS: usize = 20_000;

/// The whole file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScheduleBook {
    #[serde(default)]
    pub schedules: Vec<Schedule>,
    /// Each thread a schedule started, oldest first: the "scheduled" mark of thread lists
    /// and Fleet. Kept when the schedule is deleted.
    #[serde(default)]
    pub marks: Vec<ScheduleMark>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleMark {
    pub thread: String,
    /// The schedule's name when it started the thread.
    pub schedule: String,
}

impl ScheduleBook {
    /// The schedule with this id, or else this name.
    fn find_mut(&mut self, key: &str) -> Result<&mut Schedule, ScheduleError> {
        let key = key.trim();
        let index = self
            .schedules
            .iter()
            .position(|s| s.id == key)
            .or_else(|| self.schedules.iter().position(|s| s.name == key))
            .ok_or_else(|| ScheduleError::NotFound {
                key: key.to_string(),
            })?;
        self.schedules
            .get_mut(index)
            .ok_or_else(|| ScheduleError::NotFound {
                key: key.to_string(),
            })
    }

    /// Notes a thread a schedule started.
    pub fn mark(&mut self, thread: &str, schedule: &str) {
        self.marks.push(ScheduleMark {
            thread: thread.to_string(),
            schedule: schedule.to_string(),
        });
        let extra = self.marks.len().saturating_sub(MAX_MARKS);
        self.marks.drain(..extra);
    }
}

/// The checked fields of a [`ScheduleInput`].
struct Checked {
    name: String,
    scope: String,
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
    timer: Timer,
}

pub struct ScheduleStore {
    root: PathBuf,
}

impl ScheduleStore {
    /// The store of the repo (main checkout) at `root`.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    fn path(&self) -> PathBuf {
        self.root.join(SCHEDULES_FILE)
    }

    fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ScheduleError {
        let path = path.display().to_string();
        move |source| ScheduleError::Io { path, source }
    }

    /// The file as saved; no file = no schedules. Writes replace the file whole, so a
    /// read without the lock sees one version or the other.
    pub fn load(&self) -> Result<ScheduleBook, ScheduleError> {
        let path = self.path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ScheduleBook::default());
            }
            Err(err) => return Err(Self::io(&path)(err)),
        };
        serde_json::from_str(&text).map_err(|err| ScheduleError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })
    }

    pub fn list(&self) -> Result<Vec<Schedule>, ScheduleError> {
        Ok(self.load()?.schedules)
    }

    /// Reads, changes and saves the file under its lock. Nothing is saved when `change`
    /// fails. Do not hold it across an `.await`.
    pub fn update<T>(
        &self,
        change: impl FnOnce(&mut ScheduleBook) -> Result<T, ScheduleError>,
    ) -> Result<T, ScheduleError> {
        let lock_path = self.root.join(LOCK_FILE);
        if let Some(dir) = lock_path.parent() {
            std::fs::create_dir_all(dir).map_err(Self::io(dir))?;
        }
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(Self::io(&lock_path))?;
        lock.lock().map_err(Self::io(&lock_path))?;
        let mut book = self.load()?;
        let out = change(&mut book)?;
        let path = self.path();
        let text = serde_json::to_string_pretty(&book).map_err(|err| ScheduleError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        AtomicFile::write(&path, text.as_bytes()).map_err(Self::io(&path))?;
        drop(lock);
        Ok(out)
    }

    /// Adds a schedule; it first comes due one timer step after `clock.now_ms`.
    pub fn add(
        &self,
        input: &ScheduleInput,
        clock: &ScheduleClock,
    ) -> Result<Schedule, ScheduleError> {
        let checked = self.check(input)?;
        self.update(|book| {
            Self::unique_name(book, &checked.name, None)?;
            let Checked {
                name,
                scope,
                prompt,
                provider,
                model,
                timer,
            } = checked;
            let schedule = Schedule {
                id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
                name,
                scope,
                prompt,
                provider,
                model,
                timer,
                paused: false,
                created_ms: clock.now_ms,
                next_ms: timer.next_after(clock.now_ms, &clock.tz),
                runs: Vec::new(),
                last: None,
                missed: 0,
            };
            book.schedules.push(schedule.clone());
            Ok(schedule)
        })
    }

    /// Replaces the user's fields of the schedule `key` (id or name). A new timer counts
    /// its next time from now; runs and outcomes stay.
    pub fn edit(
        &self,
        key: &str,
        input: &ScheduleInput,
        clock: &ScheduleClock,
    ) -> Result<Schedule, ScheduleError> {
        let checked = self.check(input)?;
        self.update(|book| {
            let id = book.find_mut(key)?.id.clone();
            Self::unique_name(book, &checked.name, Some(&id))?;
            let Checked {
                name,
                scope,
                prompt,
                provider,
                model,
                timer,
            } = checked;
            let schedule = book.find_mut(&id)?;
            if schedule.timer != timer {
                schedule.next_ms = timer.next_after(clock.now_ms, &clock.tz);
            }
            schedule.name = name;
            schedule.scope = scope;
            schedule.prompt = prompt;
            schedule.provider = provider;
            schedule.model = model;
            schedule.timer = timer;
            Ok(schedule.clone())
        })
    }

    /// Pauses or resumes `key`. Resuming counts the next time from now, so the times
    /// missed while paused never run.
    pub fn set_paused(
        &self,
        key: &str,
        paused: bool,
        clock: &ScheduleClock,
    ) -> Result<Schedule, ScheduleError> {
        self.update(|book| {
            let schedule = book.find_mut(key)?;
            if schedule.paused && !paused {
                schedule.next_ms = schedule.timer.next_after(clock.now_ms, &clock.tz);
            }
            schedule.paused = paused;
            Ok(schedule.clone())
        })
    }

    /// Deletes `key`. Its threads stay, and so does their mark.
    pub fn remove(&self, key: &str) -> Result<Schedule, ScheduleError> {
        self.update(|book| {
            let id = book.find_mut(key)?.id.clone();
            let index = book
                .schedules
                .iter()
                .position(|s| s.id == id)
                .ok_or_else(|| ScheduleError::NotFound {
                    key: key.to_string(),
                })?;
            Ok(book.schedules.remove(index))
        })
    }

    /// Notes the thread a due run started.
    pub fn record_start(&self, id: &str, thread: &str, at_ms: u64) -> Result<(), ScheduleError> {
        self.update(|book| {
            let Ok(schedule) = book.find_mut(id) else {
                // Deleted while its thread started: the thread keeps its mark.
                return Ok(());
            };
            schedule.runs.push(ScheduledRun {
                thread: thread.to_string(),
                at_ms,
            });
            schedule.last = Some(ScheduleOutcome {
                at_ms,
                kind: super::OutcomeKind::Started,
                detail: String::new(),
                thread: Some(thread.to_string()),
            });
            let name = schedule.name.clone();
            book.mark(thread, &name);
            Ok(())
        })
    }

    /// Notes a due run that could not start.
    pub fn record_failure(&self, id: &str, reason: &str, at_ms: u64) -> Result<(), ScheduleError> {
        self.update(|book| {
            if let Ok(schedule) = book.find_mut(id) {
                schedule.last = Some(ScheduleOutcome {
                    at_ms,
                    kind: super::OutcomeKind::Failed,
                    detail: reason.to_string(),
                    thread: None,
                });
            }
            Ok(())
        })
    }

    /// Sets `scheduled` (the schedule's name) on each row a schedule started. A file that
    /// cannot be read marks nothing.
    pub fn mark_rows(&self, rows: &mut [ThreadSummary]) {
        let Ok(book) = self.load() else {
            return;
        };
        if book.marks.is_empty() {
            return;
        }
        let marks: std::collections::BTreeMap<&str, &str> = book
            .marks
            .iter()
            .map(|m| (m.thread.as_str(), m.schedule.as_str()))
            .collect();
        for row in rows {
            row.scheduled = marks.get(row.header.id.as_str()).map(|s| (*s).to_string());
        }
    }

    fn unique_name(
        book: &ScheduleBook,
        name: &str,
        except: Option<&str>,
    ) -> Result<(), ScheduleError> {
        if book
            .schedules
            .iter()
            .any(|s| s.name == name && Some(s.id.as_str()) != except)
        {
            return Err(ScheduleError::Invalid {
                reason: format!("a schedule named `{name}` exists; pick another name"),
            });
        }
        Ok(())
    }

    fn check(&self, input: &ScheduleInput) -> Result<Checked, ScheduleError> {
        let ScheduleInput {
            name,
            scope,
            prompt,
            provider,
            model,
            timer,
        } = input;
        let invalid = |reason: String| ScheduleError::Invalid { reason };
        let name = name.trim().to_string();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(invalid(format!(
                "a schedule needs a name of 1 to {MAX_NAME_CHARS} characters"
            )));
        }
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() || prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(invalid(format!(
                "a schedule needs a prompt of 1 to {MAX_PROMPT_CHARS} characters"
            )));
        }
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        ScopeHelpers::check_folder_in_repo(&self.root, &scope)
            .map_err(|err| invalid(err.to_string()))?;
        if !self.root.join(&scope).is_dir() {
            return Err(invalid(format!(
                "scope `{scope}` is not a folder in the repo"
            )));
        }
        let field = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let provider = field(provider);
        if provider
            .as_deref()
            .is_some_and(|p| p.starts_with(CLI_PROVIDER_PREFIX))
        {
            return Err(invalid(
                "a schedule needs an API provider: a CLI instance reports no tokens, so the cost cap cannot hold it".to_string(),
            ));
        }
        Ok(Checked {
            name,
            scope,
            prompt,
            provider,
            model: field(model),
            timer: Timer::parse(timer).map_err(invalid)?,
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::OutcomeKind;
    use super::*;
    use jiff::tz::TimeZone;

    pub(in crate::agent::schedules) fn input(name: &str, timer: &str) -> ScheduleInput {
        ScheduleInput {
            name: name.to_string(),
            scope: "a".to_string(),
            prompt: "check the build".to_string(),
            provider: None,
            model: None,
            timer: timer.to_string(),
        }
    }

    pub(in crate::agent::schedules) fn clock(now_ms: u64) -> ScheduleClock {
        ScheduleClock {
            now_ms,
            tz: TimeZone::UTC,
        }
    }

    pub(in crate::agent::schedules) fn repo() -> crate::scope::TestRepo {
        let repo = crate::scope::TestRepo::new("schedules");
        std::fs::create_dir_all(repo.join("a")).unwrap();
        repo
    }

    #[test]
    fn add_edit_pause_and_remove_keep_the_file_in_state() {
        let repo = repo();
        let store = ScheduleStore::new(&repo);
        let now = super::super::timer::tests::at(10, 0);
        let added = store
            .add(&input("nightly", "daily 02:00"), &clock(now))
            .unwrap();
        assert_eq!(
            added.next_ms,
            super::super::timer::tests::at(2, 0) + 24 * 3_600_000
        );
        assert!(repo.join(SCHEDULES_FILE).is_file());
        assert!(
            store
                .add(&input("nightly", "every 1h"), &clock(now))
                .unwrap_err()
                .to_string()
                .contains("exists")
        );

        let edited = store
            .edit("nightly", &input("hourly", "every 1h"), &clock(now))
            .unwrap();
        assert_eq!(edited.id, added.id);
        assert_eq!(
            edited.next_ms,
            now + 3_600_000,
            "a new timer counts from now"
        );

        let paused = store.set_paused(&added.id, true, &clock(now)).unwrap();
        assert!(paused.paused);
        let later = now + 5 * 3_600_000;
        let resumed = store.set_paused("hourly", false, &clock(later)).unwrap();
        assert_eq!(
            resumed.next_ms,
            later + 3_600_000,
            "the paused hours never run"
        );

        store.record_start(&added.id, "t1", later).unwrap();
        assert_eq!(
            store.list().unwrap()[0].last.as_ref().unwrap().kind,
            OutcomeKind::Started
        );
        let removed = store.remove("hourly").unwrap();
        assert_eq!(removed.id, added.id);
        assert!(store.list().unwrap().is_empty());
        assert_eq!(
            store.load().unwrap().marks.len(),
            1,
            "the thread keeps its mark"
        );
        assert!(matches!(
            store.remove("hourly"),
            Err(ScheduleError::NotFound { .. })
        ));
    }

    #[test]
    fn bad_input_is_refused_and_nothing_is_saved() {
        let repo = repo();
        let store = ScheduleStore::new(&repo);
        let now = clock(1_000);
        let mut cli = input("x", "every 1h");
        cli.provider = Some("cli:claude".to_string());
        assert!(
            store
                .add(&cli, &now)
                .unwrap_err()
                .to_string()
                .contains("CLI instance")
        );
        let mut outside = input("x", "every 1h");
        outside.scope = "../elsewhere".to_string();
        assert!(store.add(&outside, &now).is_err());
        let mut missing = input("x", "every 1h");
        missing.scope = "nope".to_string();
        assert!(store.add(&missing, &now).is_err());
        assert!(store.add(&input("x", "every 1m"), &now).is_err());
        assert!(store.add(&input(" ", "every 1h"), &now).is_err());
        assert!(!repo.join(SCHEDULES_FILE).exists());
    }
}
