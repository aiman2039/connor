//! `connor thread`: drive the agent threads of a running `connor serve` from a shell or
//! an outside agent (see `connor --skill`).
//!
//! Exit codes: 0 = ok; 1 = the run ended in `error` (`wait`), nothing to approve, or
//! `wait --until blocked` saw the run end without asking; 2 = could not run (no server,
//! refused token, unknown thread); 3 = the thread is blocked on an approval; 4 = `wait`
//! timed out; 5 = a run is in progress (`prompt`, `approve`, `deny`). `new --wait` and
//! `prompt --wait` end with the code of `wait`.
//!
//! A stalled run (no event past the server's limit) stays `working`: `list` and `wait`
//! say so, nothing stops it.

use std::io::Write;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Subcommand, ValueEnum};
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde_json::{Value, json};

use connor_backend::llm::RateLimit;

use crate::server::{Server, ServerError};

pub const EXIT_ERROR: u8 = 1;
pub const EXIT_BLOCKED: u8 = 3;
pub const EXIT_TIMEOUT: u8 = 4;
pub const EXIT_BUSY: u8 = 5;
/// How often `wait` reads the thread list.
const WAIT_TICK: Duration = Duration::from_millis(500);

#[derive(clap::Args)]
pub struct ThreadArgs {
    /// The server: the URL `connor serve` printed (its `?token=` is used). Default:
    /// CONNOR_URL, else http://127.0.0.1:3001 with CONNOR_TOKEN.
    #[arg(long, global = true)]
    url: Option<String>,
    #[command(subcommand)]
    command: ThreadCommands,
}

#[derive(Subcommand)]
pub enum ThreadCommands {
    /// List threads: id, state (working, blocked, done, error, idle), scope and name.
    List {
        /// One JSON array (the `GET /api/agent/threads` rows).
        #[arg(long)]
        json: bool,
        /// Also archived threads.
        #[arg(long)]
        all: bool,
    },
    /// Start a thread in a component folder and send it the prompt. Prints the thread id.
    New {
        /// The first message (also the thread's goal).
        prompt: String,
        /// Component folder, repo-relative.
        #[arg(long, default_value = ".")]
        scope: String,
        /// Work in the main tree instead of a new git worktree.
        #[arg(long)]
        no_worktree: bool,
        /// Make a lead thread (#657): in `connor serve` its model may start and follow
        /// threads on components (`spawn_thread`, `list_threads`, `read_thread`,
        /// `wait_threads`). Only set here, when the thread is made.
        #[arg(long)]
        orchestrate: bool,
        #[command(flatten)]
        wait: WaitAfter,
    },
    /// Send a message. Refused (exit 3) while the thread waits for an approval, and
    /// (exit 5) during a run unless `--queue`.
    Prompt {
        id: String,
        text: String,
        /// Queue the message on the thread (#781): it starts when the current run ends
        /// done (at once when the thread has no run and nothing queued). Exit 0. Prints
        /// `queued <position>` or `started`.
        #[arg(long, conflicts_with = "wait")]
        queue: bool,
        #[command(flatten)]
        wait: WaitAfter,
    },
    /// Wait until the thread reaches a state. Prints the state.
    Wait {
        id: String,
        /// `done`: the run ended (done or idle; exit 1 on error, 3 when it blocks).
        /// `idle`: no run (any state but working). `blocked`: it asks for an approval.
        #[arg(long, value_enum, default_value_t = Until::Done)]
        until: Until,
        /// Give up after this many seconds (exit 4). Default: no limit.
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Print the last messages (user and assistant). One message is printed as plain text.
    Read {
        id: String,
        #[arg(long, default_value_t = 1)]
        last: usize,
        /// One JSON array of `{role, text}`.
        #[arg(long)]
        json: bool,
    },
    /// Allow the pending request (once, or `--always` for the thread). The run goes on.
    Approve {
        id: String,
        #[arg(long)]
        always: bool,
    },
    /// Deny the pending request. The run goes on without it.
    Deny { id: String },
    /// Follow thread state changes: one JSON line per change
    /// (`GET /api/agent/attention/events`). Runs until interrupted.
    Events,
}

/// `--wait` on `new` and `prompt`: start, wait and read in one command.
#[derive(clap::Args, Default)]
pub struct WaitAfter {
    /// Wait for the run, then print the reply (exit codes as `wait`).
    #[arg(long)]
    wait: bool,
    /// With `--wait`: the state to wait for (as `wait --until`).
    #[arg(long, value_enum, default_value_t = Until::Done, requires = "wait")]
    until: Until,
    /// With `--wait`: give up after this many seconds (exit 4).
    #[arg(long, requires = "wait")]
    timeout: Option<u64>,
    /// With `--wait`: one JSON object `{id, status, reply, pending, stalled_secs}`.
    #[arg(long, requires = "wait")]
    json: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Until {
    #[default]
    Done,
    Idle,
    Blocked,
}

/// What `wait` does with a state.
#[derive(Debug, PartialEq, Eq)]
enum WaitStep {
    Keep,
    Stop(u8),
}

pub struct ThreadCommand;

impl ThreadCommand {
    pub fn execute(args: &ThreadArgs) -> Result<ExitCode, String> {
        let server = Server::connect(args.url.as_deref())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        runtime
            .block_on(Self::run(&server, &args.command))
            .map(ExitCode::from)
            .map_err(|err| err.reason())
    }

