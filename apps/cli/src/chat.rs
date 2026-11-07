//! `connor chat`: the terminal frontend for the agent loop.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::ValueEnum;
use connor_backend::agent::{
    AcceptRequest, AcceptedRequest, AgentEvent, AgentRunner, AgentThread, Approval, ChangeRequest,
    Decision, NewWorktree, RequestStatus, RequestStore, RunEnd, ThreadHeader, ThreadStore,
    ThreadWorktree, WorktreeHelpers,
};
use connor_backend::config::HarnessConfig;
use connor_backend::feedback::FeedbackLog;
use connor_backend::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, ModelSettings, Provider, Role,
    ScriptedClient, StopReason, Usage,
};
use connor_backend::routes::{PermissionFeedback, PermissionFeedbackInput};

use crate::RootHelpers;

const MAX_TOKENS: u32 = 16_000;
const SHOWN_RESULT_CHARS: usize = 400;

#[derive(clap::Args)]
pub struct ChatArgs {
    /// Message to send. Without it, `chat` reads messages from stdin until `/exit`.
    message: Option<String>,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Scope folder for a new thread, repo-relative.
    #[arg(long, default_value = ".")]
    scope: String,
    /// One-line goal for a new thread; re-sent every turn.
    #[arg(long, default_value = "")]
    goal: String,
    /// Provider for this run. Default: `CONNOR_PROVIDER`, else anthropic. With `--resume`,
    /// `--provider` / `--model` move the thread to that model from now on.
    #[arg(long, value_enum)]
    provider: Option<ProviderArg>,
    /// Model id (OpenRouter ids look like `anthropic/claude-sonnet-5-5`). Default:
    /// `CONNOR_MODEL` when the provider is `CONNOR_PROVIDER`; for Anthropic
    /// `claude-opus-5-5`. Required for OpenAI and OpenRouter.
    #[arg(long)]
    model: Option<String>,
    /// Anthropic effort: low, medium, high, xhigh, max.
    #[arg(long, default_value = "high")]
    effort: String,
    /// Model calls per message before Connor stops and asks you to continue.
    #[arg(long, default_value_t = 50)]
    max_steps: usize,
    /// Compact older turns into a summary once a model call used more tokens than this
    /// (0 = never). Also: `/compact`, `/summary`, `/handoff` in interactive mode.
    #[arg(long, default_value_t = 150_000)]
    compact_at: u64,
    /// Continue a saved thread.
    #[arg(long)]
    resume: Option<String>,
    /// List saved threads and exit.
    #[arg(long)]
    list: bool,
    /// List open change requests (filed by agents with `request_change`) and exit.
    /// Also: `/requests`, `/accept <id>`, `/dismiss <id>` in interactive mode.
    #[arg(long)]
    requests: bool,
    /// Open change request ID as a new thread scoped to its component (goal = its title,
    /// details as a `[context]` note), mark it accepted, then chat in that thread.
    #[arg(long, value_name = "ID", conflicts_with = "resume")]
    accept_request: Option<String>,
    /// Dismiss open change request ID and exit.
    #[arg(long, value_name = "ID")]
    dismiss_request: Option<String>,
    /// Run a new thread in the main tree instead of its own git worktree and branch.
    /// `CONNOR_WORKTREES=off` does the same for every new thread.
    #[arg(long)]
    no_worktree: bool,
    /// Print what thread ID changed in its worktree (against its start commit) and exit.
    #[arg(long, value_name = "ID")]
    diff: Option<String>,
    /// Remove the worktree of thread ID (the branch is kept) and exit. Refuses uncommitted
    /// changes unless `--force`.
    #[arg(long, value_name = "ID")]
    remove_worktree: Option<String>,
    /// With `--remove-worktree`: discard uncommitted changes.
    #[arg(long)]
    force: bool,
    /// Replay model responses from a JSON file instead of calling a provider (tests).
    #[arg(long, hide = true)]
    scripted: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ProviderArg {
    Anthropic,
    Openai,
    Openrouter,
}

impl ProviderArg {
    fn provider(self) -> Provider {
        match self {
            Self::Anthropic => Provider::Anthropic,
            Self::Openai => Provider::OpenAi,
            Self::Openrouter => Provider::OpenRouter,
        }
    }
}

/// One scripted model turn: the assistant blocks and the stop reason.
#[derive(serde::Deserialize)]
struct ScriptedTurn {
    content: Vec<ContentBlock>,
    stop: StopReason,
}

pub struct ChatCommand;

impl ChatCommand {
    pub fn execute(args: &ChatArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?
            .canonicalize()
            .map_err(|err| format!("cannot resolve root: {err}"))?;
        let store = ThreadStore::new(&root);
        if args.list {
            Self::list(&store)?;
            return Ok(ExitCode::SUCCESS);
        }
        if args.requests {
            Requests::list(&root);
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(id) = &args.dismiss_request {
            Requests::dismiss(&root, id)?;
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(id) = &args.diff {
            Self::diff(&store, &root, id)?;
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(id) = &args.remove_worktree {
            Self::remove_worktree(&root, id, args.force)?;
            return Ok(ExitCode::SUCCESS);
        }
        let (header, thread, saved) = Self::open_thread(args, &store, &root)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let client = Self::client(args, &header)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let config = HarnessConfig::default();
        let mut session = Session {
            runner: RunnerParts {
                client: &client,
                config: &config,
                model: header.model.clone(),
                max_steps: args.max_steps,
                compact_at_tokens: args.compact_at,
            },
            root: &root,
            thread_root,
            store: &store,
            header: header.clone(),
            thread,
            saved,
            usage: Usage::default(),
            worktree: !args.no_worktree,
            shown: RequestStore::new(&root)
                .list(None)
                .into_iter()
                .map(|r| r.id)
                .collect(),
        };
        Out::line(&format!(
            "thread {} · scope `{}` · {} {}",
            header.id, session.thread.scope, header.provider, header.model
        ));
        Out::worktree(header.worktree.as_ref());
        runtime.block_on(session.run(args.message.as_deref()))?;
        Ok(ExitCode::SUCCESS)
    }

    fn diff(store: &ThreadStore, root: &Path, id: &str) -> Result<(), String> {
        let worktree = Self::worktree_of(store, id)?;
        let diff = WorktreeHelpers::diff(root, &worktree).map_err(|err| err.to_string())?;
        Out::line(&format!(
            "{} vs {}: {} file(s) changed",
            diff.branch,
            &diff.base[..diff.base.len().min(12)],
            diff.files.len()
        ));
        for file in &diff.files {
            Out::line(&format!("  {file}"));
        }
        Out::text(&diff.diff);
        if diff.truncated {
            Out::line("! diff cut at the size limit");
        }
        Ok(())
    }

    fn remove_worktree(root: &Path, id: &str, force: bool) -> Result<(), String> {
        let worktree = Self::worktree_of(&ThreadStore::new(root), id)?;
        WorktreeHelpers::remove(root, &worktree, force).map_err(|err| err.to_string())?;
        let ThreadWorktree { path, branch, .. } = worktree;
        Out::line(&format!(
            "removed {path}; branch `{branch}` is kept (merge: `git merge {branch}`; delete: `git branch -D {branch}`)"
        ));
        Ok(())
    }

    fn worktree_of(store: &ThreadStore, id: &str) -> Result<ThreadWorktree, String> {
        let (header, _, _) = store.load(id).map_err(|err| err.to_string())?;
        header
            .worktree
            .ok_or_else(|| format!("thread `{id}` runs in the main tree; it has no worktree"))
    }

    fn list(store: &ThreadStore) -> Result<(), String> {
        for h in store.list().map_err(|err| err.to_string())? {
            Out::line(&format!("{}  {} {}  {}", h.id, h.provider, h.model, h.goal));
        }
        Ok(())
    }

    fn open_thread(
        args: &ChatArgs,
        store: &ThreadStore,
        root: &Path,
    ) -> Result<(ThreadHeader, AgentThread, usize), String> {
        if let Some(id) = &args.resume {
            let (header, thread, saved) = store.load(id).map_err(|err| err.to_string())?;
            let header = Self::switch_model(args, store, header)?;
            return Ok((header, thread, saved));
        }
        if let Some(id) = &args.accept_request {
            let settings = Self::settings(args)?;
            let accepted = Requests::accept(AcceptInput {
                root,
                id,
                provider: settings.provider.as_str().to_string(),
                model: settings.model,
                worktree: !args.no_worktree,
            })?;
            return Ok((accepted.header, accepted.thread, 0));
        }
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(&args.scope);
        if !root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let settings = Self::settings(args)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let worktree = if args.no_worktree {
            None
        } else {
            WorktreeHelpers::create(NewWorktree {
                root,
                thread_id: &id,
                from: None,
            })
            .map_err(|err| err.to_string())?
        };
        let header = ThreadHeader {
            id: id.clone(),
            goal: args.goal.clone(),
            provider: settings.provider.as_str().to_string(),
            model: settings.model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: None,
            worktree,
            delegated_by_call: None,
        };
        let thread = AgentThread::new(id, scope, args.goal.clone());
        store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        Ok((header, thread, 0))
    }

    /// The model for a new thread: `--provider` / `--model`, else `CONNOR_PROVIDER` /
    /// `CONNOR_MODEL` (the env model only when its provider is the chosen one).
    fn settings(args: &ChatArgs) -> Result<ModelSettings, String> {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let env_provider = match var("CONNOR_PROVIDER") {
            Some(raw) => Provider::parse(&raw).ok_or_else(|| {
                format!("CONNOR_PROVIDER `{raw}` is not `anthropic`, `openai` or `openrouter`")
            })?,
            None => Provider::Anthropic,
        };
        let provider = args.provider.map_or(env_provider, ProviderArg::provider);
        let model = args.model.clone().or_else(|| {
            (provider == env_provider)
                .then(|| var("CONNOR_MODEL"))
                .flatten()
        });
        ModelSettings::new(provider, model, &args.effort)
            .map_err(|err| format!("{err} (use --model)"))
    }

    /// `--resume` with `--provider` or `--model`: the thread runs on that model from now on.
    fn switch_model(
        args: &ChatArgs,
        store: &ThreadStore,
        header: ThreadHeader,
    ) -> Result<ThreadHeader, String> {
        if args.provider.is_none() && args.model.is_none() {
            return Ok(header);
        }
        let current = Provider::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}` in thread", header.provider))?;
        let provider = args.provider.map_or(current, ProviderArg::provider);
        let model = args
            .model
            .clone()
            .or_else(|| (provider == current).then(|| header.model.clone()));
        let settings = ModelSettings::new(provider, model, &args.effort)
            .map_err(|err| format!("{err} (use --model)"))?;
        let header = ThreadHeader {
            provider: settings.provider.as_str().to_string(),
            model: settings.model,
            ..header
        };
        store.set_header(&header).map_err(|err| err.to_string())?;
        Ok(header)
    }

    fn client(args: &ChatArgs, header: &ThreadHeader) -> Result<ModelClient, String> {
        if let Some(path) = &args.scripted {
            let text = std::fs::read_to_string(path)
                .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
            let turns: Vec<ScriptedTurn> =
                serde_json::from_str(&text).map_err(|err| format!("invalid script: {err}"))?;
            let responses = turns
                .into_iter()
                .map(|turn| ModelResponse {
                    message: Message {
                        role: Role::Assistant,
                        content: turn.content,
                        raw: None,
                    },
                    stop: turn.stop,
                    usage: Usage::default(),
                    notices: Vec::new(),
                })
                .collect();
            return Ok(ModelClient::Scripted(ScriptedClient::new(responses)));
        }
        let provider = Provider::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}` in thread", header.provider))?;
        let effort = header.effort.as_deref().unwrap_or(&args.effort);
        ModelSettings::new(provider, Some(header.model.clone()), effort)
            .and_then(|settings| settings.client())
            .map_err(|err| err.to_string())
    }
}

/// What every [`AgentRunner`] of the session shares; the root changes on handoff.
struct RunnerParts<'a> {
    client: &'a ModelClient,
    config: &'a HarnessConfig,
    model: String,
    max_steps: usize,
    compact_at_tokens: u64,
}

impl RunnerParts<'_> {
    fn runner<'r>(&'r self, workspace_root: &'r Path) -> AgentRunner<'r> {
        AgentRunner {
            client: self.client,
            workspace_root,
            config: self.config,
            model: &self.model,
            max_tokens: MAX_TOKENS,
            max_steps: self.max_steps,
            compact_at_tokens: self.compact_at_tokens,
        }
    }
}

struct Session<'a> {
    runner: RunnerParts<'a>,
    /// Canonical repo root (thread logs live here).
    root: &'a Path,
    /// Where the agent works: the thread's worktree, or `root`.
    thread_root: PathBuf,
    store: &'a ThreadStore,
    header: ThreadHeader,
    thread: AgentThread,
    saved: usize,
    usage: Usage,
    /// New threads (`/accept`) get their own worktree; `false` with `--no-worktree`.
    worktree: bool,
    /// Change requests already shown (or filed before this session).
    shown: std::collections::HashSet<String>,
}

