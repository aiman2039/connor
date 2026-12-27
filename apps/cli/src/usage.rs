//! `connor usage [--prices]`: tokens and estimated cost per provider instance and model,
//! summed over the saved threads of the repo. CLI instances report no tokens: "n/a".

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use connor_backend::agent::{ThreadStore, UsageReport};
use connor_backend::llm::{CostEstimate, PRICES_KEY, PriceTable};

use crate::RootHelpers;
use crate::chat::Out;
use crate::state::SessionData;

#[derive(Args)]
pub(crate) struct UsageArgs {
    /// Also print the price table (USD per million tokens) and where each price comes from.
    #[arg(long)]
    prices: bool,
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    pub(crate) root: Option<PathBuf>,
}

pub(crate) struct UsageCommand;

impl UsageCommand {
    pub(crate) fn execute(args: &UsageArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?;
        SessionData::prepare(&root);
        let threads = ThreadStore::new(&root)
            .summaries()
            .map_err(|e| e.to_string())?;
        let report = UsageReport::of(&threads, PriceTable::current()).with_cli_quota(&root);
        Out::line(Self::render(&report, args.prices).trim_end());
        Ok(ExitCode::SUCCESS)
    }

    fn render(report: &UsageReport, prices: bool) -> String {
        let mut out = format!(
            "Tokens and estimated cost per provider instance (saved threads).\nCosts are estimates from the price table of {} (USD list prices; `{PRICES_KEY}` in the settings overrides one), not a bill.\n\n",
            report.prices_as_of
        );
        out.push_str(&format!(
            "{:<14} {:<28} {:>7} {:>9} {:>9} {:>9} {:>12}\n",
            "instance", "model", "threads", "input", "cached", "output", "est. cost"
        ));
        for row in &report.instances {
            let n = |f: fn(&connor_backend::llm::Usage) -> u64| {
                row.usage
                    .as_ref()
                    .map_or_else(|| "n/a".to_string(), |u| Self::short(f(u)))
            };
            let cost = row
                .cost
                .micro_usd
                .map_or_else(|| "n/a".to_string(), CostEstimate::dollars);
            out.push_str(&format!(
                "{:<14} {:<28} {:>7} {:>9} {:>9} {:>9} {:>12}\n",
                row.instance,
                row.model,
                row.threads,
                n(|u| u.input_tokens + u.cache_write_tokens),
                n(|u| u.cache_read_tokens),
                n(|u| u.output_tokens),
                cost
            ));
            if let Some(quota) = &row.quota {
                out.push_str(&format!("  quota {}\n", quota.summary()));
            }
        }
        if report.instances.is_empty() {
            out.push_str("(no saved threads)\n");
        }
        out.push_str(&format!(
            "\nTotal: {} est.",
            CostEstimate::dollars(report.total_micro_usd)
        ));
        if report.unpriced_threads > 0 {
            out.push_str(&format!(
                " · {} thread(s) without an estimate (a CLI instance reports no tokens, or the model has no price)",
                report.unpriced_threads
            ));
        }
        out.push('\n');
        if prices {
            out.push_str(&format!(
                "\nPrices, USD per million tokens:\n{:<28} {:>8} {:>8} {:>10} {:>11}  source\n",
                "model", "input", "output", "cache read", "cache write"
            ));
            for row in &report.prices {
                let p = row.price;
                let opt =
                    |v: Option<f64>| v.map_or_else(|| "=input".to_string(), |v| v.to_string());
                out.push_str(&format!(
                    "{:<28} {:>8} {:>8} {:>10} {:>11}  {}\n",
                    row.model,
                    p.input,
                    p.output,
                    opt(p.cache_read),
                    opt(p.cache_write),
                    row.source
                ));
            }
        }
        out
    }

    fn short(n: u64) -> String {
        match n {
            0..1_000 => n.to_string(),
            1_000..1_000_000 => format!("{:.1}k", n as f64 / 1_000.0),
            _ => format!("{:.1}M", n as f64 / 1_000_000.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::agent::InstanceUsage;
    use connor_backend::llm::Usage;

    #[test]
    fn cli_instances_show_n_a_and_the_table_date() {
        let report = UsageReport {
            prices_as_of: "2026-11-10".into(),
            instances: vec![
                InstanceUsage {
                    instance: "anthropic".into(),
                    model: "claude-opus-5-5".into(),
                    threads: 2,
                    usage: Some(Usage {
                        input_tokens: 1_500,
                        output_tokens: 20,
                        ..Usage::default()
                    }),
                    cost: CostEstimate {
                        tokens_reported: true,
                        micro_usd: Some(420_000),
                        price_source: Some("built-in 2026-11-10".into()),
                    },
                    quota: None,
                },
                InstanceUsage {
                    instance: "cli:claude".into(),
                    model: "default".into(),
                    threads: 1,
                    usage: None,
                    cost: CostEstimate::default(),
                    quota: Some(connor_backend::llm::CliQuota::default()),
                },
            ],
            total_micro_usd: 420_000,
            unpriced_threads: 1,
            prices: PriceTable::builtin().rows(),
        };
        let text = UsageCommand::render(&report, true);
        assert!(text.contains("price table of 2026-11-10"), "{text}");
        assert!(text.contains("~$0.42"), "{text}");
        let cli = text.lines().find(|l| l.starts_with("cli:claude")).unwrap();
        assert_eq!(cli.matches("n/a").count(), 4, "{cli}");
        assert!(text.contains("1 thread(s) without an estimate"), "{text}");
        assert!(
            text.contains("  quota 5-hour: n/a · weekly: n/a\n"),
            "{text}"
        );
        assert!(text.contains("built-in 2026-11-10"), "{text}");
    }
}