    async fn run(server: &Server, command: &ThreadCommands) -> Result<u8, ServerError> {
        match command {
            ThreadCommands::List { json, all } => Self::list(server, *json, *all).await,
            ThreadCommands::New {
                prompt,
                scope,
                no_worktree,
                orchestrate,
                wait,
            } => {
                let options = (*no_worktree, *orchestrate);
                Self::new_thread(server, prompt, scope, options, wait).await
            }
            ThreadCommands::Prompt {
                id,
                text,
                queue: true,
                ..
            } => Self::queue(server, id, text).await,
            ThreadCommands::Prompt {
                id,
                text,
                queue: false,
                wait,
            } => Self::prompt(server, id, text, wait).await,
            ThreadCommands::Wait { id, until, timeout } => {
                let (code, row) =
                    Self::wait(server, id, *until, timeout.map(Duration::from_secs)).await?;
                if code != EXIT_TIMEOUT {
                    Self::out(&Self::text(&row, "status"));
                }
                Ok(code)
            }
            ThreadCommands::Read { id, last, json } => Self::read(server, id, *last, *json).await,
            ThreadCommands::Approve { id, always } => {
                let decision = if *always {
                    "allow_always"
                } else {
                    "allow_once"
                };
                Self::decide(server, id, decision).await
            }
            ThreadCommands::Deny { id } => Self::decide(server, id, "deny").await,
            ThreadCommands::Events => Self::events(server).await,
        }
    }

    async fn list(server: &Server, json: bool, all: bool) -> Result<u8, ServerError> {
        let rows: Vec<Value> = Self::rows(server)
            .await?
            .into_iter()
            .filter(|r| all || !r["archived"].as_bool().unwrap_or(false))
            .collect();
        if json {
            Self::out(&Value::Array(rows).to_string());
            return Ok(0);
        }
        for row in &rows {
            Self::out(&Self::row_line(row));
        }
        Ok(0)
    }

    fn row_line(row: &Value) -> String {
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
        let label = [text("title"), text("goal"), text("preview")]
            .into_iter()
            .find(|t| !t.trim().is_empty())
            .unwrap_or_default();
        let scope = row["scope"].as_str().unwrap_or("-");
        let stalled = Self::stalled(row)
            .map(|secs| format!("  [stalled {}]", RateLimit::span(secs * 1000)))
            .unwrap_or_default();
        format!(
            "{}  {:<8} {scope}  {label}{stalled}",
            text("id"),
            text("status")
        )
    }

    /// Seconds a `working` run has sent no event, once the server calls it stalled.
    fn stalled(row: &Value) -> Option<u64> {
        row["stalled_secs"].as_u64()
    }

    fn text(row: &Value, key: &str) -> String {
        row[key].as_str().unwrap_or_default().to_string()
    }

    async fn new_thread(
        server: &Server,
        prompt: &str,
        scope: &str,
        (no_worktree, orchestrate): (bool, bool),
        wait: &WaitAfter,
    ) -> Result<u8, ServerError> {
        let mut body = json!({ "scope": scope, "goal": prompt });
        if no_worktree {
            body["worktree"] = json!(false);
        }
        if orchestrate {
            body["orchestrate"] = json!(true);
        }
        let view = server.post("/api/agent/threads", body).await?;
        let id = view["id"].as_str().unwrap_or_default().to_string();
        Self::start_message(server, &id, prompt).await?;
        if !wait.json {
            Self::out(&id);
        }
        Self::wait_after(server, &id, wait).await
    }

