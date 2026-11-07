//! Prompt content and permission requests between ACP and Connor.

use agent_client_protocol::Error;
use agent_client_protocol::schema::v1::{
    ContentBlock, EmbeddedResourceResource, PermissionOption, PermissionOptionKind,
    RequestPermissionOutcome, RequestPermissionResponse,
};

use crate::agent::{Approval, Decision};

const ALLOW_ONCE: &str = "allow_once";
const ALLOW_ALWAYS: &str = "allow_always";
const REJECT_ONCE: &str = "reject_once";

/// Turns ACP prompt blocks into the one text message Connor sends.
pub(super) struct PromptText;

impl PromptText {
    /// Text blocks as they are; resource links and embedded text resources as text with
    /// their URI. Images, audio and binary resources are not advertised and are named only.
    pub(super) fn join(blocks: &[ContentBlock]) -> Result<String, Error> {
        let parts: Vec<String> = blocks.iter().filter_map(Self::part).collect();
        let text = parts.join("\n\n");
        if text.trim().is_empty() {
            return Err(Error::invalid_params().data(serde_json::json!("the prompt has no text")));
        }
        Ok(text)
    }

    fn part(block: &ContentBlock) -> Option<String> {
        match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            ContentBlock::ResourceLink(link) => Some(format!("[resource: {}]", link.uri)),
            ContentBlock::Resource(embedded) => match &embedded.resource {
                EmbeddedResourceResource::TextResourceContents(res) => Some(format!(
                    "<resource uri=\"{}\">\n{}\n</resource>",
                    res.uri, res.text
                )),
                EmbeddedResourceResource::BlobResourceContents(res) => {
                    Some(format!("[binary resource omitted: {}]", res.uri))
                }
                _ => None,
            },
            ContentBlock::Image(_) => Some("[image omitted: not supported]".to_string()),
            ContentBlock::Audio(_) => Some("[audio omitted: not supported]".to_string()),
            _ => None,
        }
    }
}

/// `session/request_permission` for a paused call, and the answer as a [`Decision`].
pub(super) struct PermissionView;

impl PermissionView {
    pub(super) fn title(approval: &Approval) -> String {
        match approval {
            Approval::Write { path, reason } => format!("Write `{path}`: {reason}"),
            Approval::Command { argv } => format!("Run `{}`", argv.join(" ")),
            Approval::Unsandboxed { argv, output } => format!(
                "The sandbox stopped a write by `{}`. Run it WITHOUT the sandbox?\n{output}",
                argv.join(" ")
            ),
            Approval::Mcp {
                server,
                tool,
                input,
            } => {
                format!("Call MCP tool `{tool}` of server `{server}` with {input}")
            }
        }
    }

    pub(super) fn options(approval: &Approval) -> Vec<PermissionOption> {
        let always = match approval {
            Approval::Write { .. } => "Allow always (widen the scope)",
            Approval::Command { .. } => "Allow this command for the session",
            Approval::Unsandboxed { .. } => "Always run this command without the sandbox",
            Approval::Mcp { .. } => "Allow this MCP tool for the session",
        };
        vec![
            PermissionOption::new(ALLOW_ONCE, "Allow once", PermissionOptionKind::AllowOnce),
            PermissionOption::new(ALLOW_ALWAYS, always, PermissionOptionKind::AllowAlways),
            PermissionOption::new(REJECT_ONCE, "Deny", PermissionOptionKind::RejectOnce),
        ]
    }

    /// Anything but a selected allow option denies: a cancelled request, an unknown
    /// option, or a failed request.
    pub(super) fn decision(response: Result<RequestPermissionResponse, Error>) -> Decision {
        let outcome = match response {
            Ok(response) => response.outcome,
            Err(err) => {
                tracing::warn!("permission request failed, denying: {err}");
                return Decision::Deny;
            }
        };
        match outcome {
            RequestPermissionOutcome::Selected(selected) => match &*selected.option_id.0 {
                ALLOW_ONCE => Decision::AllowOnce,
                ALLOW_ALWAYS => Decision::AllowAlways,
                _ => Decision::Deny,
            },
            _ => Decision::Deny,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::v1::{
        EmbeddedResource, ResourceLink, SelectedPermissionOutcome, TextResourceContents,
    };

    #[test]
    fn joins_text_and_resources() {
        let blocks = vec![
            ContentBlock::from("Fix this."),
            ContentBlock::ResourceLink(ResourceLink::new("main.rs", "file:///r/main.rs")),
            ContentBlock::Resource(EmbeddedResource::new(
                EmbeddedResourceResource::TextResourceContents(TextResourceContents::new(
                    "fn main() {}",
                    "file:///r/lib.rs",
                )),
            )),
        ];
        assert_eq!(
            PromptText::join(&blocks).unwrap(),
            "Fix this.\n\n[resource: file:///r/main.rs]\n\n<resource uri=\"file:///r/lib.rs\">\nfn main() {}\n</resource>"
        );
        assert!(PromptText::join(&[ContentBlock::from("  ")]).is_err());
    }

    #[test]
    fn maps_answers_to_decisions() {
        let pick = |id: &str| {
            Ok(RequestPermissionResponse::new(
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(id.to_string())),
            ))
        };
        assert_eq!(
            PermissionView::decision(pick(ALLOW_ONCE)),
            Decision::AllowOnce
        );
        assert_eq!(
            PermissionView::decision(pick(ALLOW_ALWAYS)),
            Decision::AllowAlways
        );
        assert_eq!(PermissionView::decision(pick(REJECT_ONCE)), Decision::Deny);
        assert_eq!(PermissionView::decision(pick("other")), Decision::Deny);
        assert_eq!(
            PermissionView::decision(Ok(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled
            ))),
            Decision::Deny
        );
        assert_eq!(
            PermissionView::decision(Err(Error::internal_error())),
            Decision::Deny
        );
        let kinds: Vec<_> = PermissionView::options(&Approval::Command {
            argv: vec!["make".to_string()],
        })
        .into_iter()
        .map(|o| o.kind)
        .collect();
        assert_eq!(
            kinds,
            [
                PermissionOptionKind::AllowOnce,
                PermissionOptionKind::AllowAlways,
                PermissionOptionKind::RejectOnce
            ]
        );
    }
}
