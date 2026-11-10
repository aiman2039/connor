//! Record real model calls and replay them offline.
//!
//! [`RecordingClient`] wraps any client and writes one JSON file per successful call
//! (`0001.json`, `0002.json`, … in call order) into a folder. Each file is a
//! [`RecordedCall`]: the request as Connor assembled it and the response as the client
//! returned it. [`ReplayClient`] loads such a folder and returns the responses in order,
//! with no network and no cost.
//!
//! A [`ModelRequest`] holds no API keys or headers: the adapters read keys from the
//! environment when they send. A recording therefore never contains credentials.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    ContentBlock, LlmError, Message, ModelClient, ModelDelta, ModelRequest, ModelResponse, ToolSpec,
};

/// The recording file format. Bump it when [`RecordedCall`] changes incompatibly.
const FORMAT_VERSION: u32 = 1;

/// One model call on disk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedCall {
    pub version: u32,
    pub request: RecordedPrompt,
    pub response: ModelResponse,
}

/// The assembled request exactly as the client received it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedPrompt {
    pub model: String,
    /// Hash of the normalized system prompt; see [`ReplayMatcher`].
    pub system_sha256: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
}

impl RecordedPrompt {
    fn from_request(request: &ModelRequest<'_>) -> Self {
        let ModelRequest {
            model,
            system,
            messages,
            tools,
            max_tokens,
        } = request;
        Self {
            model: (*model).to_string(),
            system_sha256: ReplayMatcher::system_hash(system),
            system: (*system).to_string(),
            messages: messages.to_vec(),
            tools: tools.to_vec(),
            max_tokens: *max_tokens,
        }
    }
}

/// Wraps a client and writes each successful call to `dir`. Failed calls are not
/// written, so a replay sees the same sequence the agent loop saw succeed.
pub struct RecordingClient {
    inner: Box<ModelClient>,
    dir: PathBuf,
    /// Serializes file numbering when calls overlap.
    lock: Mutex<()>,
}

impl RecordingClient {
    /// Creates `dir` when missing. Numbering continues after the files already in it,
    /// so several runs (or one server building a client per request) append to one
    /// recording.
    pub fn new(inner: ModelClient, dir: &Path) -> Result<Self, LlmError> {
        std::fs::create_dir_all(dir).map_err(|err| LlmError::Config {
            reason: format!("cannot create recording folder {}: {err}", dir.display()),
        })?;
        Ok(Self {
            inner: Box::new(inner),
            dir: dir.to_path_buf(),
            lock: Mutex::new(()),
        })
    }

    pub async fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        let response = Box::pin(self.inner.complete(request)).await?;
        self.write(request, &response)?;
        Ok(response)
    }

    /// Streams the wrapped call and records its full response; the pieces are not recorded.
    pub async fn stream(
        &self,
        request: &ModelRequest<'_>,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<ModelResponse, LlmError> {
        let response = Box::pin(self.inner.stream(request, on_delta)).await?;
        self.write(request, &response)?;
        Ok(response)
    }

    fn write(&self, request: &ModelRequest<'_>, response: &ModelResponse) -> Result<(), LlmError> {
        let call = RecordedCall {
            version: FORMAT_VERSION,
            request: RecordedPrompt::from_request(request),
            response: response.clone(),
        };
        let text = serde_json::to_string_pretty(&call).map_err(|err| LlmError::Decode {
            reason: format!("cannot encode recording: {err}"),
        })?;
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self
            .dir
            .join(format!("{:04}.json", ReplayFiles::next_index(&self.dir)?));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| {
                std::io::Write::write_all(&mut file, format!("{text}\n").as_bytes())
            })
            .map_err(|err| LlmError::Config {
                reason: format!("cannot write recording {}: {err}", path.display()),
            })
    }
}

/// Returns recorded responses in order and checks each request against its recording.
pub struct ReplayClient {
    dir: PathBuf,
    calls: Mutex<VecDeque<(String, RecordedCall)>>,
}