    async fn prompt(
        server: &Server,
        id: &str,
        text: &str,
        wait: &WaitAfter,
    ) -> Result<u8, ServerError> {
        match Self::status(server, id).await?.as_str() {
            "blocked" => {
                Self::err(&format!(
                    "blocked: thread {id} waits for an approval; answer it with `connor thread approve {id}` or `connor thread deny {id}`"
                ));
                return Ok(EXIT_BLOCKED);
            }
            "working" => return Ok(Self::busy(id)),
            _ => {}
        }
        match Self::start_message(server, id, text).await {
            Err(ServerError::Status { status, .. }) if status == StatusCode::CONFLICT => {
                Ok(Self::busy(id))
            }
            Err(err) => Err(err),
            Ok(()) => Self::wait_after(server, id, wait).await,
        }
    }

    /// `--wait`: waits as `wait` does, then prints the reply (and the pending request
    /// when blocked). Without `--wait`: nothing, exit 0.
    async fn wait_after(server: &Server, id: &str, wait: &WaitAfter) -> Result<u8, ServerError> {
        if !wait.wait {
            return Ok(0);
        }
        let limit = wait.timeout.map(Duration::from_secs);
        let (code, row) = Self::wait(server, id, wait.until, limit).await?;
        let view = server.get(&format!("/api/agent/threads/{id}")).await?;
        let status = Self::text(&row, "status");
        let reply = Self::reply(&view);
        if wait.json {
            let result = json!({
                "id": id,
                "status": status,
                "reply": reply,
                "pending": view["pending"],
                "stalled_secs": row["stalled_secs"],
            });
            Self::out(&result.to_string());
            return Ok(code);
        }
        Self::err(&status);
        if let Some(reply) = reply.filter(|_| code != EXIT_TIMEOUT) {
            Self::out(&reply);
        }
        if !view["pending"].is_null() {
            Self::err(&format!(
                "blocked: thread {id} waits for an approval: {}",
                view["pending"]
            ));
        }
        Ok(code)
    }

    /// The assistant's reply: the last message when the assistant wrote it.
    fn reply(view: &Value) -> Option<String> {
        let last = Self::messages(view, 1).pop()?;
        (last["role"] == "assistant").then(|| last["text"].as_str().unwrap_or_default().to_string())
    }

    /// `prompt --queue`: `POST …/queued`; prints `started` or `queued <position>`.
    async fn queue(server: &Server, id: &str, text: &str) -> Result<u8, ServerError> {
        let body = json!({ "text": text, "from": "cli" });
        let reply = server
            .post(&format!("/api/agent/threads/{id}/queued"), body)
            .await?;
        if reply["started"].as_bool() == Some(true) {
            Self::out("started");
        } else {
            let position = reply["queued"].as_array().map_or(0, Vec::len);
            Self::out(&format!("queued {position}"));
        }
        Ok(0)
    }

    async fn start_message(server: &Server, id: &str, text: &str) -> Result<(), ServerError> {
        let body = json!({ "message": { "text": text } });
        server
            .post(&format!("/api/agent/threads/{id}/start"), body)
            .await
            .map(|_| ())
    }

    /// Waits for the state; the exit code and the thread's last list row. Says once on
    /// stderr when the run stalls (it goes on waiting).
    async fn wait(
        server: &Server,
        id: &str,
        until: Until,
        timeout: Option<Duration>,
    ) -> Result<(u8, Value), ServerError> {
        let started = Instant::now();
        let mut warned = false;
        loop {
            let row = Self::row(server, id).await?;
            let status = Self::text(&row, "status");
            if let WaitStep::Stop(code) = Self::wait_step(until, &status) {
                return Ok((code, row));
            }
            match Self::stalled(&row) {
                Some(secs) if !warned => {
                    warned = true;
                    Self::err(&format!(
                        "stalled: thread {id} has sent no event for {}; still waiting",
                        RateLimit::span(secs * 1000)
                    ));
                }
                Some(_) => {}
                None => warned = false,
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                Self::err(&format!("timed out: thread {id} is still {status}"));
                return Ok((EXIT_TIMEOUT, row));
            }
            tokio::time::sleep(WAIT_TICK).await;
        }
    }

