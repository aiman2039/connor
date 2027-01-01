//! The session trace: one JSON line for each model call, apart from the replay log. A system
//! prompt is written when it changes; later lines only name it (`system_sha`).

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use crate::scope::{AtomicFile, ScopeHelpers};

/// Over this size the oldest calls go, down to half of it.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// What this process knows of a trace: its size after the last write, and the prompts in it.
#[derive(Default)]
struct Known {
    bytes: u64,
    prompts: HashSet<String>,
}

static KNOWN: Mutex<Option<HashMap<PathBuf, Known>>> = Mutex::new(None);

pub(super) struct TraceFile;

impl TraceFile {
    pub(super) fn append(path: &Path, call: Value) -> std::io::Result<()> {
        Self::append_within(path, call, MAX_BYTES)
    }

    fn append_within(path: &Path, mut call: Value, max: u64) -> std::io::Result<()> {
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known
            .get_or_insert_default()
            .entry(path.to_path_buf())
            .or_default();
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        if file.metadata()?.len() != known.bytes {
            // Another process wrote it, or it is new: which prompts it has is not known.
            known.prompts.clear();
        }
        if let Some(system) = call["system"].as_str() {
            let sha = ScopeHelpers::sha256_hex(system);
            if known.prompts.contains(&sha)
                && let Some(call) = call.as_object_mut()
            {
                call.remove("system");
            }
            call["system_sha"] = sha.clone().into();
            known.prompts.insert(sha);
        }
        // One write, so a line of another process does not go into this one.
        file.write_all(format!("{call}\n").as_bytes())?;
        known.bytes = file.metadata()?.len();
        if known.bytes > max {
            drop(file);
            Self::trim(path, max / 2)?;
            known.bytes = std::fs::metadata(path)?.len();
            known.prompts.clear();
        }
        Ok(())
    }

    /// Keeps the newest calls that fit in `keep` bytes, at least one, each with a way to its
    /// prompt. The first one says how many lines are gone (`dropped`), so a reader can number
    /// the calls as before.
    fn trim(path: &Path, keep: u64) -> std::io::Result<()> {
        let bytes = std::fs::read(path)?;
        let keep = usize::try_from(keep).unwrap_or(usize::MAX);
        let lines: Vec<&[u8]> = bytes.split_inclusive(|b| *b == b'\n').collect();
        let mut size = 0;
        let kept = lines
            .iter()
            .rev()
            .take_while(|line| {
                let first = size == 0;
                size += line.len();
                first || size <= keep
            })
            .count();
        let (old, new) = lines.split_at(lines.len() - kept);
        let mut prompts = HashMap::new();
        let mut dropped = old.len() as u64;
        for line in old {
            let Ok(call) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            dropped += call["dropped"].as_u64().unwrap_or_default();
            if let (Some(sha), Some(system)) =
                (call["system_sha"].as_str(), call["system"].as_str())
            {
                prompts.insert(sha.to_string(), system.to_string());
            }
        }
        let mut out = Vec::new();
        for line in new {
            if (dropped > 0 || !prompts.is_empty())
                && let Ok(mut call) = serde_json::from_slice::<Value>(line)
                && call.is_object()
            {
                if dropped > 0 {
                    call["dropped"] = std::mem::take(&mut dropped).into();
                }
                // The line that had the text is gone: the first one that names it gets it.
                if let Some(system) = call["system_sha"].as_str().and_then(|s| prompts.remove(s)) {
                    call["system"] = system.into();
                }
                out.extend(format!("{call}\n").into_bytes());
            } else {
                out.extend_from_slice(line);
            }
        }
        AtomicFile::write(path, &out)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn calls(path: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn an_unchanged_prompt_is_stored_once() {
        let dir = crate::scope::TestRepo::new("trace-prompt");
        let path = dir.join("t.trace.ndjson");
        for system in ["rules", "rules", "new rules", "rules"] {
            TraceFile::append(&path, json!({ "system": system })).unwrap();
        }
        let calls = calls(&path);
        let stored: Vec<_> = calls.iter().map(|c| c["system"].as_str()).collect();
        assert_eq!(stored, [Some("rules"), None, Some("new rules"), None]);
        assert_eq!(calls[3]["system_sha"], calls[0]["system_sha"]);
    }

    #[test]
    fn a_full_trace_drops_the_oldest_calls_and_keeps_the_prompt() {
        let dir = crate::scope::TestRepo::new("trace-full");
        let path = dir.join("t.trace.ndjson");
        for n in 0..40 {
            let call = json!({ "system": "rules", "n": n });
            TraceFile::append_within(&path, call, 1500).unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() <= 1500);
        }
        let calls = calls(&path);
        assert!(calls.len() < 40 && calls.last().unwrap()["n"] == 39);
        assert_eq!(calls[0]["system"], "rules");
        assert_eq!(calls[0]["dropped"], calls[0]["n"], "counted over all trims");
        assert!(calls[1..].iter().all(|c| c["dropped"].is_null()));
    }
}