impl ReplayClient {
    /// Loads every `NNNN.json` file in `dir`, sorted by number.
    pub fn load(dir: &Path) -> Result<Self, LlmError> {
        let mut calls = VecDeque::new();
        for (name, path) in ReplayFiles::list(dir)? {
            let text = std::fs::read_to_string(&path).map_err(|err| LlmError::Config {
                reason: format!("cannot read recording {}: {err}", path.display()),
            })?;
            let call: RecordedCall =
                serde_json::from_str(&text).map_err(|err| LlmError::Decode {
                    reason: format!("invalid recording {}: {err}", path.display()),
                })?;
            if call.version != FORMAT_VERSION {
                return Err(LlmError::Config {
                    reason: format!(
                        "recording {} has format version {}, expected {FORMAT_VERSION}",
                        path.display(),
                        call.version
                    ),
                });
            }
            calls.push_back((name, call));
        }
        if calls.is_empty() {
            return Err(LlmError::Config {
                reason: format!("no recorded calls (NNNN.json) in {}", dir.display()),
            });
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            calls: Mutex::new(calls),
        })
    }

    /// Calls not yet replayed.
    pub fn remaining(&self) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        let (name, call) = self
            .calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .ok_or_else(|| LlmError::Replay {
                reason: format!(
                    "the agent made more model calls than were recorded in {}",
                    self.dir.display()
                ),
            })?;
        ReplayMatcher::check(&call.request, request).map_err(|reason| LlmError::Replay {
            reason: format!("{}: {reason}", self.dir.join(&name).display()),
        })?;
        Ok(call.response)
    }
}

/// Decides whether a live request is "the same" as a recorded one.
///
/// Compared, because they decide what the model saw and what the loop does next:
/// - the system prompt, by the hash of its normalized text;
/// - the message count, each message's role, and the kind of each content block
///   (text, tool use, tool result, image by media type and SHA-256);
/// - the tool names, in order.
///
/// Not compared, because they change between machines and runs without changing the
/// behavior under test:
/// - the model id and `max_tokens` (replay works under any model setting);
/// - message text and tool results, which hold command output, absolute paths of a
///   temporary repo, and timing;
/// - tool descriptions and schemas (wording edits must not break every fixture).
///
/// Normalization of the system prompt masks absolute paths (words that start with `/`
/// or `X:\` and contain a separator) as `<path>` and runs of 10 or more digits
/// (Unix timestamps in seconds or milliseconds) as `<num>`, so a recording made in one
/// temporary folder replays in another.
pub struct ReplayMatcher;

impl ReplayMatcher {
    pub fn system_hash(system: &str) -> String {
        let digest = Sha256::digest(Self::normalize(system).as_bytes());
        digest.iter().fold(String::with_capacity(64), |mut out, b| {
            out.push_str(&format!("{b:02x}"));
            out
        })
    }

    fn check(recorded: &RecordedPrompt, live: &ModelRequest<'_>) -> Result<(), String> {
        Self::check_system(recorded, live.system)?;
        Self::check_messages(&recorded.messages, live.messages)?;
        Self::check_tools(&recorded.tools, live.tools)
    }

    fn check_system(recorded: &RecordedPrompt, live: &str) -> Result<(), String> {
        let hash = Self::system_hash(live);
        if hash == recorded.system_sha256 {
            return Ok(());
        }
        let old = Self::normalize(&recorded.system);
        let new = Self::normalize(live);
        let line = old
            .lines()
            .zip(new.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| old.lines().count().min(new.lines().count()));
        Err(format!(
            "system prompt differs (sha256 {} recorded, {hash} now); first difference at line {}: recorded `{}`, now `{}`",
            recorded.system_sha256,
            line + 1,
            old.lines().nth(line).unwrap_or("<end>"),
            new.lines().nth(line).unwrap_or("<end>"),
        ))
    }