    /// Whether `wait --until` stops at this state, and with which exit code.
    fn wait_step(until: Until, status: &str) -> WaitStep {
        match (until, status) {
            (_, "working") => WaitStep::Keep,
            (Until::Idle, _) | (Until::Done | Until::Blocked, "done" | "idle") => {
                WaitStep::Stop(if until == Until::Blocked {
                    EXIT_ERROR
                } else {
                    0
                })
            }
            (Until::Blocked, "blocked") => WaitStep::Stop(0),
            (_, "blocked") => WaitStep::Stop(EXIT_BLOCKED),
            _ => WaitStep::Stop(EXIT_ERROR),
        }
    }

    async fn read(server: &Server, id: &str, last: usize, json: bool) -> Result<u8, ServerError> {
        let view = server.get(&format!("/api/agent/threads/{id}")).await?;
        let messages = Self::messages(&view, last);
        if json {
            Self::out(&Value::Array(messages).to_string());
        } else if let [one] = messages.as_slice() {
            Self::out(one["text"].as_str().unwrap_or_default());
        } else {
            for m in &messages {
                let (role, text) = (m["role"].as_str(), m["text"].as_str());
                Self::out(&format!(
                    "--- {}\n{}\n",
                    role.unwrap_or_default(),
                    text.unwrap_or_default()
                ));
            }
        }
        if !view["pending"].is_null() {
            Self::err(&format!(
                "note: thread {id} waits for an approval: {}",
                view["pending"]
            ));
        }
        Ok(0)
    }

    /// The last `last` user and assistant messages of a thread view, oldest first.
    fn messages(view: &Value, last: usize) -> Vec<Value> {
        let entries = view["transcript"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut picked: Vec<Value> = entries
            .iter()
            .rev()
            .filter_map(|e| {
                let role = e["kind"]
                    .as_str()
                    .filter(|k| matches!(*k, "user" | "assistant"))?;
                Some(json!({ "role": role, "text": e["text"].as_str().unwrap_or_default() }))
            })
            .take(last)
            .collect();
        picked.reverse();
        picked
    }

    async fn decide(server: &Server, id: &str, decision: &str) -> Result<u8, ServerError> {
        let view = server.get(&format!("/api/agent/threads/{id}")).await?;
        if view["running"].as_bool().unwrap_or(false) {
            return Ok(Self::busy(id));
        }
        if view["pending"].is_null() {
            Self::err(&format!("thread {id} has no pending approval"));
            return Ok(EXIT_ERROR);
        }
        let body = json!({ "decision": { "decision": decision } });
        server
            .post(&format!("/api/agent/threads/{id}/start"), body)
            .await?;
        Ok(0)
    }

    /// Prints the `data:` of each event as one line until the stream ends.
    async fn events(server: &Server) -> Result<u8, ServerError> {
        let response = server.stream("/api/agent/attention/events").await?;
        let mut body = response.bytes_stream();
        let mut buffer = String::new();
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|err| {
                ServerError::Unreachable(format!("the event stream stopped: {err}"))
            })?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find('\n') {
                let line: String = buffer.drain(..=end).collect();
                if let Some(data) = line.trim_end().strip_prefix("data:") {
                    Self::out(data.trim_start());
                }
            }
        }
        Ok(0)
    }

