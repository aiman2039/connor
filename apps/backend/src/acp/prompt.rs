//! Prompt content and permission requests between ACP and Connor.

use agent_client_protocol::Error;
use agent_client_protocol::schema::v1::{
    ContentBlock, EmbeddedResourceResource, PermissionOption, PermissionOptionKind,
    RequestPermissionOutcome, RequestPermissionResponse,
};

use crate::agent::{Approval, AttachmentHelpers, Decision};

const ALLOW_ONCE: &str = "allow_once";
const ALLOW_ALWAYS: &str = "allow_always";
const REJECT_ONCE: &str = "reject_once";

/// A prompt as Connor sends it: one text and the decoded images `(name, bytes)`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PromptInput {
    pub text: String,
    pub images: Vec<(Option<String>, Vec<u8>)>,
}

/// Turns ACP prompt blocks into the one text message Connor sends.
pub(super) struct PromptText;

impl PromptText {
    /// Text blocks as they are; resource links and embedded text resources as text with
    /// their URI. Image blocks become attached images (checked when they are attached).
    /// Audio and binary resources are not advertised and are named only.
    pub(super) fn join(blocks: &[ContentBlock]) -> Result<PromptInput, Error> {
        let parts: Vec<String> = blocks.iter().filter_map(Self::part).collect();
        let text = parts.join("\n\n");
        let images = blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Image(image) => Some(image),
                _ => None,
            })
            .map(|image| {
                let name = image
                    .uri
                    .as_deref()
                    .and_then(|uri| uri.rsplit('/').next())
                    .filter(|n| !n.is_empty())
                    .map(str::to_string);
                AttachmentHelpers::decode(name.as_deref().unwrap_or("image"), &image.data)
                    .map(|bytes| (name, bytes))
                    .map_err(|err| Error::invalid_params().data(serde_json::json!(err.to_string())))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if text.trim().is_empty() && images.is_empty() {
            return Err(Error::invalid_params().data(serde_json::json!("the prompt has no text")));
        }
        Ok(PromptInput { text, images })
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
            Approval::Fetch { host, url } => {
                format!("Read `{url}`? Allow holds for every page of `{host}` in this session")
            }
            Approval::TurnGate { reason } => format!(
                "The turn-end gate holds this turn. Allow overrides it; deny sends the model back.\n{reason}"
            ),
            // An ACP client offers only allow and deny: the choices are listed, and either
            // answer lets the agent decide (the TUI can pick one).
            Approval::Question {
                question, choices, ..
            } => format!(
                "The agent asks: {question}\n{}\nPick a choice in the Connor TUI; Allow or Deny here lets the agent decide.",
                choices
                    .iter()
                    .enumerate()
                    .map(|(i, c)| format!("{}. {}", i + 1, c.label))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        }
    }

    pub(super) fn options(approval: &Approval) -> Vec<PermissionOption> {
        let always = match approval {
            Approval::TurnGate { .. } => "Override the turn gate",
            Approval::Write { .. } => "Allow always (widen the scope)",
            Approval::Command { .. } => "Allow this command for the session",
            Approval::Unsandboxed { .. } => "Always run this command without the sandbox",
            Approval::Mcp { .. } => "Allow this MCP tool for the session",
            Approval::Fetch { .. } => "Allow this site for the session",
            Approval::Question { .. } => "Let the agent decide",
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
            PromptText::join(&blocks).unwrap().text,
            "Fix this.\n\n[resource: file:///r/main.rs]\n\n<resource uri=\"file:///r/lib.rs\">\nfn main() {}\n</resource>"
        );
        assert!(PromptText::join(&[ContentBlock::from("  ")]).is_err());
    }

    #[test]
    fn image_blocks_become_images() {
        use agent_client_protocol::schema::v1::ImageContent;
        let blocks = vec![
            ContentBlock::from("What is this?"),
            ContentBlock::Image(
                ImageContent::new("aGk=", "image/png").uri("file:///r/shot.png".to_string()),
            ),
        ];
        let input = PromptText::join(&blocks).unwrap();
        assert_eq!(input.text, "What is this?");
        assert_eq!(
            input.images,
            [(Some("shot.png".to_string()), b"hi".to_vec())]
        );
        let only = PromptText::join(&[ContentBlock::Image(ImageContent::new("aGk=", "image/png"))])
            .unwrap();
        assert_eq!((only.text.as_str(), only.images.len()), ("", 1));
        let bad = ContentBlock::Image(ImageContent::new("%%", "image/png"));
        assert!(PromptText::join(&[bad]).is_err());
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
