//! Tokens and estimated cost per provider instance and model, summed over the saved
//! threads: `connor usage` and the `instances` of `GET /api/usage`.

use std::collections::BTreeMap;

use serde::Serialize;

use super::store::ThreadSummary;
use crate::llm::{CliQuota, CliQuotas, CostEstimate, PRICES_AS_OF, PriceRow, PriceTable, Usage};

/// One provider instance and model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct InstanceUsage {
    /// `anthropic`, `openai`, `openrouter`, or `cli:<id>`.
    pub instance: String,
    pub model: String,
    pub threads: u64,
    /// Summed tokens; `None` = the instance reports no token counts (n/a).
    pub usage: Option<Usage>,
    pub cost: CostEstimate,
    /// A CLI instance's last reported quota windows (#669); `None` for an API instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub quota: Option<CliQuota>,
}

/// Usage per instance, most expensive first, with the price table it used.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// The day of the built-in prices.
    pub prices_as_of: String,
    pub instances: Vec<InstanceUsage>,
    /// The sum of the estimates that have a price, in millionths of a US dollar.
    pub total_micro_usd: u64,
    /// Threads with tokens but no estimate (a CLI instance, or a model without a price).
    pub unpriced_threads: u64,
    pub prices: Vec<PriceRow>,
}

impl UsageReport {
    /// Adds each CLI instance's last reported quota windows from the repo at `root`.
    #[must_use]
    pub fn with_cli_quota(mut self, root: &std::path::Path) -> Self {
        let quotas = CliQuotas::new(root);
        for row in &mut self.instances {
            if let Some(id) = crate::agent::CliStates::instance_of(&row.instance) {
                row.quota = Some(quotas.load(id));
            }
        }
        self
    }

    /// Sums `threads` by provider instance and model.
    pub fn of(threads: &[ThreadSummary], table: &PriceTable) -> Self {
        let mut groups: BTreeMap<(String, String), InstanceUsage> = BTreeMap::new();
        let mut unpriced_threads = 0;
        for t in threads {
            let has_tokens = t.usage != Usage::default() || !t.cost.tokens_reported;
            if has_tokens && t.cost.micro_usd.is_none() {
                unpriced_threads += 1;
            }
            let key = (t.header.provider.clone(), t.header.model.clone());
            let reported = t.cost.tokens_reported;
            let entry = groups.entry(key).or_insert_with(|| InstanceUsage {
                instance: t.header.provider.clone(),
                model: t.header.model.clone(),
                threads: 0,
                usage: reported.then(Usage::default),
                cost: CostEstimate {
                    tokens_reported: reported,
                    micro_usd: Some(0),
                    price_source: None,
                },
                quota: None,
            });
            entry.threads += 1;
            if let Some(sum) = entry.usage.as_mut() {
                sum.add(t.usage);
            }
            entry.cost.add(&t.cost);
        }
        let mut instances: Vec<InstanceUsage> = groups.into_values().collect();
        instances.sort_by(|a, b| {
            let cost = |i: &InstanceUsage| i.cost.micro_usd.unwrap_or(0);
            cost(b).cmp(&cost(a)).then(b.threads.cmp(&a.threads))
        });
        let total_micro_usd = instances.iter().filter_map(|i| i.cost.micro_usd).sum();
        Self {
            prices_as_of: PRICES_AS_OF.to_string(),
            instances,
            total_micro_usd,
            unpriced_threads,
            prices: table.rows(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ThreadHeader, ThreadOrigin, ThreadRunStatus};

    fn row(provider: &str, model: &str, output: u64) -> ThreadSummary {
        let usage = Usage {
            output_tokens: output,
            ..Usage::default()
        };
        ThreadSummary {
            header: ThreadHeader {
                id: format!("{provider}-{output}"),
                goal: "g".into(),
                title: None,
                provider: provider.into(),
                model: model.into(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Root,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms: 1,
            scope: None,
            status: ThreadRunStatus::Idle,
            usage,
            cost: PriceTable::builtin().estimate(provider, model, usage),
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
            scheduled: None,
        }
    }

    #[test]
    fn sums_per_instance_and_keeps_cli_tokens_unknown() {
        let threads = [
            row("anthropic", "claude-opus-5-5", 1_000_000),
            row("anthropic", "claude-opus-5-5", 500_000),
            row("cli:claude", "claude", 0),
            row("openai", "gpt-unknown", 10),
        ];
        let report = UsageReport::of(&threads, &PriceTable::builtin());
        assert_eq!(report.prices_as_of, PRICES_AS_OF);
        let opus = &report.instances[0];
        assert_eq!((opus.instance.as_str(), opus.threads), ("anthropic", 2));
        assert_eq!(opus.usage.unwrap().output_tokens, 1_500_000);
        assert_eq!(opus.cost.micro_usd, Some(30_000_000));
        let cli = report
            .instances
            .iter()
            .find(|i| i.instance == "cli:claude")
            .unwrap();
        assert_eq!((cli.usage, cli.cost.micro_usd), (None, None));
        assert_eq!(report.total_micro_usd, 30_000_000);
        assert_eq!(report.unpriced_threads, 2);
    }
}
