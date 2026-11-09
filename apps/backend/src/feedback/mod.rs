//! Local log of human decisions on machine suggestions: approved or rejected inferred
//! edges, review-item answers, and agent permission answers. One JSON line per decision in
//! `.connor-state/feedback/decisions.jsonl` (git-ignored, local only). The data can later
//! train small models for narrow jobs (proposing `uses`, routing a prompt to a scope).
//!
//! Logging never fails the user action: write errors are traced and ignored. Records never
//! hold file contents or tool output. Commands are logged as argv only, with secret-looking
//! values removed first (best effort, see [`redact`]). Long text is cut to
//! [`MAX_TEXT_BYTES`]. `CONNOR_FEEDBACK=off` turns logging off.

mod redact;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use redact::ArgvRedactor;

/// Log file, repo-relative.
pub const FEEDBACK_LOG: &str = ".connor-state/feedback/decisions.jsonl";
/// Record format version.
pub const RECORD_VERSION: u32 = 1;
/// Longest text kept in a record (bytes); longer text is cut at a char boundary.
pub const MAX_TEXT_BYTES: usize = 2048;
/// Most list items kept in a record (e.g. argv entries, comments).
pub const MAX_LIST_ITEMS: usize = 64;
const TRUNCATED_MARK: &str = "…[truncated]";

/// What the human decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackDecision {
    Approve,
    Reject,
    /// A review item was set aside for later.
    Skip,
    /// A review item got a free-text answer (e.g. "Revise", or an edited answer).
    Answer,
    AllowOnce,
    AllowAlways,
    Deny,
}

impl FeedbackDecision {
    /// Classifies a review-item answer: approve-like and reject-like options map to
    /// `Approve`, `Reject` or `Skip`; any other text is an `Answer`.
    pub fn from_answer(answer: &str) -> Self {
        match answer.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "yes" | "accept" | "ok" => Self::Approve,
            "reject" | "rejected" | "no" | "deny" | "decline" => Self::Reject,
            "skip" | "later" => Self::Skip,
            _ => Self::Answer,
        }
    }
}

/// A model-proposed edge between two components.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EdgeSubject {
    pub from: String,
    pub to: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    /// `file:line` citation.
    pub evidence: String,
}

/// One answered item from the review queue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReviewSubject {
    pub item_id: String,
    pub title: String,
    pub prompt: String,
    pub answer: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<String>,
}

/// One agent permission request. Never carries tool output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PermissionSubject {
    /// `write`, `command` or `unsandboxed`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
}

/// What the decision was about. The variant sets the record's `source`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FeedbackSubject {
    InferredEdge(EdgeSubject),
    ReviewItem(ReviewSubject),
    AgentPermission(PermissionSubject),
}

impl FeedbackSubject {
    pub fn source(&self) -> &'static str {
        match self {
            Self::InferredEdge(_) => "inferred_edge",
            Self::ReviewItem(_) => "review_item",
            Self::AgentPermission(_) => "agent_permission",
        }
    }
}

/// One decision to log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackEntry {
    pub decision: FeedbackDecision,
    pub subject: FeedbackSubject,
    /// Scope folder the decision was made in.
    pub scope: String,
    pub thread_id: Option<String>,
    pub model: Option<String>,
}

/// One line of the log, as written and as read back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedbackRecord {
    pub v: u32,
    pub at_ms: u64,
    pub source: String,
    pub decision: String,
    pub subject: Value,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The latest records and counts over the whole log.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct FeedbackSummary {
    /// Newest first.
    pub records: Vec<FeedbackRecord>,
    /// Readable records in the log.
    pub total: usize,
    /// Lines that could not be read (torn or corrupt).
    pub skipped: usize,
    /// Count per source, then per decision.
    pub counts: BTreeMap<String, BTreeMap<String, usize>>,
}

pub struct FeedbackLog;

impl FeedbackLog {
    pub fn path(root: &Path) -> PathBuf {
        root.join(FEEDBACK_LOG)
    }

    /// Appends one record. Never fails: errors are traced and ignored.
    pub fn record(root: &Path, entry: &FeedbackEntry) {
        let setting = std::env::var("CONNOR_FEEDBACK").ok();
        Self::record_if(Self::enabled(setting.as_deref()), root, entry);
    }

