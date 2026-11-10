//! Token use per scoped turn: the entries behind the Usage page (`GET /api/usage`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct UsageLogEntry {
    pub id: String,
    pub timestamp_ms: u64,
    pub model: String,
    pub source: String,
    pub scope_folder: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// True when the token counts are estimates: no model answered this request.
    #[serde(default = "UsageLogEntry::estimated_by_default")]
    pub estimated: bool,
    pub injected_agents_files: Vec<String>,
    pub compiled_system_prompt: String,
}

impl UsageLogEntry {
    /// Entries written before this field existed hold estimates.
    fn estimated_by_default() -> bool {
        true
    }
}

/// Tokens a provider reported for one request, with cached tokens counted inside `input`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedUsage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

pub struct RecordUsageInput<'a> {
    pub model: &'a str,
    pub source: &'a str,
    pub scope_folder: &'a str,
    pub compiled_system_prompt: &'a str,
    pub agents_chain: &'a [(String, String, String)],
    /// What the provider reported; `None` when no model answered.
    pub actual: Option<ReportedUsage>,
}

pub struct UsageHelpers;

impl UsageHelpers {
    #[must_use]
    pub fn record(input: &RecordUsageInput<'_>) -> UsageLogEntry {
        let RecordUsageInput {
            model,
            source,
            scope_folder,
            compiled_system_prompt,
            agents_chain,
            actual,
        } = *input;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let (input_tokens, output_tokens, cached_tokens, estimated) = if let Some(reported) = actual
        {
            (reported.input, reported.output, reported.cached, false)
        } else {
            let input = (compiled_system_prompt.len() as u64 / 4).max(32);
            (input, 185, (input * 3) / 4, true)
        };
        UsageLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp_ms: now_ms,
            model: model.to_string(),
            source: source.to_string(),
            scope_folder: scope_folder.to_string(),
            input_tokens,
            output_tokens,
            cached_tokens,
            estimated,
            injected_agents_files: agents_chain
                .iter()
                .map(|(path, _, _)| path.clone())
                .collect(),
            compiled_system_prompt: compiled_system_prompt.to_string(),
        }
    }

    #[must_use]
    pub fn totals(logs: &[UsageLogEntry]) -> BTreeMap<String, u64> {
        let mut totals = BTreeMap::new();
        let total_requests = logs.len() as u64;
        let input_tokens: u64 = logs.iter().map(|l| l.input_tokens).sum();
        let output_tokens: u64 = logs.iter().map(|l| l.output_tokens).sum();
        let cached_tokens: u64 = logs.iter().map(|l| l.cached_tokens).sum();
        totals.insert("requests".to_string(), total_requests);
        totals.insert("inputTokens".to_string(), input_tokens);
        totals.insert("outputTokens".to_string(), output_tokens);
        totals.insert("cachedTokens".to_string(), cached_tokens);
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(input: u64, output: u64, cached: u64) -> UsageLogEntry {
        UsageLogEntry {
            id: String::new(),
            timestamp_ms: 0,
            model: "m".to_string(),
            source: "s".to_string(),
            scope_folder: ".".to_string(),
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            estimated: true,
            injected_agents_files: Vec::new(),
            compiled_system_prompt: String::new(),
        }
    }

    #[test]
    fn usage_totals_sum_every_entry() {
        let empty = UsageHelpers::totals(&[]);
        assert_eq!(
            empty.into_iter().collect::<Vec<_>>(),
            [
                ("cachedTokens".to_string(), 0),
                ("inputTokens".to_string(), 0),
                ("outputTokens".to_string(), 0),
                ("requests".to_string(), 0)
            ]
        );
        let totals = UsageHelpers::totals(&[entry(10, 2, 5), entry(30, 4, 0)]);
        assert_eq!(totals["requests"], 2);
        assert_eq!(totals["inputTokens"], 40);
        assert_eq!(totals["outputTokens"], 6);
        assert_eq!(totals["cachedTokens"], 5);
    }

    #[test]
    fn usage_entries_estimate_tokens_from_the_prompt() {
        let chain = vec![
            ("AGENTS.md".to_string(), "x".to_string(), "sha".to_string()),
            (
                "a/AGENTS.md".to_string(),
                "y".to_string(),
                "sha".to_string(),
            ),
        ];
        let input = |prompt: &'static str| RecordUsageInput {
            model: "m",
            source: "model",
            scope_folder: "a",
            compiled_system_prompt: prompt,
            agents_chain: &chain,
            actual: None,
        };
        let short = UsageHelpers::record(&input("tiny"));
        assert_eq!((short.input_tokens, short.cached_tokens), (32, 24));
        assert_eq!(short.injected_agents_files, ["AGENTS.md", "a/AGENTS.md"]);
        assert_eq!(
            (short.model.as_str(), short.scope_folder.as_str()),
            ("m", "a")
        );
        let long_prompt = "x".repeat(400);
        let long = UsageHelpers::record(&RecordUsageInput {
            compiled_system_prompt: &long_prompt,
            ..input("")
        });
        assert_eq!(
            (long.input_tokens, long.cached_tokens, long.output_tokens),
            (100, 75, 185)
        );
        assert_ne!(short.id, long.id);
        assert!(short.estimated);
        let real = UsageHelpers::record(&RecordUsageInput {
            actual: Some(ReportedUsage {
                input: 900,
                output: 42,
                cached: 300,
            }),
            ..input("tiny")
        });
        assert_eq!(
            (real.input_tokens, real.output_tokens, real.cached_tokens),
            (900, 42, 300)
        );
        assert!(!real.estimated);
    }
}