    fn check_messages(recorded: &[Message], live: &[Message]) -> Result<(), String> {
        if recorded.len() != live.len() {
            return Err(format!(
                "message count differs: recorded {}, now {}",
                recorded.len(),
                live.len()
            ));
        }
        for (index, (old, new)) in recorded.iter().zip(live).enumerate() {
            let old_shape = (old.role, Self::kinds(old));
            let new_shape = (new.role, Self::kinds(new));
            if old_shape != new_shape {
                return Err(format!(
                    "message {index} differs: recorded {old_shape:?}, now {new_shape:?}"
                ));
            }
        }
        Ok(())
    }

    fn check_tools(recorded: &[ToolSpec], live: &[ToolSpec]) -> Result<(), String> {
        let old: Vec<&str> = recorded.iter().map(|t| t.name.as_str()).collect();
        let new: Vec<&str> = live.iter().map(|t| t.name.as_str()).collect();
        if old == new {
            return Ok(());
        }
        Err(format!("tool names differ: recorded {old:?}, now {new:?}"))
    }

    /// Each block's kind; an image also names its media type and SHA-256, so a replay
    /// with another picture fails.
    fn kinds(message: &Message) -> Vec<String> {
        message
            .content
            .iter()
            .map(|block| match block {
                ContentBlock::Text { .. } => "text".to_string(),
                ContentBlock::ToolUse { .. } => "tool_use".to_string(),
                ContentBlock::ToolResult { .. } => "tool_result".to_string(),
                ContentBlock::Image(image) => {
                    format!("image {} {}", image.media_type, image.sha256)
                }
            })
            .collect()
    }

    fn normalize(text: &str) -> String {
        text.lines()
            .map(|line| {
                line.split(' ')
                    .map(Self::mask_word)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn mask_word(word: &str) -> String {
        let core = word.trim_matches(|c: char| "`'\"()[]<>,;".contains(c));
        let bytes = core.as_bytes();
        let unix = core.starts_with('/') && core[1..].contains('/');
        let windows = bytes.len() > 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        if unix || windows {
            return word.replace(core, "<path>");
        }
        Self::mask_numbers(word)
    }

    fn mask_numbers(word: &str) -> String {
        let mut out = String::with_capacity(word.len());
        let mut digits = String::new();
        let flush = |digits: &mut String, out: &mut String| {
            if digits.len() >= 10 {
                out.push_str("<num>");
            } else {
                out.push_str(digits);
            }
            digits.clear();
        };
        for c in word.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
            } else {
                flush(&mut digits, &mut out);
                out.push(c);
            }
        }
        flush(&mut digits, &mut out);
        out
    }
}

/// File naming for a recording folder.
struct ReplayFiles;

impl ReplayFiles {
    /// `(file name, path)` of each `NNNN.json`, sorted by number.
    fn list(dir: &Path) -> Result<Vec<(String, PathBuf)>, LlmError> {
        let entries = std::fs::read_dir(dir).map_err(|err| LlmError::Config {
            reason: format!("cannot read recording folder {}: {err}", dir.display()),
        })?;
        let mut files: Vec<(u32, String, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let index = Self::index(&name)?;
                Some((index, name, entry.path()))
            })
            .collect();
        files.sort_by_key(|(index, _, _)| *index);
        Ok(files
            .into_iter()
            .map(|(_, name, path)| (name, path))
            .collect())
    }

    fn next_index(dir: &Path) -> Result<u32, LlmError> {
        let last = Self::list(dir)?
            .last()
            .and_then(|(name, _)| Self::index(name))
            .unwrap_or(0);
        Ok(last + 1)
    }

    fn index(name: &str) -> Option<u32> {
        let stem = name.strip_suffix(".json")?;
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        stem.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Role, ScriptedClient, StopReason, Usage};

    fn dir(name: &str) -> crate::scope::TestRepo {
        crate::scope::TestRepo::new(&format!("replay-test-{name}"))
    }