    /// The latest `limit` records (newest first) and counts. A missing log is empty.
    pub fn read(root: &Path, limit: usize) -> std::io::Result<FeedbackSummary> {
        let bytes = match std::fs::read(Self::path(root)) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(FeedbackSummary::default());
            }
            Err(err) => return Err(err),
        };
        Ok(Self::summarize(&String::from_utf8_lossy(&bytes), limit))
    }

    /// `false` when `CONNOR_FEEDBACK` is `off`.
    fn enabled(setting: Option<&str>) -> bool {
        !setting.is_some_and(|v| v.trim().eq_ignore_ascii_case("off"))
    }

    fn record_if(enabled: bool, root: &Path, entry: &FeedbackEntry) {
        if !enabled {
            return;
        }
        let record = Self::to_record(entry);
        if let Err(err) = Self::append(root, &record) {
            tracing::warn!(
                "feedback log: cannot write {}: {err}",
                Self::path(root).display()
            );
        }
    }

    fn to_record(entry: &FeedbackEntry) -> FeedbackRecord {
        let FeedbackEntry {
            decision,
            subject,
            scope,
            thread_id,
            model,
        } = entry;
        let mut subject_value =
            serde_json::to_value(Self::without_secrets(subject)).unwrap_or(Value::Null);
        Self::truncate_value(&mut subject_value);
        let decision = serde_json::to_value(decision)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        FeedbackRecord {
            v: RECORD_VERSION,
            at_ms: Self::now_ms(),
            source: subject.source().to_string(),
            decision,
            subject: subject_value,
            scope: Self::truncate(scope),
            thread_id: thread_id.as_deref().map(Self::truncate),
            model: model.as_deref().map(Self::truncate),
        }
    }

    /// Runs before truncation, so a cut can never hide a secret from the redactor.
    fn without_secrets(subject: &FeedbackSubject) -> FeedbackSubject {
        let mut subject = subject.clone();
        if let FeedbackSubject::AgentPermission(PermissionSubject {
            argv: Some(argv), ..
        }) = &mut subject
        {
            *argv = ArgvRedactor::redact(argv);
        }
        subject
    }

    /// One `write_all` of one line on an append-mode file: small lines from concurrent
    /// writers do not interleave. A torn last line (crash mid-write) is closed first so it
    /// does not swallow this record.
    fn append(root: &Path, record: &FeedbackRecord) -> std::io::Result<()> {
        let path = Self::path(root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)?;
        let mut line = String::new();
        if !Self::ends_with_newline(&mut file)? {
            line.push('\n');
        }
        line.push_str(&serde_json::to_string(record).map_err(std::io::Error::other)?);
        line.push('\n');
        file.write_all(line.as_bytes())
    }

    /// `true` for an empty file or one whose last byte is `\n`.
    fn ends_with_newline(file: &mut std::fs::File) -> std::io::Result<bool> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        if file.metadata()?.len() == 0 {
            return Ok(true);
        }
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        file.read_exact(&mut last)?;
        Ok(last[0] == b'\n')
    }

    fn summarize(text: &str, limit: usize) -> FeedbackSummary {
        let mut summary = FeedbackSummary::default();
        let mut records = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<FeedbackRecord>(line) {
                Ok(record) => {
                    *summary
                        .counts
                        .entry(record.source.clone())
                        .or_default()
                        .entry(record.decision.clone())
                        .or_default() += 1;
                    records.push(record);
                }
                Err(_) => summary.skipped += 1,
            }
        }
        summary.total = records.len();
        summary.records = records.into_iter().rev().take(limit).collect();
        summary
    }

    fn truncate_value(value: &mut Value) {
        match value {
            Value::String(text) => *text = Self::truncate(text),
            Value::Array(items) => {
                items.truncate(MAX_LIST_ITEMS);
                items.iter_mut().for_each(Self::truncate_value);
            }
            Value::Object(map) => map.values_mut().for_each(Self::truncate_value),
            _ => {}
        }
    }

    fn truncate(text: &str) -> String {
        if text.len() <= MAX_TEXT_BYTES {
            return text.to_string();
        }
        let mut end = MAX_TEXT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}{TRUNCATED_MARK}", &text[..end])
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-feedback-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn edge_entry(label: &str) -> FeedbackEntry {
        FeedbackEntry {
            decision: FeedbackDecision::Approve,
            subject: FeedbackSubject::InferredEdge(EdgeSubject {
                from: "a".to_string(),
                to: "b".to_string(),
                label: label.to_string(),
                data_type: None,
                evidence: "a/q.rs:2".to_string(),
            }),
            scope: "a".to_string(),
            thread_id: None,
            model: None,
        }
    }

    #[test]
    fn records_one_line_per_decision_and_reads_newest_first() {
        let root = dir();
        FeedbackLog::record_if(true, &root, &edge_entry("first"));
        FeedbackLog::record_if(true, &root, &edge_entry("second"));
        let text = std::fs::read_to_string(FeedbackLog::path(&root)).unwrap();
        assert_eq!(text.lines().count(), 2);
        let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first["v"], 1);
        assert_eq!(first["source"], "inferred_edge");
        assert_eq!(first["decision"], "approve");
        assert_eq!(
            first["subject"],
            serde_json::json!({ "from": "a", "to": "b", "label": "first", "evidence": "a/q.rs:2" })
        );
        assert!(first.get("thread_id").is_none());

        let summary = FeedbackLog::read(&root, 1).unwrap();
        assert_eq!((summary.total, summary.skipped), (2, 0));
        assert_eq!(summary.records.len(), 1);
        assert_eq!(summary.records[0].subject["label"], "second");
        assert_eq!(summary.counts["inferred_edge"]["approve"], 2);
    }

    #[test]
    fn long_text_and_long_lists_are_cut() {
        let root = dir();
        let entry = FeedbackEntry {
            decision: FeedbackDecision::Deny,
            subject: FeedbackSubject::AgentPermission(PermissionSubject {
                kind: "command".to_string(),
                path: None,
                reason: None,
                argv: Some(
                    std::iter::once("é".repeat(3000))
                        .chain((0..100).map(|i| i.to_string()))
                        .collect(),
                ),
            }),
            scope: ".".to_string(),
            thread_id: Some("t1".to_string()),
            model: Some("m".to_string()),
        };
        FeedbackLog::record_if(true, &root, &entry);
        let record = &FeedbackLog::read(&root, 10).unwrap().records[0];
        let argv = record.subject["argv"].as_array().unwrap();
        assert_eq!(argv.len(), MAX_LIST_ITEMS);
        let first = argv[0].as_str().unwrap();
        assert!(first.ends_with(TRUNCATED_MARK));
        assert!(first.len() <= MAX_TEXT_BYTES + TRUNCATED_MARK.len());
        assert_eq!(record.thread_id.as_deref(), Some("t1"));
    }

    #[test]
    fn secrets_in_argv_never_reach_the_file() {
        let root = dir();
        let entry = FeedbackEntry {
            decision: FeedbackDecision::AllowOnce,
            subject: FeedbackSubject::AgentPermission(PermissionSubject {
                kind: "command".to_string(),
                path: None,
                reason: None,
                argv: Some(
                    [
                        "env",
                        "FOO_KEY=keyvalue123",
                        "curl",
                        "-H",
                        "Authorization: Bearer bearervalue456",
                        "https://x.dev",
                    ]
                    .map(str::to_string)
                    .to_vec(),
                ),
            }),
            scope: ".".to_string(),
            thread_id: None,
            model: None,
        };
        FeedbackLog::record_if(true, &root, &entry);
        let text = std::fs::read_to_string(FeedbackLog::path(&root)).unwrap();
        assert!(!text.contains("keyvalue123"), "{text}");
        assert!(!text.contains("bearervalue456"), "{text}");
        assert!(text.contains("FOO_KEY=[redacted]"), "{text}");
        assert!(text.contains("https://x.dev"), "{text}");
    }

    #[test]
    fn off_disables_logging() {
        assert!(!FeedbackLog::enabled(Some("off")));
        assert!(!FeedbackLog::enabled(Some("OFF")));
        assert!(FeedbackLog::enabled(None));
        assert!(FeedbackLog::enabled(Some("on")));
        let root = dir();
        FeedbackLog::record_if(false, &root, &edge_entry("x"));
        assert!(!FeedbackLog::path(&root).exists());
        assert_eq!(
            FeedbackLog::read(&root, 5).unwrap(),
            FeedbackSummary::default()
        );
    }

    #[test]
    fn corrupt_and_unreadable_lines_are_skipped() {
        let root = dir();
        FeedbackLog::record_if(true, &root, &edge_entry("ok"));
        let path = FeedbackLog::path(&root);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(b"not json\n\xff\xfe\n{\"v\":1}\n{\"v\":1,\"at_ms\":1,");
        std::fs::write(&path, bytes).unwrap();
        FeedbackLog::record_if(true, &root, &edge_entry("after"));
        let summary = FeedbackLog::read(&root, 10).unwrap();
        assert_eq!((summary.total, summary.skipped), (2, 4));
        assert_eq!(
            summary.records[0].subject["label"], "after",
            "torn tail closed first"
        );
        assert_eq!(summary.records[1].subject["label"], "ok");
    }

    #[test]
    fn write_errors_are_ignored() {
        let root = dir();
        std::fs::write(root.join(".connor-state"), "a file, not a folder").unwrap();
        FeedbackLog::record_if(true, &root, &edge_entry("x"));
        assert!(!FeedbackLog::path(&root).is_file());
    }

    #[test]
    fn answers_map_to_decisions() {
        assert_eq!(
            FeedbackDecision::from_answer(" Approve "),
            FeedbackDecision::Approve
        );
        assert_eq!(
            FeedbackDecision::from_answer("Skip"),
            FeedbackDecision::Skip
        );
        assert_eq!(
            FeedbackDecision::from_answer("reject"),
            FeedbackDecision::Reject
        );
        assert_eq!(
            FeedbackDecision::from_answer("Revise: rename it"),
            FeedbackDecision::Answer
        );
    }
}
