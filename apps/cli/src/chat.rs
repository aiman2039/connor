//! `connor chat`: one message to the agent loop, then exit. `connor tui` is the
//! interactive session.

use connor_backend::text::{Clip, Limit, TextHelpers};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, Approval, ChangeRequest, CliStates, DecideInput,
    Decision, ForgeItem, ForgeStart, ForkHelpers, ForkInput, Gh, HandoffHelpers, HookHelpers,
    NewWorktree, QuestionAnswer, QuestionChoice, RequestStore, RunEnd, RunLimits, ThreadHeader,
    ThreadLock, ThreadOrigin, ThreadSaver, ThreadStore, ThreadWorktree, WorktreeHelpers,
};
use connor_backend::config::{HarnessConfig, LayeredSettings};
use connor_backend::llm::{
    ApiAccount, ApiInstance, ContentBlock, DefaultProvider, Message, ModelClient, ModelPool,
    ModelResponse, ModelSettings, ProviderInstances, Role, ScriptedClient, StopReason, Usage,
};

use crate::RootHelpers;
use crate::model::{ModelArgs, ModelHelpers, ProviderArg};
use crate::notify::TerminalNotify;

const SHOWN_RESULT_CHARS: usize = 400;

#[derive(clap::Args)]
pub struct ChatArgs {
    /// Message to send. Without it, only `--resume` is valid: it answers a pending approval.
    message: Option<String>,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    pub(crate) root: Option<PathBuf>,
    /// Scope folder for a new thread, repo-relative.
    #[arg(long, default_value = ".")]
    scope: String,
    /// One-line goal for a new thread; re-sent every turn.
    #[arg(long, default_value = "")]
    goal: String,
    /// Start a new thread from a GitHub issue or pull request (`123`, `#123`,
    /// `owner/repo#123` or a URL; needs the `gh` CLI). Its title is the goal and its text
    /// the first message (with a message given, a `[context]` note). A pull request's
    /// worktree starts from its head commit.
    #[arg(long, value_name = "ISSUE", conflicts_with = "resume")]
    issue: Option<String>,
    #[command(flatten)]
    llm: ModelArgs,
    /// Model calls per message before Connor stops and asks you to continue (0 = no
    /// limit).
    #[arg(long, default_value_t = RunLimits::DEFAULT_MAX_STEPS)]
    max_steps: usize,
    /// Compact older turns into a summary once a model call used more tokens than this
    /// (0 = never).
    #[arg(long, default_value_t = RunLimits::DEFAULT_COMPACT_AT_TOKENS)]
    compact_at: u64,
    /// Continue a saved thread.
    #[arg(long)]
    resume: Option<String>,
    /// Fork a saved thread: copy it into a new thread (new ID, the source as parent) and
    /// continue there.
    #[arg(long, value_name = "ID", conflicts_with_all = ["resume", "issue", "list", "diff", "remove_worktree"])]
    fork: Option<String>,
    /// List saved threads and exit.
    #[arg(long)]
    list: bool,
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
    /// Start a thread on a provider instance (`connor providers` lists them). A CLI
    /// instance runs its agent CLI instead of Connor's own loop (`--resume <thread>`
    /// continues it in the agent's session); an API instance runs Connor's loop on that
    /// account's own key (with `--model`).
    #[arg(long, value_name = "ID", conflicts_with_all = ["resume", "list", "diff", "remove_worktree", "fork"])]
    instance: Option<String>,
    /// Replay model responses from a JSON file instead of calling a provider (tests).
    #[arg(long, hide = true)]
    scripted: Option<PathBuf>,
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
        let root = RootHelpers::resolve(args.root.as_deref())?;
        crate::state::SessionData::prepare(&root);
        let store = ThreadStore::new(&root);
        if args.list {
            Self::list(&store)?;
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
        let instance = Self::instance(args)?;
        let cli_instance = instance.is_some() && Self::api_instance(instance.as_deref()).is_none();
        let source = args.resume.as_deref().or(args.fork.as_deref());
        let cli_source = Self::is_cli_thread(&store, source);
        if cli_source && (args.llm.provider.is_some() || args.llm.model.is_some()) {
            return Err("the thread runs on a CLI instance, which has its own model: `--provider` and `--model` do not apply; leave them out".to_string());
        }
        if cli_instance && args.issue.is_some() {
            let id = instance.as_deref().unwrap_or_default();
            if ModelHelpers::instances()?.get(id).is_none() {
                return Err(format!(
                    "no instance `{id}`; `connor providers` lists the configured ones"
                ));
            }
            return Err(format!(
                "`--issue` does not work on the CLI instance `{id}`; use an API model (`--provider`), or `/issue` in `connor tui`"
            ));
        }
        if cli_instance || cli_source {
            let message = args
                .message
                .as_deref()
                .ok_or("a message is required for a CLI instance thread")?;
            crate::trust::TrustGate::ensure(&root)?;
            return crate::instance::InstanceCommand::chat(&crate::instance::InstanceChat {
                root: &root,
                scope: &args.scope,
                goal: &args.goal,
                instance: instance.as_deref(),
                model: Self::default_model(args),
                resume: args.resume.as_deref(),
                fork: args.fork.as_deref(),
                no_worktree: args.no_worktree,
                message,
            });
        }
        if args.message.is_none()
            && args.resume.is_none()
            && args.fork.is_none()
            && args.issue.is_none()
        {
            return Err(
                "a message is required; `connor tui` is the interactive session".to_string(),
            );
        }
        crate::trust::TrustGate::ensure(&root)?;
        let item = match &args.issue {
            Some(reference) => {
                let gh = Gh::detect().map_err(|err| err.to_string())?;
                Some(ForgeStart::resolve(&gh, &root, reference).map_err(|err| err.to_string())?)
            }
            None => None,
        };
        let (lock, header, thread, saved, handoff) =
            Self::open_thread(args, &store, &root, item.as_ref(), instance.as_deref())?;
        let message = args
            .message
            .clone()
            .or_else(|| item.as_ref().map(ForgeStart::first_message));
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
            saver: ThreadSaver::new(store, saved).steered(),
            _lock: lock,
            header: header.clone(),
            thread,
            usage: Usage::default(),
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
        if let Some(id) = &args.fork {
            Out::line(&format!("forked from {id}"));
        }
        if let Some(text) = handoff {
            Out::line(&format!("! {text}"));
        }
        Out::worktree(header.worktree.as_ref());
        let ran = runtime.block_on(session.run(message.as_deref()));
        runtime.block_on(HookHelpers::end_all_sessions());
        runtime.block_on(connor_backend::agent::McpTools::stop_all());
        ran?;
        Ok(ExitCode::SUCCESS)
    }