    fn text(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        }
    }

    fn answer(t: &str) -> ModelResponse {
        ModelResponse {
            message: text(Role::Assistant, t),
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    fn tool(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }
    }

    fn request<'a>(
        system: &'a str,
        messages: &'a [Message],
        tools: &'a [ToolSpec],
    ) -> ModelRequest<'a> {
        ModelRequest {
            model: "m",
            system,
            messages,
            tools,
            max_tokens: 10,
        }
    }

    #[tokio::test]
    async fn records_in_order_then_replays_and_checks() {
        let dir = dir("roundtrip");
        let inner = ModelClient::Scripted(ScriptedClient::new(vec![answer("one"), answer("two")]));
        let recorder = RecordingClient::new(inner, &dir).unwrap();
        let tools = [tool("read_file")];
        let first = [text(Role::User, "hi")];
        recorder
            .complete(&request(
                "rules in /tmp/a/b at 1700000000000",
                &first,
                &tools,
            ))
            .await
            .unwrap();
        let second = [
            text(Role::User, "hi"),
            text(Role::Assistant, "one"),
            text(Role::User, "more"),
        ];
        recorder
            .complete(&request(
                "rules in /tmp/a/b at 1700000000000",
                &second,
                &tools,
            ))
            .await
            .unwrap();
        let names: Vec<String> = ReplayFiles::list(&dir)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["0001.json", "0002.json"]);

        let replay = ReplayClient::load(&dir).unwrap();
        // Another temp path and timestamp: still the same prompt.
        let system = "rules in /var/folders/x/y at 1800000000000";
        let got = replay.complete(&request(system, &first, &tools)).unwrap();
        assert_eq!(got, answer("one"));
        let err = replay
            .complete(&request(system, &first, &tools))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("0002.json") && err.contains("message count differs"),
            "{err}"
        );
        assert!(replay.complete(&request(system, &first, &tools)).is_err());
    }

    #[test]
    fn mismatches_are_explained() {
        let dir = dir("mismatch");
        std::fs::create_dir_all(&dir).unwrap();
        let tools = [tool("read_file")];
        let messages = [text(Role::User, "hi")];
        let call = RecordedCall {
            version: FORMAT_VERSION,
            request: RecordedPrompt::from_request(&request("a\nb", &messages, &tools)),
            response: answer("x"),
        };
        for name in ["0001.json", "0002.json"] {
            std::fs::write(dir.join(name), serde_json::to_string(&call).unwrap()).unwrap();
        }
        let replay = ReplayClient::load(&dir).unwrap();
        let err = replay
            .complete(&request("a\nc", &messages, &tools))
            .unwrap_err()
            .to_string();
        assert!(err.contains("line 2: recorded `b`, now `c`"), "{err}");
        let err = replay
            .complete(&request("a\nb", &messages, &[tool("list_dir")]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("tool names differ"), "{err}");
        assert!(ReplayClient::load(&dir.join("missing")).is_err());
    }

    #[test]
    fn images_compare_by_media_type_and_sha() {
        let image = |media_type: &str, sha256: &str, data: Option<&str>| Message {
            role: Role::User,
            content: vec![ContentBlock::Image(crate::llm::ImageRef {
                media_type: media_type.to_string(),
                path: format!(".connor-state/attachments/t/{sha256}.png"),
                sha256: sha256.to_string(),
                name: None,
                width: None,
                height: None,
                bytes: 1,
                data: data.map(std::sync::Arc::from),
            })],
            raw: None,
        };
        let recorded = [image("image/png", "aa", None)];
        // Loaded bytes and another path do not matter.
        let mut moved = image("image/png", "aa", Some("aGk="));
        if let ContentBlock::Image(i) = &mut moved.content[0] {
            i.path = "elsewhere.png".to_string();
        }
        assert!(ReplayMatcher::check_messages(&recorded, &[moved]).is_ok());
        let err = ReplayMatcher::check_messages(&recorded, &[image("image/png", "bb", None)])
            .unwrap_err();
        assert!(
            err.contains("image image/png aa") && err.contains("image image/png bb"),
            "{err}"
        );
        assert!(
            ReplayMatcher::check_messages(&recorded, &[image("image/gif", "aa", None)]).is_err()
        );
        // A recording keeps the reference, never the bytes.
        let json = serde_json::to_string(&image("image/png", "aa", Some("aGk="))).unwrap();
        assert!(!json.contains("aGk="), "{json}");
    }
}