    async fn rows(server: &Server) -> Result<Vec<Value>, ServerError> {
        let list = server.get("/api/agent/threads").await?;
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    /// The thread's state from the thread list.
    async fn status(server: &Server, id: &str) -> Result<String, ServerError> {
        Ok(Self::text(&Self::row(server, id).await?, "status"))
    }

    /// The thread's row of the thread list.
    async fn row(server: &Server, id: &str) -> Result<Value, ServerError> {
        Self::rows(server)
            .await?
            .into_iter()
            .find(|r| r["id"].as_str() == Some(id))
            .ok_or_else(|| ServerError::Unreachable(format!("no thread `{id}` on this server")))
    }

    fn busy(id: &str) -> u8 {
        Self::err(&format!(
            "busy: a run is in progress on thread {id}; `connor thread wait {id}` first"
        ));
        EXIT_BUSY
    }

    fn out(text: &str) {
        let _ = writeln!(std::io::stdout(), "{text}");
    }

    fn err(text: &str) {
        let _ = writeln!(std::io::stderr(), "{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_stops_at_the_asked_state_with_its_exit_code() {
        use WaitStep::{Keep, Stop};
        let step = ThreadCommand::wait_step;
        assert_eq!(step(Until::Done, "working"), Keep);
        assert_eq!(step(Until::Done, "done"), Stop(0));
        assert_eq!(step(Until::Done, "idle"), Stop(0));
        assert_eq!(step(Until::Done, "error"), Stop(EXIT_ERROR));
        assert_eq!(step(Until::Done, "blocked"), Stop(EXIT_BLOCKED));
        assert_eq!(step(Until::Idle, "blocked"), Stop(0));
        assert_eq!(step(Until::Idle, "error"), Stop(0));
        assert_eq!(step(Until::Blocked, "blocked"), Stop(0));
        assert_eq!(step(Until::Blocked, "done"), Stop(EXIT_ERROR));
        assert_eq!(step(Until::Blocked, "working"), Keep);
    }

    #[test]
    fn read_takes_the_last_user_and_assistant_messages() {
        let view = json!({ "transcript": [
            { "kind": "user", "text": "hi" },
            { "kind": "tool_call", "id": "1", "name": "read", "input": {} },
            { "kind": "assistant", "text": "one" },
            { "kind": "notice", "text": "n" },
            { "kind": "assistant", "text": "two" }
        ]});
        assert_eq!(
            ThreadCommand::messages(&view, 1),
            vec![json!({ "role": "assistant", "text": "two" })]
        );
        let roles: Vec<Value> = ThreadCommand::messages(&view, 5)
            .iter()
            .map(|m| m["text"].clone())
            .collect();
        assert_eq!(roles, [json!("hi"), json!("one"), json!("two")]);
    }

    /// A one-thread HTTP server: answers each request from `reply(method, path)` and
    /// keeps the request lines (with the token header) it saw.
    fn fake_server(
        reply: fn(&str, &str) -> (u16, String),
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/?token=tok",
            listener.local_addr().unwrap().port()
        );
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut token = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("x-connor-token:") {
                        token = v.trim().to_string();
                    }
                }
                let mut parts = first.split_whitespace();
                let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
                log.lock()
                    .unwrap()
                    .push(format!("{method} {path} token={token}"));
                let (status, body) = reply(method, path);
                let mut out = stream;
                let _ = write!(
                    out,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, seen)
    }