    /// The instance a new thread starts on: `--instance` (refused when a managed
    /// `model.provider` lock names something else), else the instance `model.provider`
    /// names when no `--provider` is given (#669); `None` with `--resume`.
    fn instance(args: &ChatArgs) -> Result<Option<String>, String> {
        if let Some(id) = &args.instance {
            let label = match Self::api_instance(Some(id)) {
                Some(api) => api.label(),
                None => format!("cli:{id}"),
            };
            if let Some(reason) = LayeredSettings::model_conflict(Some(&label), None, None) {
                return Err(reason);
            }
            return Ok(Some(id.clone()));
        }
        if args.resume.is_some() || args.fork.is_some() {
            return Ok(None);
        }
        let (_, named) = ModelHelpers::settings_and_default(
            &args.llm,
            &ModelHelpers::env,
            &ModelHelpers::instances,
        )?;
        Ok(named.map(|named| match named {
            DefaultProvider::Api(account) => account.instance.unwrap_or_default(),
            DefaultProvider::Cli(id) => id,
        }))
    }

    /// `model.name`, which goes with `model.provider`: not with an `--instance`.
    fn default_model(args: &ChatArgs) -> Option<String> {
        let named = args.instance.is_some();
        (!named)
            .then(|| ModelSettings::env_model(&ModelHelpers::env))
            .flatten()
    }

    /// The named API instance `id` names (`None` for a CLI instance or none).
    fn api_instance(id: Option<&str>) -> Option<ApiInstance> {
        ProviderInstances::load().ok()?.get(id?)?.api()
    }