impl Session<'_> {
    async fn run(&mut self, message: Option<&str>) -> Result<(), String> {
        if self.thread.pending.is_some() {
            self.decide_and_resume().await?;
        }
        if let Some(message) = message {
            return self.turn(message).await;
        }
        loop {
            let Some(line) = Input::read("you> ")? else {
                return Ok(());
            };
            match line.trim() {
                "" => {}
                "/exit" | "/quit" => return Ok(()),
                "/compact" => self.compact().await?,
                "/summary" => Out::line(
                    self.thread
                        .summary
                        .as_deref()
                        .unwrap_or("(no summary yet; /compact makes one)"),
                ),
                "/handoff" => self.handoff().await?,
                "/requests" => Requests::list(self.root),
                "/accept" | "/dismiss" => Out::line("usage: /accept <id> or /dismiss <id>"),
                text => match text.split_once(char::is_whitespace) {
                    Some(("/accept", id)) => self.accept(id.trim()),
                    Some(("/dismiss", id)) => {
                        if let Err(err) = Requests::dismiss(self.root, id.trim()) {
                            Out::line(&format!("! {err}"));
                        }
                    }
                    _ => self.turn(text).await?,
                },
            }
        }
    }

    async fn turn(&mut self, text: &str) -> Result<(), String> {
        let mut usage = Usage::default();
        let result = self
            .runner
            .runner(&self.thread_root)
            .send(&mut self.thread, text, &mut |event| {
                Render::event(&event, &mut usage);
            })
            .await;
        self.add_usage(usage);
        self.after(result).await
    }

    async fn decide_and_resume(&mut self) -> Result<(), String> {
        while let Some(pending) = &self.thread.pending {
            let decision = Input::decision(&pending.approval)?;
            let input = PermissionFeedbackInput {
                header: &self.header,
                thread: &self.thread,
                decision,
            };
            if let Some(entry) = PermissionFeedback::entry(input) {
                FeedbackLog::record(self.root, &entry);
            }
            let mut usage = Usage::default();
            let result = self
                .runner
                .runner(&self.thread_root)
                .resume(&mut self.thread, decision, &mut |event| {
                    Render::event(&event, &mut usage);
                })
                .await;
            self.add_usage(usage);
            self.save()?;
            self.show_filed();
            Self::report(result)?;
        }
        Ok(())
    }

    /// One line per change request this thread filed that was not shown yet.
    fn show_filed(&mut self) {
        let filed: Vec<ChangeRequest> = RequestStore::new(self.root)
            .list(None)
            .into_iter()
            .filter(|r| r.from_thread == self.thread.id && !self.shown.contains(&r.id))
            .collect();
        for r in filed.iter().rev() {
            Out::line(&format!(
                "⇢ change request {} for `{}`: {} (open it: `/accept {}`; list: `/requests`)",
                r.id, r.component, r.title, r.id
            ));
        }
        self.shown.extend(filed.into_iter().map(|r| r.id));
    }

    async fn after(
        &mut self,
        result: Result<RunEnd, connor_backend::agent::AgentError>,
    ) -> Result<(), String> {
        self.save()?;
        self.show_filed();
        Self::report(result)?;
        self.decide_and_resume().await
    }

    /// Every run end is already shown through events; only errors stop the session.
    fn report(result: Result<RunEnd, connor_backend::agent::AgentError>) -> Result<(), String> {
        result.map(|_| ()).map_err(|err| err.to_string())
    }

    async fn compact(&mut self) -> Result<(), String> {
        let mut usage = Usage::default();
        self.runner
            .runner(&self.thread_root)
            .compact(&mut self.thread, None, &mut |event| {
                Render::event(&event, &mut usage);
            })
            .await
            .map_err(|err| err.to_string())?;
        self.save()
    }

    /// Starts a fresh thread with the same scope and goal, seeded with this thread's
    /// summary (compacting first when there is none), and switches to it.
    async fn handoff(&mut self) -> Result<(), String> {
        if self.thread.summary.is_none() && !self.thread.messages.is_empty() {
            self.compact().await?;
        }
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let worktree = self.follow_worktree(&id)?;
        let header = ThreadHeader {
            id: id.clone(),
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: Some(self.header.id.clone()),
            worktree,
            delegated_by_call: None,
            ..self.header.clone()
        };
        let thread_root = WorktreeHelpers::thread_root(self.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let mut fresh = AgentThread::new(id, self.thread.scope.clone(), self.thread.goal.clone());
        fresh.summary.clone_from(&self.thread.summary);
        self.store
            .create(&header, &fresh)
            .map_err(|err| err.to_string())?;
        Out::line(&format!(
            "handed off {} → new thread {} (scope `{}`, summary carried over)",
            self.header.id, header.id, fresh.scope
        ));
        Out::worktree(header.worktree.as_ref());
        self.thread_root = thread_root;
        self.header = header;
        self.thread = fresh;
        self.saved = 0;
        Ok(())
    }

    /// Opens change request `id` as a new thread on this session's model and switches to
    /// it. A refused request is shown; the session goes on.
    fn accept(&mut self, id: &str) {
        let accepted = Requests::accept(AcceptInput {
            root: self.root,
            id,
            provider: self.header.provider.clone(),
            model: self.header.model.clone(),
            worktree: self.worktree,
        });
        let AcceptedRequest { header, thread, .. } = match accepted {
            Ok(accepted) => accepted,
            Err(err) => return Out::line(&format!("! {err}")),
        };
        let thread_root = match WorktreeHelpers::thread_root(self.root, header.worktree.as_ref()) {
            Ok(path) => path,
            Err(err) => return Out::line(&format!("! {err}")),
        };
        Out::line(&format!(
            "thread {} · scope `{}` · {} {}",
            header.id, thread.scope, header.provider, header.model
        ));
        Out::worktree(header.worktree.as_ref());
        self.thread_root = thread_root;
        self.header = header;
        self.thread = thread;
        self.saved = 0;
    }

    /// The handoff's worktree: branched from this thread's branch tip when it has one.
    /// Uncommitted changes stay in this thread's worktree.
    fn follow_worktree(&self, id: &str) -> Result<Option<ThreadWorktree>, String> {
        let Some(source) = &self.header.worktree else {
            return Ok(None);
        };
        if WorktreeHelpers::is_dirty(self.root, source).unwrap_or(false) {
            Out::line(&format!(
                "! uncommitted changes in {} are not carried over; commit them first to keep them",
                source.path
            ));
        }
        WorktreeHelpers::create(NewWorktree {
            root: self.root,
            thread_id: id,
            from: Some(&source.branch),
        })
        .map_err(|err| err.to_string())
    }

    fn add_usage(&mut self, usage: Usage) {
        self.usage.input_tokens += usage.input_tokens;
        self.usage.output_tokens += usage.output_tokens;
        self.usage.cache_read_tokens += usage.cache_read_tokens;
        self.usage.cache_write_tokens += usage.cache_write_tokens;
        if usage != Usage::default() {
            Out::line(&format!(
                "  [tokens: {} in ({} cached), {} out]",
                usage.input_tokens, usage.cache_read_tokens, usage.output_tokens
            ));
        }
    }

    fn save(&mut self) -> Result<(), String> {
        self.saved = self
            .store
            .save(&self.thread, self.saved)
            .map_err(|err| err.to_string())?;
        Ok(())
    }
}

