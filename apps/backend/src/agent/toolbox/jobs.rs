//! Commands in the background for the models that Connor calls itself: `run_command` with
//! `background`, and `command_output` to read or stop one. Only a thread with
//! [`AgentThread::jobs`] has them.
//!
//! At the end of the model's turn the run waits while a command goes on: a message of the
//! user goes to the model at once, and so does the end of a command.

use serde_json::{Value, json};

use super::tools::ToolHelpers;
use crate::agent::{AgentEvent, AgentThread, BackgroundKind, BackgroundTask};
use crate::llm::ToolSpec;
use crate::process::{JobView, ProcessJobs};

pub(in crate::agent) const OUTPUT_TOOL: &str = "command_output";

pub(in crate::agent) struct JobTools;

impl JobTools {
    /// Adds the tools to `specs`.
    pub fn offer(specs: &mut Vec<ToolSpec>) {
        if let Some(run) = specs.iter_mut().find(|s| s.name == "run_command") {
            run.description.push_str(
                " With `background: true` it returns an id at once and the command goes on while you work or talk to the user: use it for servers, watchers and long builds or tests. You hear when it ends.",
            );
            run.input_schema["properties"]["background"] = json!({ "type": "boolean" });
        }
        specs.push(ToolSpec {
            name: OUTPUT_TOOL.to_string(),
            description: "The state and the last output of a command that `run_command` started in the background. `stop: true` stops it. Do not call it again and again to wait: you hear when the command ends.".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "id": { "type": "string", "description": "The id `run_command` returned" },
                "stop": { "type": "boolean" } },
                "required": ["id"], "additionalProperties": false }),
        });
    }

    /// Runs `command_output`.
    pub fn output(jobs: Option<&ProcessJobs>, input: &Value) -> Result<String, String> {
        let jobs = jobs.ok_or("this thread runs no commands in the background")?;
        let id = input["id"].as_str().ok_or("`id` is missing")?;
        if input["stop"] == true {
            jobs.stop(id);
        }
        let job = jobs
            .look(id)
            .ok_or_else(|| format!("no background command `{id}`"))?;
        Ok(Self::text(&job))
    }

    pub fn text(job: &JobView) -> String {
        let state = job.ended.as_deref().unwrap_or("still running");
        format!(
            "{} `{}`: {state}\n{}",
            job.id,
            job.name,
            ToolHelpers::cap_tail(&job.output)
        )
    }

    pub fn event(jobs: &ProcessJobs, waits: bool) -> AgentEvent {
        let task = |job: JobView| BackgroundTask {
            id: job.id,
            name: job.name,
            kind: BackgroundKind::Command,
            call: None,
        };
        AgentEvent::Background {
            tasks: jobs.running().into_iter().map(task).collect(),
            waits,
        }
    }

    /// Tells the frontend what runs now, after a call that can change it.
    pub fn report(thread: &AgentThread, call: &str, on_event: &mut (dyn FnMut(AgentEvent) + Send)) {
        if let Some(jobs) = thread.jobs.as_deref()
            && (call == "run_command" || call == OUTPUT_TOOL)
        {
            on_event(Self::event(jobs, false));
        }
    }
}