    /// `true` when `resume` names a thread that runs on a CLI instance.
    fn is_cli_thread(store: &ThreadStore, resume: Option<&str>) -> bool {
        resume
            .and_then(|id| store.load(id).ok())
            .is_some_and(|(header, ..)| CliStates::instance_of(&header.provider).is_some())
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
        item: Option<&ForgeItem>,
        instance: Option<&str>,
    ) -> Result<(ThreadLock, ThreadHeader, AgentThread, usize, Option<String>), String> {
        if let Some(id) = &args.resume {
            let lock = store.lock(id).map_err(|err| err.to_string())?;
            let loaded = store.load(id).map_err(|err| err.to_string())?;
            let (header, thread, saved, handoff) = Self::move_thread(args, store, root, loaded)?;
            return Ok((lock, header, thread, saved, handoff));
        }
        if let Some(id) = &args.fork {
            // A model that cannot run must not leave a copy.
            let (source, ..) = store.load(id).map_err(|err| err.to_string())?;
            let target = Self::switched(args, source.clone())?;
            if target.provider != source.provider
                && let Some(account) = ApiAccount::parse(&target.provider)
            {
                Self::require_key(args, &account)?;
            }
            let forked = Self::fork_thread(store, root, id)?;
            let lock = store.lock(&forked.0.id).map_err(|err| err.to_string())?;
            let (header, thread, saved, handoff) = Self::move_thread(args, store, root, forked)?;
            return Ok((lock, header, thread, saved, handoff));
        }
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(&args.scope);
        if !root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let (settings, account) = match Self::api_instance(instance) {
            // A named API instance: `--model` (required for OpenAI and OpenRouter) on its key.
            Some(api) => {
                let effort = ModelHelpers::effort(&args.llm, &ModelHelpers::env);
                let model = args.llm.model.clone();
                let model = model.or_else(|| Self::default_model(args));
                let settings = ModelSettings::new(api.provider, model, &effort)
                    .map_err(|err| format!("{err} (use --model)"))?;
                (settings, ApiAccount::parse(&api.label()))
            }
            None => (Self::settings(args)?, None),
        };
        let account = account.unwrap_or_else(|| ApiAccount::of(settings.provider));
        Self::require_key(args, &account)?;
        let id = connor_backend::scope::NewId::next();
        let goal = match item {
            Some(item) if args.goal.trim().is_empty() => ForgeStart::goal(item),
            _ => args.goal.clone(),
        };
        let worktree = match item {
            _ if args.no_worktree => None,
            Some(item) => ForgeStart::worktree(root, &id, item).map_err(|err| err.to_string())?,
            None => WorktreeHelpers::create(NewWorktree {
                root,
                thread_id: &id,
                from: None,
            })
            .map_err(|err| err.to_string())?,
        };
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: goal.clone(),
            provider: account.label(),
            model: settings.model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let mut thread = AgentThread::new(id, scope, goal);
        if let Some(item) = item {
            // The issue text is the first message; with a message given, its context.
            if args.message.is_some() {
                thread.add_context(&ForgeStart::first_message(item));
            }
        }
        store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        if let Some(item) = item {
            ForgeStart::save(root, &header.id, item).map_err(|err| err.to_string())?;
        }
        let lock = store.lock(&header.id).map_err(|err| err.to_string())?;
        Ok((lock, header, thread, 0, None))
    }

    /// A fork of thread `source_id`: a new thread with its own ID, the source as parent
    /// and a worktree branched from the source branch tip. Written to the store.
    pub(crate) fn fork_thread(
        store: &ThreadStore,
        root: &Path,
        source_id: &str,
    ) -> Result<(ThreadHeader, AgentThread, usize), String> {
        let (source_header, source, _) = store.load(source_id).map_err(|err| err.to_string())?;
        let id = connor_backend::scope::NewId::next();
        let mut thread = ForkHelpers::fork(ForkInput {
            source: &source,
            new_id: id.clone(),
            keep: None,
            scope: None,
            goal: None,
        })?;
        let worktree = Self::fork_worktree(root, &id, source_header.worktree.as_ref())?;
        let header = ThreadHeader {
            title: source_header.label().map(|label| format!("{label} (fork)")),
            id,
            goal: thread.goal.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: ThreadOrigin::Forked {
                parent: source_header.id.clone(),
            },
            worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
            ..source_header
        };
        let cli = CliStates::instance_of(&header.provider).map(str::to_string);
        if cli.is_some() {
            let _ = HandoffHelpers::seed_cli_fork(&mut thread);
        }
        store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        if let Some(instance) = cli {
            CliStates::new(root)
                .create(&header.id, &instance)
                .map_err(|err| format!("cannot save the CLI state: {err}"))?;
        }
        let saved = thread.messages.len();
        Ok((header, thread, saved))
    }