/// Input for [`Requests::accept`].
struct AcceptInput<'a> {
    /// Canonical repo root.
    root: &'a Path,
    id: &'a str,
    provider: String,
    model: String,
    worktree: bool,
}

/// Change requests from the terminal; accept and dismiss go through [`RequestStore`], the
/// same code as the web routes.
struct Requests;

impl Requests {
    fn list(root: &Path) {
        let open = RequestStore::new(root).list(Some(RequestStatus::Open));
        if open.is_empty() {
            Out::line("no open change requests");
        }
        for r in &open {
            Out::line(&format!(
                "{}  `{}`  {}  (from thread {}, scope `{}`)",
                r.id, r.component, r.title, r.from_thread, r.from_scope
            ));
            if !r.details.is_empty() {
                Out::line(&format!(
                    "    {}",
                    Render::short(&r.details, SHOWN_RESULT_CHARS)
                ));
            }
        }
    }

    /// Opens the request as a new thread scoped to its component and marks it accepted.
    fn accept(input: AcceptInput<'_>) -> Result<AcceptedRequest, String> {
        let AcceptInput {
            root,
            id,
            provider,
            model,
            worktree,
        } = input;
        let store = RequestStore::new(root);
        let request = store.acceptable(id).map_err(|err| err.to_string())?;
        let accepted = store
            .accept(AcceptRequest {
                request,
                provider,
                model,
                worktree,
            })
            .map_err(|err| err.to_string())?;
        let ChangeRequest {
            id,
            component,
            title,
            ..
        } = &accepted.request;
        Out::line(&format!(
            "accepted change request {id} for `{component}`: {title} → thread {}",
            accepted.header.id
        ));
        Ok(accepted)
    }

