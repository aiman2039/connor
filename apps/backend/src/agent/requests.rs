//! Change requests: an agent asks for a change in another component instead of editing
//! across the boundary. One JSON file per request, `.connor-state/requests/<id>.json`
//! (git-ignored), always in the main tree. The user opens a request as a new thread
//! scoped to that component, or dismisses it. The web routes and `connor tui` both
//! accept and dismiss through [`RequestStore`], so they behave the same.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::lifecycle::{DeleteInput, ThreadLifecycle};
use super::store::{ThreadHeader, ThreadStore};
use super::thread::AgentThread;
use super::worktree::{NewWorktree, ThreadWorktree, WorktreeError, WorktreeHelpers};
use crate::agent::ScopePack;
use crate::scope::{AtomicFile, META_FILE};

const REQUESTS_DIR: &str = ".connor-state/requests";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Open,
    Accepted,
    Dismissed,
}

/// Where a request stands, with the facts only that state has. On disk the fields sit
/// beside `status`; files written before `at_ms` existed load with `at_ms` = 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RequestState {
    Open,
    Accepted {
        /// The thread opened from the request.
        thread_id: String,
        #[serde(default)]
        at_ms: u64,
    },
    Dismissed {
        #[serde(default)]
        at_ms: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ChangeRequest {
    pub id: String,
    pub created_ms: u64,
    /// The thread that filed the request.
    pub from_thread: String,
    /// That thread's scope when it filed the request.
    pub from_scope: String,
    /// Repo-relative component folder (it has a `.connor.jsonc`).
    pub component: String,
    pub title: String,
    pub details: String,
    #[serde(flatten)]
    pub state: RequestState,
}

/// Input for [`ChangeRequest::open`].
pub struct NewRequest<'a> {
    pub from_thread: &'a str,
    pub from_scope: &'a str,
    pub component: &'a str,
    pub title: &'a str,
    pub details: &'a str,
}

impl ChangeRequest {
    /// A new open request with a fresh id.
    pub fn open(input: NewRequest<'_>) -> Self {
        let NewRequest {
            from_thread,
            from_scope,
            component,
            title,
            details,
        } = input;
        Self {
            id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
            created_ms: now_ms(),
            from_thread: from_thread.to_string(),
            from_scope: from_scope.to_string(),
            component: component.to_string(),
            title: title.trim().to_string(),
            details: details.trim().to_string(),
            state: RequestState::Open,
        }
    }

    pub fn status(&self) -> RequestStatus {
        match self.state {
            RequestState::Open => RequestStatus::Open,
            RequestState::Accepted { .. } => RequestStatus::Accepted,
            RequestState::Dismissed { .. } => RequestStatus::Dismissed,
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error("change request error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("change request '{path}' is corrupt: {reason}")]
    Corrupt { path: String, reason: String },
    #[error("change request `{id}` not found")]
    NotFound { id: String },
    #[error("change request `{id}` is not open")]
    NotOpen { id: String },
    #[error("`{component}` is no longer a component folder (no `{META_FILE}`)")]
    NotComponent { component: String },
    #[error("cannot open a thread for change request `{id}`: {reason}")]
    Thread { id: String, reason: String },
}

/// Input for [`RequestStore::accept`].
pub struct AcceptRequest<'a> {
    /// The id of an open request.
    pub id: &'a str,
    /// Provider id of the new thread (`anthropic`, `openai`, `openrouter`).
    pub provider: String,
    pub model: String,
    /// `false` = the main tree; `true` = its own worktree when possible.
    pub worktree: bool,
}

/// What [`RequestStore::accept`] made: the request (now accepted) and its new thread.
pub struct AcceptedRequest {
    pub request: ChangeRequest,
    pub header: ThreadHeader,
    pub thread: AgentThread,
}

pub struct RequestStore {
    /// The main repo root.
    root: PathBuf,
    dir: PathBuf,
}

impl RequestStore {
    /// `root` = the main repo root.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            dir: root.join(REQUESTS_DIR),
        }
    }