    /// Branches a fork's worktree from the source branch tip; uncommitted changes stay in
    /// the source.
    fn fork_worktree(
        root: &Path,
        id: &str,
        source: Option<&ThreadWorktree>,
    ) -> Result<Option<ThreadWorktree>, String> {
        let Some(source) = source else {
            return Ok(None);
        };
        if WorktreeHelpers::is_dirty(root, source).unwrap_or(false) {
            Out::line(&format!(
                "! uncommitted changes in {} are not carried over",
                source.path
            ));
        }
        WorktreeHelpers::create(NewWorktree {
            root,
            thread_id: id,
            from: Some(&source.branch),
        })
        .map_err(|err| err.to_string())
    }

    /// The model for a new thread (see [`ModelHelpers::settings`]).
    fn settings(args: &ChatArgs) -> Result<ModelSettings, String> {
        ModelHelpers::settings(&args.llm, &ModelHelpers::env)
    }

    /// A new thread needs a key for its provider, unless the run is scripted.
    fn require_key(args: &ChatArgs, account: &ApiAccount) -> Result<(), String> {
        if args.scripted.is_some() {
            return Ok(());
        }
        ModelHelpers::require_account_key(account)
    }

    /// `--resume` or `--fork` with `--provider` or `--model`: the thread runs on that model
    /// from now on. Another provider gets the history handoff (#544), whose notice is last.
    fn move_thread(
        args: &ChatArgs,
        store: &ThreadStore,
        root: &Path,
        (from, mut thread, mut saved): (ThreadHeader, AgentThread, usize),
    ) -> Result<(ThreadHeader, AgentThread, usize, Option<String>), String> {
        let header = Self::switched(args, from.clone())?;
        if header != from {
            store.set_header(&header).map_err(|err| err.to_string())?;
        }
        let handoff = HandoffHelpers::switch(root, &from, &header, &mut thread)
            .map_err(|err| err.to_string())?;
        if handoff.is_some() {
            saved = store
                .save(&mut thread, saved)
                .map_err(|err| err.to_string())?;
        }
        Ok((header, thread, saved, handoff))
    }

    /// `header` with the model that `--provider` and `--model` name. Writes nothing.
    fn switched(args: &ChatArgs, header: ThreadHeader) -> Result<ThreadHeader, String> {
        if args.llm.provider.is_none() && args.llm.model.is_none() {
            return Ok(header);
        }
        ModelHelpers::check_locks(&args.llm)?;
        let current = ApiAccount::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}` in thread", header.provider))?;
        // `--provider` leaves a named instance for the provider's own key.
        let account = args.llm.provider.map_or_else(
            || current.clone(),
            |p| ApiAccount::of(ProviderArg::provider(p)),
        );
        let model = args
            .llm
            .model
            .clone()
            .or_else(|| (account == current).then(|| header.model.clone()));
        let effort = ModelHelpers::effort(&args.llm, &ModelHelpers::env);
        let settings = ModelSettings::new(account.provider, model, &effort)
            .map_err(|err| format!("{err} (use --model)"))?;
        Ok(ThreadHeader {
            provider: account.label(),
            model: settings.model,
            ..header
        })
    }

    /// A client that answers with the turns of a script file (`--scripted`, tests): a
    /// JSON array of `{ "content": [blocks], "stop": "end_turn" }`, in order.
    pub(crate) fn scripted_client(path: &Path) -> Result<Arc<ModelClient>, String> {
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
        Ok(Arc::new(ModelClient::Scripted(ScriptedClient::new(
            responses,
        ))))
    }

    fn client(args: &ChatArgs, header: &ThreadHeader) -> Result<Arc<ModelClient>, String> {
        if let Some(path) = &args.scripted {
            return Self::scripted_client(path);
        }
        let account = ApiAccount::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}` in thread", header.provider))?;
        let effort = header
            .effort
            .clone()
            .unwrap_or_else(|| ModelHelpers::effort(&args.llm, &ModelHelpers::env));
        if account.instance.is_some() {
            // A named instance: its own key only (`keyEnv`); never the provider's.
            return ModelPool::from_env(&effort)
                .account_client(&account, Some(&effort))
                .map_err(|err| err.to_string());
        }
        ModelSettings::new(account.provider, Some(header.model.clone()), &effort)
            .and_then(|settings| settings.client())
            .map(Arc::new)
            .map_err(|err| err.to_string())
    }
}