    fn dismiss(root: &Path, id: &str) -> Result<(), String> {
        let ChangeRequest {
            id,
            component,
            title,
            ..
        } = RequestStore::new(root)
            .dismiss(id)
            .map_err(|err| err.to_string())?;
        Out::line(&format!(
            "dismissed change request {id} for `{component}`: {title}"
        ));
        Ok(())
    }
}

struct Render;

impl Render {
    fn event(event: &AgentEvent, usage: &mut Usage) {
        match event {
            AgentEvent::Message { text } => Out::line(text),
            AgentEvent::ToolCall { name, input, .. } => {
                Out::line(&format!(
                    "→ {name} {}",
                    Self::short(&input.to_string(), 200)
                ));
            }
            AgentEvent::ToolResult {
                content, is_error, ..
            } => {
                let mark = if *is_error { "✗" } else { "✓" };
                Out::line(&format!(
                    "  {mark} {}",
                    Self::short(content, SHOWN_RESULT_CHARS)
                ));
            }
            AgentEvent::PermissionRequest {
                child_thread: Some(child),
                ..
            } => Out::line(&format!("⤷ asked by delegated thread {child}")),
            AgentEvent::PermissionRequest { .. } => {}
            AgentEvent::Delegated {
                child_thread,
                component,
                status,
                ..
            } => Out::line(&format!(
                "⇢ delegated to `{component}` (thread {child_thread}) {}",
                status.label()
            )),
            AgentEvent::ScopeChanged { scope } => Out::line(&format!("scope widened to `{scope}`")),
            AgentEvent::Context {
                items,
                total_tokens,
            } => Out::line(&format!(
                "≡ context ~{total_tokens} tokens: {}",
                items
                    .iter()
                    .map(|i| format!("{} {}", i.source, i.tokens))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            AgentEvent::Compacted {
                summary,
                removed_messages,
                tokens_before,
                tokens_after,
            } => Out::line(&format!(
                "⇣ compacted: ~{tokens_before} → ~{tokens_after} tokens ({removed_messages} older message(s) into a {}-char summary; /summary to read)",
                summary.len()
            )),
            AgentEvent::Notice { text } => Out::line(&format!("! {text}")),
            AgentEvent::Check { run } => Out::line(&if run.ok {
                format!("✓ check `{}` ({})", run.command, run.component)
            } else {
                format!(
                    "✗ check `{}` ({}) failed; the model sees it next turn: {}",
                    run.command,
                    run.component,
                    Self::short(&run.output, SHOWN_RESULT_CHARS)
                )
            }),
            AgentEvent::Hook {
                event,
                command,
                outcome,
                text,
            } => Out::line(&format!(
                "⚑ {} hook `{command}` {outcome}{}",
                event.as_str(),
                text.as_deref()
                    .map(|t| format!(": {}", Self::short(t, SHOWN_RESULT_CHARS)))
                    .unwrap_or_default()
            )),
            AgentEvent::Usage { usage: u } => {
                usage.input_tokens += u.input_tokens;
                usage.output_tokens += u.output_tokens;
                usage.cache_read_tokens += u.cache_read_tokens;
                usage.cache_write_tokens += u.cache_write_tokens;
            }
            AgentEvent::Done { stop } => match stop {
                StopReason::EndTurn | StopReason::ToolUse => {}
                StopReason::MaxTokens => Out::line("! stopped: output token limit"),
                StopReason::Refusal(why) => Out::line(&format!("! declined: {why}")),
            },
            AgentEvent::StepLimit { steps } => Out::line(&format!(
                "! stopped after {steps} model calls; send a message to continue"
            )),
            AgentEvent::Todo { items } => {
                Out::line("☐ todo:");
                for item in items {
                    Out::line(&format!("  {} {}", item.status.mark(), item.text));
                }
            }
        }
    }

    fn short(text: &str, max: usize) -> String {
        let one_line = text.trim().replace('\n', " ⏎ ");
        if one_line.chars().count() <= max {
            one_line
        } else {
            format!("{}…", one_line.chars().take(max).collect::<String>())
        }
    }
}

struct Input;

impl Input {
    /// `None` at end of input.
    fn read(prompt: &str) -> Result<Option<String>, String> {
        Out::text(prompt);
        let mut line = String::new();
        let n = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|err| format!("cannot read input: {err}"))?;
        Ok((n > 0).then_some(line))
    }

    /// Asks until the answer is valid. End of input denies.
    fn decision(approval: &Approval) -> Result<Decision, String> {
        let (what, always) = match approval {
            Approval::Write { path, reason } => {
                (format!("write `{path}`: {reason}"), "always = widen scope")
            }
            Approval::Command { argv } => (
                format!("run `{}`", argv.join(" ")),
                "always = allow this exact command for the thread",
            ),
            Approval::Unsandboxed { argv, output } => (
                format!(
                    "the sandbox blocked a write by `{}`; run it WITHOUT the sandbox?\n{}",
                    argv.join(" "),
                    Render::short(output, SHOWN_RESULT_CHARS)
                ),
                "always = run this exact command unsandboxed for the thread",
            ),
            Approval::Mcp {
                server,
                tool,
                input,
            } => (
                format!(
                    "call MCP tool `{tool}` of server `{server}` with {}",
                    Render::short(&input.to_string(), SHOWN_RESULT_CHARS)
                ),
                "always = allow this MCP tool for the thread",
            ),
        };
        Out::line(&format!("? permission: {what}"));
        loop {
            let Some(answer) = Self::read(&format!("  [o]nce / [a]lways ({always}) / [d]eny > "))?
            else {
                Out::line("(no input: denied)");
                return Ok(Decision::Deny);
            };
            match answer.trim() {
                "o" | "once" => return Ok(Decision::AllowOnce),
                "a" | "always" => return Ok(Decision::AllowAlways),
                "d" | "deny" => return Ok(Decision::Deny),
                _ => {}
            }
        }
    }
}

struct Out;

impl Out {
    /// Where the thread works and how to take its work.
    fn worktree(worktree: Option<&ThreadWorktree>) {
        Out::line(&match worktree {
            Some(w) => format!(
                "worktree {} · branch {} (Connor never merges it: `git merge {}` or open a PR)",
                w.path, w.branch, w.branch
            ),
            None => "worktree: none (the thread works in the main tree)".to_string(),
        });
    }

    fn line(text: &str) {
        let _ = writeln!(std::io::stdout(), "{text}");
    }

    fn text(text: &str) {
        let mut stdout = std::io::stdout();
        let _ = write!(stdout, "{text}");
        let _ = stdout.flush();
    }
}