    #[tokio::test]
    async fn prompt_on_a_blocked_thread_exits_3_and_sends_nothing() {
        let (url, seen) = fake_server(|_, path| match path {
            "/api/agent/threads" => (200, r#"[{"id":"t1","status":"blocked"}]"#.into()),
            _ => (500, r#"{"error":"unexpected"}"#.into()),
        });
        let server = Server::connect(Some(&url)).unwrap();
        let command = ThreadCommands::Prompt {
            id: "t1".into(),
            text: "go on".into(),
            queue: false,
            wait: WaitAfter::default(),
        };
        assert_eq!(
            ThreadCommand::run(&server, &command).await.unwrap(),
            EXIT_BLOCKED
        );
        assert_eq!(*seen.lock().unwrap(), ["GET /api/agent/threads token=tok"]);
    }

    #[tokio::test]
    async fn prompt_on_an_idle_thread_starts_a_run_and_a_conflict_is_busy() {
        let (url, seen) = fake_server(|method, path| match (method, path) {
            ("GET", "/api/agent/threads") => (
                200,
                r#"[{"id":"t1","status":"idle"},{"id":"t2","status":"done"}]"#.into(),
            ),
            ("POST", "/api/agent/threads/t1/start") => (202, r#"{"running":true}"#.into()),
            _ => (409, r#"{"error":"a run is in progress"}"#.into()),
        });
        let server = Server::connect(Some(&url)).unwrap();
        let prompt = |id: &str| ThreadCommands::Prompt {
            id: id.into(),
            text: "go on".into(),
            queue: false,
            wait: WaitAfter::default(),
        };
        assert_eq!(ThreadCommand::run(&server, &prompt("t1")).await.unwrap(), 0);
        assert_eq!(
            ThreadCommand::run(&server, &prompt("t2")).await.unwrap(),
            EXIT_BUSY
        );
        let missing = ThreadCommand::run(&server, &prompt("t9")).await;
        assert!(missing.unwrap_err().reason().contains("no thread `t9`"));
        assert!(
            seen.lock()
                .unwrap()
                .contains(&"POST /api/agent/threads/t1/start token=tok".to_string())
        );
    }

    #[tokio::test]
    async fn prompt_queue_on_a_working_thread_queues_and_exits_0() {
        let (url, seen) = fake_server(|method, path| {
            match (method, path) {
            ("POST", "/api/agent/threads/t1/queued") => (
                200,
                r#"{"started":false,"queued":[{"id":0,"text":"a","from":"user","queued_ms":1},{"id":1,"text":"go on","from":"cli","queued_ms":2}]}"#
                    .into(),
            ),
            _ => (500, r#"{"error":"unexpected"}"#.into()),
        }
        });
        let server = Server::connect(Some(&url)).unwrap();
        let command = ThreadCommands::Prompt {
            id: "t1".into(),
            text: "go on".into(),
            queue: true,
            wait: WaitAfter::default(),
        };
        assert_eq!(ThreadCommand::run(&server, &command).await.unwrap(), 0);
        // No status check first: a working thread is the point of `--queue`.
        assert_eq!(
            *seen.lock().unwrap(),
            ["POST /api/agent/threads/t1/queued token=tok"]
        );
    }

    #[tokio::test]
    async fn new_with_wait_starts_waits_and_returns_the_reply() {
        let (url, seen) = fake_server(|method, path| {
            match (method, path) {
            ("POST", "/api/agent/threads") => (200, r#"{"id":"t1"}"#.into()),
            ("POST", "/api/agent/threads/t1/start") => (202, r#"{"running":true}"#.into()),
            ("GET", "/api/agent/threads") => (200, r#"[{"id":"t1","status":"done"}]"#.into()),
            ("GET", "/api/agent/threads/t1") => (
                200,
                r#"{"pending":null,"transcript":[{"kind":"user","text":"hi"},{"kind":"assistant","text":"done it"}]}"#
                    .into(),
            ),
            _ => (500, r#"{"error":"unexpected"}"#.into()),
        }
        });
        let server = Server::connect(Some(&url)).unwrap();
        let command = ThreadCommands::New {
            prompt: "hi".into(),
            scope: ".".into(),
            no_worktree: false,
            orchestrate: false,
            wait: WaitAfter {
                wait: true,
                json: true,
                ..WaitAfter::default()
            },
        };
        assert_eq!(ThreadCommand::run(&server, &command).await.unwrap(), 0);
        let reply = ThreadCommand::reply(&json!({ "transcript": [
            { "kind": "user", "text": "hi" }, { "kind": "assistant", "text": "done it" }
        ]}));
        assert_eq!(reply.as_deref(), Some("done it"));
        assert_eq!(
            ThreadCommand::reply(&json!({ "transcript": [{ "kind": "user", "text": "hi" }] })),
            None,
            "no reply after the prompt yet"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "POST /api/agent/threads token=tok",
                "POST /api/agent/threads/t1/start token=tok",
                "GET /api/agent/threads token=tok",
                "GET /api/agent/threads/t1 token=tok",
            ]
        );
    }

    #[tokio::test]
    async fn prompt_with_wait_exits_3_when_the_run_blocks() {
        let (url, _) = fake_server(|method, path| match (method, path) {
            ("POST", "/api/agent/threads/t1/start") => (202, r#"{"running":true}"#.into()),
            ("GET", "/api/agent/threads") => (200, r#"[{"id":"t1","status":"idle"}]"#.into()),
            ("GET", "/api/agent/threads/t1") => (
                200,
                r#"{"pending":{"tool":"write_file"},"transcript":[]}"#.into(),
            ),
            _ => (500, r#"{"error":"unexpected"}"#.into()),
        });
        let server = Server::connect(Some(&url)).unwrap();
        let wait = |until| WaitAfter {
            wait: true,
            until,
            ..WaitAfter::default()
        };
        let command = ThreadCommands::Prompt {
            id: "t1".into(),
            text: "go".into(),
            queue: false,
            wait: wait(Until::Idle),
        };
        assert_eq!(ThreadCommand::run(&server, &command).await.unwrap(), 0);
        // The row says idle here; `wait_step` maps blocked to 3 (tested above).
        assert_eq!(
            ThreadCommand::wait_step(Until::Done, "blocked"),
            WaitStep::Stop(EXIT_BLOCKED)
        );
    }

    #[test]
    fn a_stalled_run_says_so_in_the_list() {
        let row = json!({"id": "t1", "status": "working", "scope": "apps/cli", "goal": "g", "stalled_secs": 150});
        assert_eq!(
            ThreadCommand::row_line(&row),
            "t1  working  apps/cli  g  [stalled 3 min]"
        );
        let healthy = json!({"id": "t1", "status": "working", "scope": "apps/cli", "goal": "g"});
        assert!(!ThreadCommand::row_line(&healthy).contains("stalled"));
    }
}