/// What the session's [`AgentRunner`]s share.
struct RunnerParts<'a> {
    client: &'a ModelClient,
    config: &'a HarnessConfig,
    model: String,
    max_steps: usize,
    compact_at_tokens: u64,
}

impl RunnerParts<'_> {
    fn runner<'r>(&'r self, workspace_root: &'r Path, saver: &'r ThreadSaver) -> AgentRunner<'r> {
        AgentRunner {
            client: self.client,
            workspace_root,
            config: self.config,
            model: &self.model,
            limits: RunLimits {
                max_steps: self.max_steps,
                compact_at_tokens: self.compact_at_tokens,
                ..RunLimits::default()
            },
            saver: Some(saver),
            threads: None,
        }
    }
}

struct Session<'a> {
    runner: RunnerParts<'a>,
    /// Canonical repo root (thread logs live here).
    root: &'a Path,
    /// Where the agent works: the thread's worktree, or `root`.
    thread_root: PathBuf,
    /// Saves the thread: after each step of a run and at its end.
    saver: ThreadSaver,
    /// Keeps other processes from writing this thread while the session is on it.
    _lock: ThreadLock,
    header: ThreadHeader,
    thread: AgentThread,
    usage: Usage,
    /// Change requests already shown (or filed before this session).
    shown: std::collections::HashSet<String>,
}

impl Session<'_> {
    async fn run(&mut self, message: Option<&str>) -> Result<(), String> {
        if self.thread.pending.is_some() {
            self.decide_and_resume().await?;
        }
        match message {
            Some(message) => self.turn(message).await,
            None => Ok(()),
        }
    }

    async fn turn(&mut self, text: &str) -> Result<(), String> {
        let mut usage = Usage::default();
        let mut live = LiveLine::default();
        let result = self
            .runner
            .runner(&self.thread_root, &self.saver)
            .send(&mut self.thread, text, &mut |event| {
                Render::event(&event, &mut usage, &mut live);
            })
            .await;
        live.end();
        self.add_usage(usage);
        self.after(result).await
    }

    async fn decide_and_resume(&mut self) -> Result<(), String> {
        while let Some(pending) = &self.thread.pending {
            let decision = match pending.approval() {
                Approval::Question {
                    question, choices, ..
                } => {
                    let choice = Input::choice(question, choices)?;
                    self.thread.pending_answer =
                        choice.map(|choice| QuestionAnswer { choice, note: None });
                    match choice {
                        Some(_) => Decision::AllowOnce,
                        None => Decision::Deny,
                    }
                }
                approval => Input::decision(approval)?,
            };
            let mut usage = Usage::default();
            let mut live = LiveLine::default();
            let input = DecideInput {
                header: &self.header,
                thread: &mut self.thread,
                decision,
            };
            let result = self
                .runner
                .runner(&self.thread_root, &self.saver)
                .decide(input, &mut |event| {
                    Render::event(&event, &mut usage, &mut live);
                })
                .await;
            live.end();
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
                "⇢ change request {} for `{}`: {} (open it with `/requests` in `connor tui`)",
                r.id, r.component, r.title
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
        match &result {
            Ok(RunEnd::Paused(_)) => TerminalNotify::run_ended(&self.thread.goal, true),
            Ok(RunEnd::Done(_)) => TerminalNotify::run_ended(&self.thread.goal, false),
            _ => {}
        }
        Self::report(result)?;
        self.decide_and_resume().await
    }

    /// Every run end is already shown through events; only errors stop the session.
    fn report(result: Result<RunEnd, connor_backend::agent::AgentError>) -> Result<(), String> {
        result.map(|_| ()).map_err(|err| err.to_string())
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
        self.saver
            .save(&mut self.thread)
            .map_err(|err| err.to_string())
    }
}

/// What kind of piece the open output line holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    Reasoning,
    Text,
}

/// The output line of a model call that streams: its pieces are written as they come,
/// with no line end, so the next event must first end the line.
#[derive(Debug, Default)]
pub(crate) struct LiveLine {
    open: Option<Piece>,
    /// The text of this model call is on screen: its `Message` is not printed again.
    text_shown: bool,
}

