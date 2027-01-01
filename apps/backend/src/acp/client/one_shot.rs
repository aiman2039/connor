//! A read-only one-shot turn on a CLI instance, for the structured asks (`/review`,
//! `/init`, `/bisect`) that API providers answer with one model call.
//!
//! Each prompt is a new session in an empty scratch folder (no repo files, no Connor MCP
//! tools) with a [`CliScope::read_only`] scope: every permission request (read, write,
//! command, fetch, other) is refused. The agent's text is the answer. A turn that does not
//! end within the time limit is stopped and is an error, never an answer.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use super::{CliError, CliEvent, CliScope, CliTurn};
use crate::agent::{AgentEvent, Decision};
use crate::llm::{
    CliLaunch, InstanceHost, ModelClient, OneShotClient, OneShotFuture, ProviderInstances,
    StopReason,
};

/// Time for one ask, session start included.
const ASK_TIMEOUT: Duration = Duration::from_mins(5);

/// Asks a CLI instance one prompt at a time.
#[derive(Clone)]
pub struct CliOneShot {
    launch: CliLaunch,
    timeout: Duration,
}

impl CliOneShot {
    pub fn new(launch: CliLaunch) -> Self {
        let mut launch = launch;
        if launch.driver == crate::llm::InstanceDriver::CursorCli {
            launch.trust_cursor();
            launch.mode = "ask".to_string();
        }
        Self {
            launch,
            timeout: ASK_TIMEOUT,
        }
    }

    /// The configured instance `id` when it can start now, or why not.
    pub fn for_instance(id: &str, host: &dyn InstanceHost) -> Result<Self, String> {
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let instance = instances
            .get(id)
            .ok_or_else(|| format!("no CLI instance `{id}` is configured"))?;
        let launch = instance
            .launch(host)
            .map_err(|reason| format!("CLI instance `{id}` is unavailable: {reason}"))?;
        Ok(Self::new(launch))
    }

    /// [`Self::new`] with another time limit (tests).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// A model client that sends each request as one prompt: for
    /// [`crate::llm::StructuredHelpers`], which parses and repairs the answer as it does for
    /// an API model. Requests with tools are refused.
    pub fn client(self) -> Arc<ModelClient> {
        let label = format!("cli:{}", self.launch.instance);
        let asker = Arc::new(self);
        Arc::new(ModelClient::OneShot(OneShotClient::new(
            label,
            Arc::new(move |prompt: String| {
                let asker = Arc::clone(&asker);
                Box::pin(async move { asker.ask(&prompt).await.map_err(|err| err.to_string()) })
                    as OneShotFuture
            }),
        )))
    }

    /// The agent's reply text to `prompt`.
    pub async fn ask(&self, prompt: &str) -> Result<String, CliError> {
        let scratch = Scratch::new()?;
        let scope = CliScope::read_only(&scratch.0).map_err(|err| CliError::Start {
            reason: format!("cannot use the scratch folder: {err}"),
        })?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let turn = CliTurn {
            launch: &self.launch,
            scope: &scope,
            resume: None,
            prompt,
            images: &[],
            cancel: None,
            // A scratch session: no repo to keep the quota in.
            quota_root: None,
            mcp: None,
            inbox: None,
            background: false,
        }
        .run(tx);
        let collect = async {
            let mut said = Vec::new();
            while let Some(event) = rx.recv().await {
                match event {
                    CliEvent::Agent(AgentEvent::Message { text }) => said.push(text),
                    // The read-only scope refuses before asking; deny anyway.
                    CliEvent::Ask { reply, .. } => {
                        let _ = reply.send(Decision::Deny);
                    }
                    _ => {}
                }
            }
            said
        };
        // Dropping the turn on timeout kills the adapter process.
        let (end, said) = tokio::time::timeout(self.timeout, async { tokio::join!(turn, collect) })
            .await
            .map_err(|_| CliError::Protocol {
                reason: format!(
                    "no answer from cli:{} after {} s; the ask was stopped",
                    self.launch.instance,
                    self.timeout.as_secs()
                ),
            })?;
        let end = end?;
        if end.cancelled {
            return Err(CliError::Protocol {
                reason: "the agent cancelled the turn".to_string(),
            });
        }
        if let StopReason::Refusal(reason) = &end.stop {
            return Err(CliError::Protocol {
                reason: format!("the agent refused: {reason}"),
            });
        }
        Ok(said.join("\n"))
    }
}

/// An empty folder for one ask; removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, CliError> {
        let dir =
            std::env::temp_dir().join(format!("connor-one-shot-{}", crate::scope::NewId::next()));
        std::fs::create_dir_all(&dir).map_err(|err| CliError::Start {
            reason: format!("cannot create {}: {err}", dir.display()),
        })?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::llm::InstanceDriver;

    #[test]
    fn cursors_trust_option_goes_to_the_agent_and_not_to_a_wrapper() {
        let argv = |words: &[&str]| {
            let launch = CliLaunch {
                instance: "cursor".to_string(),
                driver: InstanceDriver::CursorCli,
                argv: words.iter().map(ToString::to_string).collect(),
                env: BTreeMap::new(),
                mode: "agent".to_string(),
                model: None,
                preferred_models: Vec::new(),
                effort: None,
            };
            CliOneShot::new(launch).launch.argv.join(" ")
        };
        assert_eq!(argv(&["cursor-agent", "acp"]), "cursor-agent --trust acp");
        assert_eq!(
            argv(&["env", "X=1", "cursor-agent", "acp"]),
            "env X=1 cursor-agent --trust acp"
        );
        assert_eq!(argv(&["my-cursor"]), "my-cursor --trust");
    }

    #[tokio::test]
    async fn an_ask_that_does_not_end_in_time_is_an_error_and_never_an_answer() {
        // An adapter that never answers `initialize`.
        let launch = CliLaunch {
            instance: "silent".to_string(),
            driver: InstanceDriver::ClaudeCli,
            argv: vec!["/bin/sleep".to_string(), "30".to_string()],
            env: BTreeMap::new(),
            mode: "default".to_string(),
            model: None,
            preferred_models: Vec::new(),
            effort: None,
        };
        let started = std::time::Instant::now();
        let asker = CliOneShot::new(launch).with_timeout(Duration::from_secs(1));
        let err = asker.ask("go").await.unwrap_err();
        assert!(
            err.to_string().contains("no answer from cli:silent"),
            "{err}"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