    /// The store of the main tree, also when `thread_root` is a thread worktree
    /// (`<root>/.connor-state/worktrees/<id>`).
    pub fn for_thread_root(thread_root: &Path) -> Self {
        Self::new(&WorktreeHelpers::main_root(thread_root))
    }

    /// Writes the request (create or replace).
    pub fn save(&self, request: &ChangeRequest) -> Result<(), RequestError> {
        let path = self.path(&request.id)?;
        let text = serde_json::to_string_pretty(request).map_err(|err| RequestError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        AtomicFile::write(&path, text.as_bytes()).map_err(|source| Self::io(&path, source))
    }

    pub fn load(&self, id: &str) -> Result<ChangeRequest, RequestError> {
        let path = self.path(id)?;
        let text = std::fs::read_to_string(&path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => RequestError::NotFound { id: id.to_string() },
            _ => Self::io(&path, source),
        })?;
        serde_json::from_str(&text).map_err(|err| RequestError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })
    }

    /// Requests with `status` (all when `None`), newest first. Unreadable files are skipped.
    pub fn list(&self, status: Option<RequestStatus>) -> Vec<ChangeRequest> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut requests: Vec<ChangeRequest> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .filter_map(|text| serde_json::from_str::<ChangeRequest>(&text).ok())
            .filter(|request| status.is_none_or(|s| request.status() == s))
            .collect();
        requests.sort_by(|a, b| (b.created_ms, &b.id).cmp(&(a.created_ms, &a.id)));
        requests
    }

    /// The request, when it is open and its component folder still has a `.connor.jsonc`.
    pub fn acceptable(&self, id: &str) -> Result<ChangeRequest, RequestError> {
        let request = self.load_open(id)?;
        if !self.root.join(&request.component).join(META_FILE).is_file() {
            return Err(RequestError::NotComponent {
                component: request.component,
            });
        }
        Ok(request)
    }

    /// Opens the open request as a new thread scoped to its component: goal = title, the
    /// details (and where the request came from) as a `[context]` note. Marks the request
    /// accepted. The whole step holds the request's file lock, so only one caller, in any
    /// process, gets a thread.
    pub fn accept(&self, input: AcceptRequest<'_>) -> Result<AcceptedRequest, RequestError> {
        let AcceptRequest {
            id: request_id,
            provider,
            model,
            worktree,
        } = input;
        let _lock = self.lock(request_id)?;
        let mut request = self.acceptable(request_id)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let worktree = self
            .new_worktree(&id, worktree)
            .map_err(|err| RequestError::Thread {
                id: request.id.clone(),
                reason: err.to_string(),
            })?;
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: request.title.clone(),
            provider,
            model,
            effort: None,
            created_ms: now_ms(),
            origin: crate::agent::ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let mut thread = AgentThread::new(id, request.component.clone(), request.title.clone());
        thread.add_context(&Self::context_note(&self.root, &request));
        ThreadStore::new(&self.root)
            .create(&header, &thread)
            .map_err(|err| RequestError::Thread {
                id: request.id.clone(),
                reason: err.to_string(),
            })?;
        request.state = RequestState::Accepted {
            thread_id: header.id.clone(),
            at_ms: now_ms(),
        };
        if let Err(err) = self.save(&request) {
            // Still open on disk, so the thread must go: a retry makes a new one.
            let discarded = ThreadLifecycle::delete(DeleteInput {
                root: &self.root,
                id: &header.id,
                force: true,
            });
            if let Err(cleanup) = discarded {
                tracing::warn!("cannot remove thread {}: {cleanup}", header.id);
            }
            return Err(err);
        }
        Ok(AcceptedRequest {
            request,
            header,
            thread,
        })
    }

    /// Closes an open request without a thread.
    pub fn dismiss(&self, id: &str) -> Result<ChangeRequest, RequestError> {
        let _lock = self.lock(id)?;
        let mut request = self.load_open(id)?;
        request.state = RequestState::Dismissed { at_ms: now_ms() };
        self.save(&request)?;
        Ok(request)
    }

    fn load_open(&self, id: &str) -> Result<ChangeRequest, RequestError> {
        let request = self.load(id)?;
        if request.state != RequestState::Open {
            return Err(RequestError::NotOpen { id: id.to_string() });
        }
        Ok(request)
    }

    /// Waits for the request's file lock (`<id>.lock`); dropping the file releases it.
    fn lock(&self, id: &str) -> Result<std::fs::File, RequestError> {
        let path = self.path(id)?;
        if !path.is_file() {
            return Err(RequestError::NotFound { id: id.to_string() });
        }
        let lock_path = path.with_extension("lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|source| Self::io(&lock_path, source))?;
        file.lock().map_err(|source| Self::io(&lock_path, source))?;
        Ok(file)
    }

    /// `wanted = false`: the main tree.
    fn new_worktree(
        &self,
        thread_id: &str,
        wanted: bool,
    ) -> Result<Option<ThreadWorktree>, WorktreeError> {
        if !wanted {
            return Ok(None);
        }
        WorktreeHelpers::create(NewWorktree {
            root: &self.root,
            thread_id,
            from: None,
        })
    }

    /// The request, where it came from, and what the new thread knows of the boundary
    /// (#728): the code edges between the two components; the target's spec is in the new
    /// thread's scope context pack.
    fn context_note(root: &Path, request: &ChangeRequest) -> String {
        let ChangeRequest {
            id,
            from_thread,
            from_scope,
            component,
            title,
            details,
            ..
        } = request;
        let mut note = format!(
            "Change request `{id}` from thread `{from_thread}` (scope `{from_scope}`): {title}\n{details}\n\nThe spec of `{component}` is in your scope context pack."
        );
        if let Some(edges) = ScopePack::boundary(root, from_scope, component) {
            note.push_str(&format!("\n{edges}"));
        }
        note
    }

    /// Ids are ours (hex); anything else could leave the folder.
    fn path(&self, id: &str) -> Result<PathBuf, RequestError> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(RequestError::NotFound { id: id.to_string() });
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn io(path: &Path, source: std::io::Error) -> RequestError {
        RequestError::Io {
            path: path.display().to_string(),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(component: &str, created_ms: u64, state: RequestState) -> ChangeRequest {
        let mut r = ChangeRequest::open(NewRequest {
            from_thread: "t1",
            from_scope: "a",
            component,
            title: " Add x ",
            details: "because",
        });
        r.created_ms = created_ms;
        r.state = state;
        r
    }

    #[test]
    fn save_load_and_list_newest_first_by_status() {
        let root = crate::scope::TestRepo::new("requests");
        let store = RequestStore::new(&root);
        assert!(store.list(None).is_empty());
        let old = request("b", 1, RequestState::Open);
        let new = request("c", 2, RequestState::Open);
        let done = request("d", 3, RequestState::Dismissed { at_ms: 9 });
        for r in [&old, &new, &done] {
            store.save(r).unwrap();
        }
        assert_eq!(store.load(&old.id).unwrap(), old);
        assert_eq!(old.title, "Add x");
        let open: Vec<_> = store
            .list(Some(RequestStatus::Open))
            .into_iter()
            .map(|r| r.component)
            .collect();
        assert_eq!(open, ["c", "b"]);
        assert_eq!(store.list(None).len(), 3);
        assert!(matches!(
            store.load("../x"),
            Err(RequestError::NotFound { .. })
        ));
        assert!(matches!(
            store.load("missing"),
            Err(RequestError::NotFound { .. })
        ));
    }

    fn repo(name: &str) -> crate::scope::TestRepo {
        let root = crate::scope::TestRepo::new(&format!("requests-{name}"));
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("b").join(META_FILE), "{}").unwrap();
        root
    }

    fn accept_input(id: &str) -> AcceptRequest<'_> {
        AcceptRequest {
            id,
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            worktree: false,
        }
    }

    #[test]
    fn files_written_before_the_tagged_state_still_load() {
        let root = repo("old");
        let store = RequestStore::new(&root);
        std::fs::create_dir_all(&store.dir).unwrap();
        let file = |status: &str, extra: &str| {
            format!(
                r#"{{"id":"x","created_ms":1,"from_thread":"t","from_scope":"a","component":"b","title":"t","details":"d","status":"{status}"{extra}}}"#
            )
        };
        std::fs::write(store.dir.join("x.json"), file("open", "")).unwrap();
        assert_eq!(store.load("x").unwrap().state, RequestState::Open);
        std::fs::write(
            store.dir.join("x.json"),
            file("accepted", r#","thread_id":"th""#),
        )
        .unwrap();
        assert_eq!(
            store.load("x").unwrap().state,
            RequestState::Accepted {
                thread_id: "th".to_string(),
                at_ms: 0
            }
        );
        std::fs::write(store.dir.join("x.json"), file("dismissed", "")).unwrap();
        assert_eq!(store.load("x").unwrap().status(), RequestStatus::Dismissed);
    }

    #[test]
    fn the_wire_format_keeps_status_and_thread_id() {
        let mut r = request("b", 1, RequestState::Open);
        r.state = RequestState::Accepted {
            thread_id: "th".to_string(),
            at_ms: 7,
        };
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["status"], "accepted");
        assert_eq!(json["thread_id"], "th");
    }

    #[test]
    fn concurrent_accepts_make_one_thread() {
        let root = repo("race");
        let store = RequestStore::new(&root);
        let r = request("b", 1, RequestState::Open);
        store.save(&r).unwrap();
        let results: Vec<_> = std::thread::scope(|scope| {
            let accepts: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        RequestStore::new(&root)
                            .accept(accept_input(&r.id))
                            .map(|accepted| accepted.header.id)
                    })
                })
                .collect();
            accepts.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let won: Vec<&String> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(won.len(), 1, "{results:?}");
        assert!(
            results
                .iter()
                .filter_map(|r| r.as_ref().err())
                .all(|e| matches!(e, RequestError::NotOpen { .. })),
            "{results:?}"
        );
        assert_eq!(ThreadStore::new(&root).list().unwrap().len(), 1);
        assert!(matches!(
            store.dismiss(&r.id),
            Err(RequestError::NotOpen { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_save_leaves_the_request_open_and_no_thread() {
        use std::os::unix::fs::PermissionsExt;
        let root = repo("save");
        let store = RequestStore::new(&root);
        let r = request("b", 1, RequestState::Open);
        store.save(&r).unwrap();
        let set_mode = |mode: u32| {
            std::fs::set_permissions(&store.dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(0o555);
        let failed = store.accept(accept_input(&r.id));
        set_mode(0o755);
        assert!(failed.is_err());
        assert_eq!(store.load(&r.id).unwrap().state, RequestState::Open);
        assert!(ThreadStore::new(&root).list().unwrap().is_empty());
        let accepted = store.accept(accept_input(&r.id)).unwrap();
        assert_eq!(ThreadStore::new(&root).list().unwrap().len(), 1);
        assert_eq!(accepted.request.status(), RequestStatus::Accepted);
    }

    #[test]
    fn an_accepted_request_starts_with_the_target_spec_and_the_boundary_edges() {
        let root = repo("boundary");
        let store = RequestStore::new(&root);
        let r = request("b", 1, RequestState::Open);
        store.save(&r).unwrap();
        let accepted = store.accept(accept_input(&r.id)).unwrap();
        let note = accepted.thread.pending_context().unwrap();
        assert!(note.contains("Add x\nbecause"), "{note}");
        assert!(
            note.contains("The spec of `b` is in your scope context pack"),
            "{note}"
        );
        assert!(
            note.contains("Edges between `.` and `b`: no code index on disk"),
            "{note}"
        );
    }

    #[test]
    fn worktree_roots_map_to_the_main_tree() {
        let root = Path::new("/repo");
        assert_eq!(
            RequestStore::for_thread_root(&root.join(".connor-state/worktrees/abc")).dir,
            root.join(REQUESTS_DIR)
        );
        assert_eq!(
            RequestStore::for_thread_root(root).dir,
            root.join(REQUESTS_DIR)
        );
    }
}