impl LiveLine {
    /// The mark in front of streamed reasoning.
    const REASONING: &'static str = "~ ";

    /// What to write for `event` before anything else, and whether the event still
    /// prints its own line.
    fn step(&mut self, event: &AgentEvent) -> (String, bool) {
        match event {
            AgentEvent::ReasoningDelta { text } => {
                let lead = match self.open.replace(Piece::Reasoning) {
                    Some(Piece::Reasoning) => String::new(),
                    Some(Piece::Text) => format!("\n{}", Self::REASONING),
                    None => Self::REASONING.to_string(),
                };
                // A piece may hold line ends: each line keeps the mark.
                let text = text.replace('\n', &format!("\n{}", Self::REASONING));
                (format!("{lead}{text}"), false)
            }
            AgentEvent::MessageDelta { text } => {
                let lead = match self.open.replace(Piece::Text) {
                    Some(Piece::Reasoning) => "\n",
                    Some(Piece::Text) | None => "",
                };
                self.text_shown = true;
                (format!("{lead}{text}"), false)
            }
            AgentEvent::StreamReset => {
                self.text_shown = false;
                (
                    format!(
                        "{}! the connection to the model broke; the reply starts again\n",
                        self.close()
                    ),
                    false,
                )
            }
            AgentEvent::Message { .. } => (self.close().to_string(), !self.text_shown),
            // Every model call ends with a phase change.
            AgentEvent::Phase(_) => {
                self.text_shown = false;
                (self.close().to_string(), true)
            }
            _ => (self.close().to_string(), true),
        }
    }

    /// Ends the open line, if any.
    fn close(&mut self) -> &'static str {
        match self.open.take() {
            Some(_) => "\n",
            None => "",
        }
    }

    /// The run ended: ends the open line.
    pub(crate) fn end(&mut self) {
        Out::text(self.close());
    }
}

pub(crate) struct Render;

impl Render {
    pub(crate) fn event(event: &AgentEvent, usage: &mut Usage, live: &mut LiveLine) {
        let (lead, shown) = live.step(event);
        if !lead.is_empty() {
            Out::text(&lead);
        }
        if !shown {
            return;
        }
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
                "⇣ compacted: ~{tokens_before} → ~{tokens_after} tokens ({removed_messages} older message(s) into a {}-char summary)",
                summary.len()
            )),
            AgentEvent::Pruned {
                results,
                chars_before,
                chars_after,
            } => Out::line(&format!(
                "⇣ pruned {results} old tool result(s) ({chars_before} → {chars_after} chars)"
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
                    .map_or_default(|t| format!(": {}", Self::short(t, SHOWN_RESULT_CHARS)))
            )),
            AgentEvent::Usage { usage: u, .. } => {
                usage.input_tokens += u.input_tokens;
                usage.output_tokens += u.output_tokens;
                usage.cache_read_tokens += u.cache_read_tokens;
                usage.cache_write_tokens += u.cache_write_tokens;
            }
            AgentEvent::Done { stop } => match stop {
                StopReason::EndTurn | StopReason::ToolUse => {}
                StopReason::MaxTokens => Out::line("! stopped: the replies kept reaching the model's output limit"),
                StopReason::ContextFull => Out::line("! stopped: the model's context window is full"),
                StopReason::Refusal(why) => Out::line(&format!("! declined: {why}")),
            },
            AgentEvent::StepLimit { steps } => Out::line(&format!(
                "! stopped after {steps} model calls; continue with `--resume`"
            )),
            AgentEvent::Proposal { proposal } => match proposal {
                Some(proposal) => {
                    for line in proposal.lines() {
                        Out::line(&format!("▤ {line}"));
                    }
                }
                None => Out::line("▤ plan cleared"),
            },
            AgentEvent::Todo { items } => {
                Out::line("☐ todo:");
                for item in items {
                    Out::line(&format!("  {} {}", item.status.mark(), item.text));
                }
            }
            // The pieces are written by `LiveLine`; the phase and a child's progress (the
            // TUI shows it as one status line) are not shown.
            AgentEvent::DelegateProgress { .. }
            | AgentEvent::UserMessage { .. }
            | AgentEvent::ThreadsWaiting { .. }
            // Only `connor tui` keeps a run open for it.
            | AgentEvent::Background { .. }
            | AgentEvent::MessageDelta { .. }
            | AgentEvent::ReasoningDelta { .. }
            | AgentEvent::StreamReset
            | AgentEvent::Phase(_) => {}
        }
    }

    fn short(text: &str, max: usize) -> String {
        let one_line = text.trim().replace('\n', " ⏎ ");
        TextHelpers::clip(Clip {
            text: &one_line,
            limit: Limit::Chars(max),
            mark: "…",
        })
    }
}

pub(crate) struct Input;

impl Input {
    /// `None` at end of input.
    pub(crate) fn read(prompt: &str) -> Result<Option<String>, String> {
        Out::text(prompt);
        let mut line = String::new();
        let n = std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|err| format!("cannot read input: {err}"))?;
        Ok((n > 0).then_some(line))
    }

    /// The agent's question: the 0-based choice, or `None` when the agent decides.
    fn choice(question: &str, choices: &[QuestionChoice]) -> Result<Option<usize>, String> {
        Out::line(&format!("? the agent asks: {question}"));
        for (at, choice) in choices.iter().enumerate() {
            let detail = choice.detail.as_deref().unwrap_or("");
            Out::line(&format!("  {}. {}  {detail}", at + 1, choice.label));
        }
        loop {
            let ask = format!("  1-{}, or Enter to let the agent decide > ", choices.len());
            let Some(answer) = Self::read(&ask)? else {
                return Ok(None);
            };
            match answer.trim() {
                "" => return Ok(None),
                typed => {
                    if let Some(at) = typed.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                        && at < choices.len()
                    {
                        return Ok(Some(at));
                    }
                }
            }
        }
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
            Approval::Fetch { host, url } => (
                format!("read `{url}`; an allow holds for every page of `{host}` in this thread"),
                "always = the same as once",
            ),
            Approval::TurnGate { reason } => (
                format!(
                    "the turn-end gate holds this turn: {reason}\n  once or always overrides it; deny sends the model back"
                ),
                "always = the same as once",
            ),
            Approval::Question { question, .. } => (question.clone(), "always = the same as once"),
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

pub(crate) struct Out;

impl Out {
    /// Where the thread works and how to take its work.
    pub(crate) fn worktree(worktree: Option<&ThreadWorktree>) {
        Out::line(&match worktree {
            Some(w) => format!(
                "worktree {} · branch {} (Connor never merges it: `git merge {}` or open a PR)",
                w.path, w.branch, w.branch
            ),
            None => "worktree: none (the thread works in the main tree)".to_string(),
        });
    }

    pub(crate) fn line(text: &str) {
        let _ = writeln!(std::io::stdout(), "{text}");
    }

    fn text(text: &str) {
        let mut stdout = std::io::stdout();
        let _ = write!(stdout, "{text}");
        let _ = stdout.flush();
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::agent::RunMachine;

    use super::*;

    /// What `connor chat` writes for a run of events, without the events' own lines.
    fn written(events: &[AgentEvent]) -> (String, Vec<bool>) {
        let mut live = LiveLine::default();
        let mut out = String::new();
        let mut shown = Vec::new();
        for event in events {
            let (lead, show) = live.step(event);
            out.push_str(&lead);
            shown.push(show);
        }
        out.push_str(live.close());
        (out, shown)
    }

    #[test]
    fn stream_pieces_are_written_live_and_the_full_message_is_not_repeated() {
        let delta = |t: &str| AgentEvent::MessageDelta {
            text: t.to_string(),
        };
        let reasoning = |t: &str| AgentEvent::ReasoningDelta {
            text: t.to_string(),
        };
        let message = |t: &str| AgentEvent::Message {
            text: t.to_string(),
        };
        let phase = || AgentEvent::Phase(RunMachine::default().view());
        let (out, shown) = written(&[
            reasoning("plan\nthe "),
            reasoning("work"),
            delta("Hel"),
            delta("lo"),
            message("Hello"),
            phase(),
            // The next call does not stream: its message is printed.
            message("Whole."),
        ]);
        assert_eq!(out, "~ plan\n~ the work\nHello\n");
        assert_eq!(shown, [false, false, false, false, false, true, true]);

        let (out, shown) = written(&[delta("par"), AgentEvent::StreamReset, delta("full")]);
        assert_eq!(
            out,
            "par\n! the connection to the model broke; the reply starts again\nfull\n"
        );
        assert_eq!(shown, [false, false, false]);
    }
}
